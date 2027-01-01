//! Assets browser (the Assets dock tab): a kind / folder tree, search, a virtualized grid or
//! list with thumbnails, drag to the Scene (new object) or onto a typed reference field, New
//! asset dialogs, Find Usages and rename with reference fix-up. Every content change is an
//! `axiom_core::ops` call that ACL `asset place|create|rename` makes too; the list, usages and
//! per-cell thumbnail requests are cached per world version, never rebuilt per frame.
use super::icons::Icon;
use super::theme::{self, ACCENT, MUTED};
use super::thumbs::{self, Request, Shown, Thumbnails};
use super::{Action, Dock, Editor};
use crate::ui_shell;
#[cfg(test)]
use crate::ui_shell::Rect;
use crate::ui_shell::{vec2, Color32, Ui};
use axiom_core::assets::{self, AssetEntry, AssetKind, Owner, Usage};
use axiom_core::ops::{self, NewAsset};

mod view;

/// Thumbnail edge in points (Assets toolbar slider); the grid cell adds padding and a label.
const THUMB_DEFAULT: f32 = 72.0;
const THUMB_RANGE: std::ops::RangeInclusive<f32> = 48.0..=144.0;
const LIST_ROW: f32 = 22.0;

/// Grid cell for a thumbnail edge: square plus a label line.
fn cell_size(thumb: f32) -> ui_shell::Vec2 {
    vec2(thumb + 12.0, thumb + 30.0)
}

/// Drag-and-drop payload of an asset cell (the Hierarchy drags entity IDs as `String`).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct AssetDrag {
    pub kind: AssetKind,
    pub id: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) enum Filter {
    #[default]
    All,
    Kind(AssetKind),
    /// A folder of the Assets tree (`Models/content/plaza`, `Prefabs/bulk`): everything at or
    /// under it.
    Path(String),
}

/// The world's assets and everything drawn per cell, built once per world version.
struct Rows {
    version: u64,
    entries: Vec<AssetEntry>,
    /// Lower-case `kind id file` for search.
    haystack: Vec<String>,
    /// Folder of the Assets tree the entry sits in (`Kind title/...`).
    vpath: Vec<String>,
    /// List detail (`file · N refs`).
    detail: Vec<String>,
    refs: Vec<usize>,
    requests: Vec<Option<Request>>,
    /// Per kind `(kind, "Title  n", n)` (filter drop-down).
    kind_titles: Vec<(AssetKind, String, usize)>,
    /// The folder tree in display order (depth first).
    tree: Vec<TreeNode>,
}

/// One folder of the Assets tree: a kind (depth 0), then the source folders of files or the
/// `/`-separated prefixes of asset IDs.
pub(crate) struct TreeNode {
    pub path: String,
    pub name: String,
    pub depth: usize,
    /// Assets at or under this folder.
    pub count: usize,
    pub kind: Option<AssetKind>,
    pub children: bool,
}

/// The tree folder of `entry`: the kind title, then the last two source folders of a file
/// (enough to tell packs apart) or the ID's `/` prefix.
fn vpath(entry: &AssetEntry) -> String {
    let root = entry.kind.title();
    match entry.path.as_deref() {
        Some(p) => {
            let cut = p.len() - assets::file_name(p).len();
            let dir = p[..cut].trim_end_matches(['/', '\\']);
            let parts: Vec<&str> = dir
                .rsplit(['/', '\\'])
                .filter(|s| !s.is_empty() && !s.ends_with(':') && *s != "." && *s != "..")
                .take(2)
                .collect();
            if parts.is_empty() {
                root.to_owned()
            } else {
                let short: Vec<&str> = parts.into_iter().rev().collect();
                format!("{root}/{}", short.join("/"))
            }
        }
        None => match entry.id.rsplit_once('/') {
            Some((dir, _)) if !dir.is_empty() => format!("{root}/{dir}"),
            _ => root.to_owned(),
        },
    }
}

/// Whether `vpath` is `folder` or under it.
fn in_folder(vpath: &str, folder: &str) -> bool {
    vpath
        .strip_prefix(folder)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// Depth-first folder tree of the entries' folders: kinds in `AssetKind::ALL` order (only
/// those with assets), children by name.
fn tree(entries: &[AssetEntry], vpaths: &[String]) -> Vec<TreeNode> {
    use std::collections::{BTreeMap, BTreeSet};
    let mut count: BTreeMap<&str, usize> = BTreeMap::new();
    let mut children: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for v in vpaths {
        let mut end = 0;
        let mut parent: Option<&str> = None;
        for segment in v.split('/') {
            end += segment.len();
            let prefix = &v[..end];
            *count.entry(prefix).or_default() += 1;
            if let Some(p) = parent {
                children.entry(p).or_default().insert(prefix);
            }
            parent = Some(prefix);
            end += 1;
        }
    }
    let mut out = vec![];
    let mut stack: Vec<(&str, usize, Option<AssetKind>)> = AssetKind::ALL
        .iter()
        .rev()
        .filter(|k| entries.iter().any(|e| e.kind == **k))
        .map(|k| (k.title(), 0, Some(*k)))
        .collect();
    while let Some((path, depth, kind)) = stack.pop() {
        let kids = children.get(path);
        out.push(TreeNode {
            path: path.to_owned(),
            name: path.rsplit('/').next().unwrap_or(path).to_owned(),
            depth,
            count: count.get(path).copied().unwrap_or(0),
            kind,
            children: kids.is_some(),
        });
        if let Some(kids) = kids {
            stack.extend(kids.iter().rev().map(|k| (*k, depth + 1, None)));
        }
    }
    out
}

impl Rows {
    fn build(world: &axiom_core::World, version: u64) -> Self {
        let entries = assets::list(world);
        let counts = assets::reference_counts(world);
        let mut rows = Rows {
            version,
            haystack: Vec::with_capacity(entries.len()),
            vpath: Vec::with_capacity(entries.len()),
            detail: Vec::with_capacity(entries.len()),
            refs: Vec::with_capacity(entries.len()),
            requests: Vec::with_capacity(entries.len()),
            kind_titles: vec![],
            tree: vec![],
            entries: vec![],
        };
        for e in &entries {
            let file = e.path.as_deref().map(assets::file_name);
            let refs = counts.get(&(e.kind, e.id.clone())).copied().unwrap_or(0);
            rows.haystack
                .push(format!("{} {} {}", e.kind.name(), e.id, file.unwrap_or("")).to_lowercase());
            rows.detail.push(match file {
                Some(f) => format!("{f} · {refs} ref(s)"),
                None => format!("{refs} ref(s)"),
            });
            rows.refs.push(refs);
            rows.vpath.push(vpath(e));
            rows.requests.push(thumbs::request(world, e));
        }
        for kind in AssetKind::ALL {
            let n = entries.iter().filter(|e| e.kind == kind).count();
            rows.kind_titles
                .push((kind, format!("{}  {n}", kind.title()), n));
        }
        rows.tree = tree(&entries, &rows.vpath);
        rows.entries = entries;
        rows
    }

    fn matches(&self, i: usize, filter: &Filter, tokens: &[&str]) -> bool {
        let e = &self.entries[i];
        let keep = match filter {
            Filter::All => true,
            Filter::Kind(k) => e.kind == *k,
            Filter::Path(f) => in_folder(&self.vpath[i], f),
        };
        keep && tokens.iter().all(|t| self.haystack[i].contains(t))
    }

    fn find(&self, kind: AssetKind, id: &str) -> Option<usize> {
        self.entries
            .iter()
            .position(|e| e.kind == kind && e.id == id)
    }
}

/// Find Usages result of one asset (recomputed when the world changes while shown).
pub(crate) struct UsageView {
    pub kind: AssetKind,
    pub id: String,
    version: u64,
    pub rows: Vec<Usage>,
    lines: Vec<String>,
}

#[derive(Default)]
pub(crate) struct AssetBrowser {
    pub filter: Filter,
    pub query: String,
    /// List instead of grid.
    pub list: bool,
    /// Thumbnail edge in points (0 = default).
    pub thumb: f32,
    pub selected: Option<(AssetKind, String)>,
    /// Rename being typed for the selected asset.
    pub rename: Option<String>,
    pub usages: Option<UsageView>,
    rows: Option<Rows>,
    /// Indices of the entries shown for (world version, filter, query).
    shown: Option<((u64, Filter, String), Vec<u32>)>,
    pub thumbs: Thumbnails,
    /// Times the row cache / the filtered list were rebuilt (tests: not per frame).
    pub builds: usize,
    pub filters: usize,
    /// Folders of the tree shown collapsed (all start expanded).
    pub collapsed: std::collections::HashSet<String>,
    view: view::View,
}

/// What a click in the browser asks for.
enum Intent {
    Open(AssetKind, String),
    Place(AssetKind, String),
    Usages(AssetKind, String),
    Relist(AssetKind, String),
    Rename(AssetKind, String, String),
    Jump(Owner),
    CancelRename,
    CloseUsages,
    Command(&'static str),
    /// Open a tree folder (`asset.folder`); empty = all assets.
    Folder(String),
    /// Open this menu of the panel.
    Menu(&'static str),
}

fn badge(kind: AssetKind) -> (&'static str, Color32) {
    match kind {
        AssetKind::Model => ("GLB", Color32::from_rgb(120, 170, 255)),
        AssetKind::Image => ("PNG", Color32::from_rgb(232, 160, 220)),
        AssetKind::Material => ("MAT", Color32::from_rgb(105, 222, 195)),
        AssetKind::Shader => ("WGSL", Color32::from_rgb(160, 150, 255)),
        AssetKind::Prefab => ("PFB", Color32::from_rgb(255, 200, 110)),
        AssetKind::Machine => ("FSM", Color32::from_rgb(200, 140, 255)),
        AssetKind::Audio => ("SND", Color32::from_rgb(140, 220, 120)),
        AssetKind::Ui => ("UI", Color32::from_rgb(250, 140, 120)),
        AssetKind::Input => ("INPUT", Color32::from_rgb(200, 200, 200)),
    }
}

const REVEAL_KEY: &str = "axiom-asset-reveal";

/// A form's asset reference asks to be shown in the Assets tab; the editor runs
/// `asset.reveal KIND:ID` after drawing (`take_reveal`).
pub(crate) fn request_reveal(ctx: &ui_shell::Context, reference: String) {
    ctx.keep(ui_shell::Id::new(REVEAL_KEY), reference);
}

impl Editor {
    /// Runs a reveal a form asked for this frame (same path as the bridge command).
    pub(super) fn take_reveal(&mut self, ctx: &ui_shell::Context, actions: &mut Vec<Action>) {
        let id = ui_shell::Id::new(REVEAL_KEY);
        let Some(reference) = ctx.take_kept::<String>(id) else {
            return;
        };
        match self.run_command_with("asset.reveal", Some(&reference)) {
            Ok(more) => actions.extend(more),
            Err(e) => self.set_error(format!("{e:#}")),
        }
    }
}

/// Large icon of a cell without a thumbnail image (and while one is being made).
fn kind_icon(kind: AssetKind) -> Icon {
    match kind {
        AssetKind::Model => Icon::Mesh,
        AssetKind::Image => Icon::Texture,
        AssetKind::Material => Icon::Material,
        AssetKind::Shader => Icon::Script,
        AssetKind::Prefab => Icon::Prefab,
        AssetKind::Machine => Icon::Fsm,
        AssetKind::Audio => Icon::Audio,
        AssetKind::Ui => Icon::UiDocument,
        AssetKind::Input => Icon::Input,
    }
}

/// Where an asset dropped on the scene goes: the ground plane (y = 0) under the pointer, or
/// 6 m along the ray when it misses the ground (looking up / at the horizon). Millimetres.
pub(crate) fn drop_point(origin: glam::Vec3, direction: glam::Vec3) -> [f32; 3] {
    let t = -origin.y / direction.y;
    let hit = if direction.y < -1e-4 && t.is_finite() && t > 0.0 && t < 500.0 {
        origin + direction * t
    } else {
        origin + direction * 6.0
    };
    hit.to_array().map(|v| (v * 1000.0).round() / 1000.0)
}

/// `1.25,0,3` for an ACL `at=` (f32 `Display` round-trips through the ACL parser).
fn at_text(at: [f32; 3]) -> String {
    format!("{},{},{}", at[0], at[1], at[2])
}

impl Editor {
    /// Model / material thumbnails render on this device (the editor window's), from the
    /// thumbnail worker thread.
    pub(crate) fn set_gpu(&mut self, device: wgpu::Device, queue: wgpu::Queue) {
        self.assets.thumbs.gpu = Some((device, queue));
    }

    /// `<db stem>.thumbs/` next to the database (beside `<db stem>.editor-prefs.json`); none when
    /// preferences are not persisted.
    fn thumbs_dir(&self) -> Option<std::path::PathBuf> {
        let prefs = self.prefs_path.as_ref()?;
        let name = prefs.file_name()?.to_str()?;
        let stem = name.strip_suffix(".editor-prefs.json").unwrap_or(name);
        Some(prefs.with_file_name(format!("{stem}.thumbs")))
    }

    fn asset_rows(&mut self) {
        let version = self.world_version;
        if self
            .assets
            .rows
            .as_ref()
            .is_none_or(|r| r.version != version)
        {
            self.assets.rows = Some(Rows::build(&self.world, version));
            self.assets.builds += 1;
            if let Some((kind, id)) = &self.assets.selected {
                if !assets::exists(&self.world, *kind, id) {
                    self.assets.selected = None;
                    self.assets.rename = None;
                }
            }
            // A cancelled lazy job stays off until the world changes.
            self.assets.thumbs.resume_lazy();
        }
        if self.assets.thumbs.dir.is_none() {
            self.assets.thumbs.dir = self.thumbs_dir();
        }
    }

    /// Every frame (host): thumbnail results and the job outcome, drawn or not.
    pub(crate) fn poll_assets(&mut self) {
        self.assets.thumbs.poll();
    }

    /// Selects `kind:id` in the browser and lists what references it.
    pub(crate) fn find_usages(&mut self, kind: AssetKind, id: &str) -> anyhow::Result<()> {
        self.list_usages(kind, id, true)
    }

    /// `announce`: show the tab and the count (not when refreshing after a world change).
    fn list_usages(&mut self, kind: AssetKind, id: &str, announce: bool) -> anyhow::Result<()> {
        anyhow::ensure!(
            assets::exists(&self.world, kind, id),
            "no {} asset '{id}'",
            kind.name()
        );
        let rows = assets::usages(&self.world, kind, id);
        let lines = rows.iter().map(Usage::line).collect();
        self.assets.selected = Some((kind, id.to_owned()));
        self.assets.usages = Some(UsageView {
            kind,
            id: id.to_owned(),
            version: self.world_version,
            rows,
            lines,
        });
        if !announce {
            return Ok(());
        }
        self.show_dock(Dock::Assets);
        self.notice(format!(
            "{} usage(s) of {}:{id} (ACL: usages {}:{id})",
            self.assets.usages.as_ref().map_or(0, |u| u.rows.len()),
            kind.name(),
            kind.name()
        ));
        Ok(())
    }

    /// Assets ▸ Place in Scene / drop (`ACL: asset place KIND:ID [at=x,y,z] [scene=..]`; a
    /// prefab is the same instance as `instantiate PREFAB`). New objects land in the scene the
    /// Hierarchy is filtered to.
    pub(crate) fn place_asset(
        &mut self,
        kind: AssetKind,
        id: &str,
        at: Option<[f32; 3]>,
    ) -> Option<Action> {
        let result = self.placed(kind, id, at);
        self.created(result)
    }

    fn placed(
        &self,
        kind: AssetKind,
        id: &str,
        at: Option<[f32; 3]>,
    ) -> anyhow::Result<ops::Created> {
        let mut place = self.placement();
        place.position = at;
        ops::place_asset(&self.world, &self.registry, kind, id, &place)
    }

    /// An asset dropped on the Scene view at `at` (the ground point under the pointer).
    pub(crate) fn drop_asset(&mut self, drag: &AssetDrag, at: [f32; 3]) -> Option<Action> {
        if self.dirty() || self.previewing {
            self.set_error(
                "Stop Play and apply or reload the inspector draft before placing an asset",
            );
            return None;
        }
        let action = self.place_asset(drag.kind, &drag.id, Some(at))?;
        let scene = self
            .scene
            .as_deref()
            .map(|s| format!(" scene={s}"))
            .unwrap_or_default();
        self.notice(format!(
            "Placed {}:{} · ACL: asset place {}:{} at={}{scene}",
            drag.kind.name(),
            drag.id,
            drag.kind.name(),
            drag.id,
            at_text(at)
        ));
        Some(action)
    }

    /// Assets ▸ New (`ACL: asset create ...`); the new asset becomes the selection.
    pub(crate) fn create_asset(&mut self, new: &NewAsset) -> Option<Action> {
        let result = ops::create_asset(&self.world, &self.registry, new);
        let action = self.op_write(result, None)?;
        self.assets.selected = Some(new.target());
        self.assets.usages = None;
        self.show_dock(Dock::Assets);
        Some(action)
    }

    /// Assets ▸ Rename (`ACL: asset rename KIND:ID NEW`): one revision with every reference.
    /// Refusals become Problems.
    pub(crate) fn rename_asset(&mut self, kind: AssetKind, id: &str, new: &str) -> Option<Action> {
        match self.renamed(kind, id, new) {
            Ok(action) => action,
            Err(e) => {
                self.problem(&e);
                None
            }
        }
    }

    /// The rename write (`None` when the name is unchanged).
    fn renamed(&mut self, kind: AssetKind, id: &str, new: &str) -> anyhow::Result<Option<Action>> {
        let new = new.trim();
        let edits = ops::rename_asset(&self.world, kind, id, new)?;
        self.assets.rename = None;
        if edits.is_empty() {
            return Ok(None);
        }
        self.assets.selected = Some((kind, new.to_owned()));
        if self
            .assets
            .usages
            .as_ref()
            .is_some_and(|u| u.kind == kind && u.id == id)
        {
            self.assets.usages = None;
        }
        Ok(Some(self.write(edits, None)))
    }

    /// Opens the asset in the Inspector: prefabs and materials in their editors, the rest in
    /// the resource that holds them.
    fn open_asset(&mut self, kind: AssetKind, id: &str) {
        if self.dirty() {
            self.set_error("Apply or reload the inspector draft first");
            return;
        }
        match kind {
            AssetKind::Prefab => self.open_prefab(id),
            AssetKind::Material => self.open_material(id),
            _ => {
                let resource = kind
                    .singleton()
                    .or_else(|| kind.location().map(|(r, _)| r))
                    .expect("every other kind lives in a resource");
                self.open_resource(resource);
            }
        }
        self.show_dock(Dock::Inspector);
    }

    fn jump(&mut self, owner: Owner) {
        match owner {
            Owner::Entity(id) | Owner::Instance { entity: id, .. } => {
                self.try_select(Some(id));
                self.frame_selection = true;
            }
            Owner::Prefab(id) => self.open_asset(AssetKind::Prefab, &id),
            Owner::Resource(id) => {
                if self.dirty() {
                    self.set_error("Apply or reload the inspector draft first");
                } else {
                    self.open_resource(&id);
                    self.show_dock(Dock::Inspector);
                }
            }
        }
    }

    /// Why an `asset.*` command cannot run now.
    pub(crate) fn asset_command_blocked(&self, id: &str) -> Option<&'static str> {
        let busy = self.dirty() || self.drag.is_some();
        match id {
            "asset.cancel_thumbnails" if self.assets.thumbs.running().is_none() => {
                Some("no thumbnail job is running")
            }
            "asset.thumbnails" if self.assets.thumbs.explicit_running() => {
                Some("thumbnails are being generated")
            }
            "asset.new_ui_document" if self.world.resources.contains_key("ui.document") => {
                Some("the world already has its ui.document")
            }
            "asset.new_input_map" if self.world.resources.contains_key("input.bindings") => {
                Some("the world already has its input.bindings")
            }
            "asset.place"
            | "asset.rename"
            | "asset.new_material"
            | "asset.new_prefab"
            | "asset.new_machine"
            | "asset.new_ui_document"
            | "asset.new_input_map"
                if busy =>
            {
                Some("apply or reload the inspector draft first")
            }
            _ => None,
        }
    }

    /// Defaults of a New asset command run without its dialog (bridge, shortcut).
    pub(crate) fn default_new_asset(&self, id: &str) -> Option<NewAsset> {
        Some(match id {
            "asset.new_material" => NewAsset::Material {
                id: ops::free_asset_id(&self.world, AssetKind::Material, "material"),
                shader: None,
                tint: None,
            },
            "asset.new_prefab" => NewAsset::Prefab {
                id: ops::free_asset_id(&self.world, AssetKind::Prefab, "prefab"),
                from: None,
            },
            "asset.new_machine" => NewAsset::Machine {
                id: ops::free_asset_id(&self.world, AssetKind::Machine, "machine"),
                initial: None,
            },
            "asset.new_ui_document" => NewAsset::Ui { locale: None },
            "asset.new_input_map" => NewAsset::Input,
            _ => return None,
        })
    }

    /// `asset.*` commands (menu, palette, `editor_view {command, arg}`).
    pub(crate) fn asset_command(
        &mut self,
        id: &str,
        arg: Option<&str>,
    ) -> anyhow::Result<Vec<Action>> {
        let arg = arg.map(str::trim).filter(|a| !a.is_empty());
        let mut actions = vec![];
        if let Some(new) = self.default_new_asset(id) {
            anyhow::ensure!(arg.is_none(), "{id} takes no argument");
            actions.extend(self.create_asset(&new));
            return Ok(actions);
        }
        match (id, arg) {
            ("asset.thumbnails", None) => {
                self.asset_rows();
                let rows = self.assets.rows.as_ref().expect("built above");
                let requests: Vec<Request> = rows
                    .requests
                    .iter()
                    .flatten()
                    .take(thumbs::EXPLICIT_LIMIT)
                    .cloned()
                    .collect();
                let n = requests.len();
                self.assets.thumbs.start(requests, true)?;
                self.show_dock(Dock::Assets);
                self.notice(format!("Generating {n} thumbnail(s) in the background"));
            }
            ("asset.cancel_thumbnails", None) => {
                self.assets.thumbs.cancel();
                self.notice("Cancelling the thumbnail job");
            }
            ("asset.place" | "asset.find_usages" | "asset.rename", None) => {
                self.show_dock(Dock::Assets);
                self.notice(
                    "Pick the asset in the Assets tab (drag it onto the Scene to place it)",
                );
            }
            ("asset.place", Some(arg)) => {
                let (reference, at) = arg.split_once(char::is_whitespace).unwrap_or((arg, ""));
                let (kind, asset) = assets::parse_reference(reference)?;
                let at = if at.trim().is_empty() {
                    None
                } else {
                    let v: Vec<f32> = at
                        .trim()
                        .trim_matches(['[', ']'])
                        .split(',')
                        .map(|p| p.trim().parse::<f32>())
                        .collect::<Result<_, _>>()
                        .map_err(|_| anyhow::anyhow!("position must be x,y,z"))?;
                    anyhow::ensure!(v.len() == 3, "position must be x,y,z");
                    Some([v[0], v[1], v[2]])
                };
                match self.placed(kind, &asset, at) {
                    Ok(created) => {
                        let first = created.ids.first().cloned();
                        actions.push(self.write(created.edits, first));
                    }
                    Err(e) => {
                        self.problem(&e);
                        return Err(e);
                    }
                }
            }
            ("asset.find_usages", Some(arg)) => {
                let (kind, asset) = assets::parse_reference(arg)?;
                self.find_usages(kind, &asset)?;
            }
            ("asset.rename", Some(arg)) => {
                let (reference, new) = arg
                    .split_once(char::is_whitespace)
                    .ok_or_else(|| anyhow::anyhow!("use: KIND:ID NEW"))?;
                let (kind, asset) = assets::parse_reference(reference)?;
                match self.renamed(kind, &asset, new) {
                    Ok(action) => actions.extend(action),
                    Err(e) => {
                        self.problem(&e);
                        return Err(e);
                    }
                }
            }
            ("asset.folder", path) => {
                self.asset_folder(path.unwrap_or(""))?;
                self.show_dock(Dock::Assets);
            }
            ("asset.reveal", None) => {
                self.show_dock(Dock::Assets);
                self.notice("Name the asset: asset.reveal KIND:ID");
            }
            ("asset.reveal", Some(arg)) => {
                let (kind, asset) = assets::parse_reference(arg)?;
                self.asset_rows();
                let rows = self.assets.rows.as_ref().expect("built above");
                let i = rows
                    .find(kind, &asset)
                    .ok_or_else(|| anyhow::anyhow!("no {} '{asset}' in this world", kind.name()))?;
                let path = rows.vpath[i].clone();
                self.asset_folder(&path)?;
                // Unfold the folder and its ancestors.
                let mut end = path.len();
                loop {
                    self.assets.collapsed.remove(&path[..end]);
                    match path[..end].rfind('/') {
                        Some(cut) => end = cut,
                        None => break,
                    }
                }
                self.assets.query.clear();
                self.assets.selected = Some((kind, asset));
                self.assets.rename = None;
                self.show_dock(Dock::Assets);
            }
            (other, Some(_)) => anyhow::bail!("{other} takes no argument"),
            (other, None) => anyhow::bail!("unknown asset command {other}"),
        }
        Ok(actions)
    }

    /// `asset.folder PATH`: shows the tree folder `PATH` (`Assets/…` or a path from the tree;
    /// empty or `Assets` = everything). View state only.
    pub(crate) fn asset_folder(&mut self, path: &str) -> anyhow::Result<()> {
        let path = path.trim().trim_matches('/');
        let path = path
            .strip_prefix("Assets/")
            .or_else(|| (path == "Assets").then_some(""))
            .unwrap_or(path);
        self.asset_rows();
        let rows = self.assets.rows.as_ref().expect("built above");
        self.assets.filter = if path.is_empty() {
            Filter::All
        } else {
            let node = rows.tree.iter().find(|n| n.path == path).ok_or_else(|| {
                anyhow::anyhow!(
                    "no Assets folder '{path}' (folders: {})",
                    rows.tree
                        .iter()
                        .map(|n| n.path.as_str())
                        .take(24)
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            })?;
            match node.kind {
                Some(kind) => Filter::Kind(kind),
                None => Filter::Path(node.path.clone()),
            }
        };
        Ok(())
    }

    /// Folder paths of the Assets tree in display order (tests).
    #[cfg(test)]
    pub(crate) fn asset_tree(&mut self) -> Vec<String> {
        self.asset_rows();
        let rows = self.assets.rows.as_ref().expect("built above");
        rows.tree.iter().map(|n| n.path.clone()).collect()
    }

    /// The Assets tree's current folder (`observe editor.assets.folder`).
    pub(crate) fn asset_folder_path(&self) -> &str {
        match &self.assets.filter {
            Filter::All => "",
            Filter::Kind(kind) => kind.title(),
            Filter::Path(path) => path,
        }
    }

    /// Running thumbnail job for `observe` (`editor.jobs`) and the status bar.
    pub(crate) fn asset_job_observation(&self) -> Option<serde_json::Value> {
        self.assets.thumbs.running().map(|j| j.observation())
    }

    /// Does what a click in the browser asks for.
    fn asset_intent(&mut self, intent: Intent, actions: &mut Vec<Action>) {
        match intent {
            Intent::Open(kind, id) => self.open_asset(kind, &id),
            Intent::Place(kind, id) => actions.extend(self.place_asset(kind, &id, None)),
            Intent::Relist(kind, id) => {
                if let Err(e) = self.list_usages(kind, &id, false) {
                    self.set_error(format!("{e:#}"));
                }
            }
            Intent::Usages(kind, id) => {
                if let Err(e) = self.find_usages(kind, &id) {
                    self.set_error(format!("{e:#}"));
                }
            }
            Intent::Rename(kind, id, new) => actions.extend(self.rename_asset(kind, &id, &new)),
            Intent::Jump(owner) => self.jump(owner),
            Intent::CancelRename => self.assets.rename = None,
            Intent::CloseUsages => self.assets.usages = None,
            Intent::Command(id) => self.invoke(id, actions),
            Intent::Folder(path) => {
                if let Err(e) = self.asset_folder(&path) {
                    self.set_error(format!("{e:#}"));
                }
            }
            // The panel opens it, where its button is.
            Intent::Menu(_) => {}
        }
    }
}
