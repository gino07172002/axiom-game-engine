//! The Assets tab: an Axiom UI panel with the folder tree, the tiles, what is selected and where
//! it is used. Each list writes only what is on screen.
use super::*;
use crate::editor::bars::{hex, BarRun};
use crate::editor::panel::{self, Images, Panel, PanelItem, PanelMenu, Spec};
use crate::editor::rows::grid::{Face, Grid, GridWidget, Hit, Look, Tile};
use crate::editor::rows::{Cell, Row, Rows as List, RowsWidget, Text};
use axiom_ui::{
    indexmap::IndexMap, DisplayCmd, Length, PaintFill, PointerButton, Rect as Place, Shape,
    TypedValue, WidgetEventCtx, WidgetPaintCtx, WidgetPaintProvider,
};
use std::hash::{Hash, Hasher};
use std::sync::{Arc, Mutex, MutexGuard};

const TREE_ROW: f32 = 21.0;
const USAGE_ROW: f32 = 20.0;
/// Left edge of the tree's fold arrows, and their room for each level.
const FOLD: f32 = 6.0;
const LEVEL: f32 = 12.0;
/// Width of the bars between the columns.
const SPLIT: f32 = 6.0;
/// The tiles keep at least this width.
const TILES: f32 = 120.0;

/// The menus of the panel.
const FILTER_MENU: &str = "assets_filter";
const NEW_MENU: &str = "assets_new";
const TILE_MENU: &str = "assets_tile";
const NEW: [(&str, &str); 5] = [
    ("asset.new_material", "Material…"),
    ("asset.new_prefab", "Prefab…"),
    ("asset.new_machine", "FSM Machine…"),
    ("asset.new_ui_document", "UI Document…"),
    ("asset.new_input_map", "Input Map…"),
];

/// The columns beside the tiles: name, the state its bar writes, the state of its width.
const COLUMNS: [[&str; 2]; 3] = [
    ["at_tree", "tree_w"],
    ["at_usages", "usages_w"],
    ["at_details", "details_w"],
];

/// What the panel keeps between frames.
pub(super) struct View {
    grid: Arc<Mutex<Grid>>,
    tree: Arc<Mutex<List>>,
    usages: Arc<Mutex<List>>,
    /// The folders of the tree that are not in a folded one.
    folders: Vec<u32>,
    /// Widths of the tree, the usages and the details.
    widths: [f32; 3],
    /// Where the bars were last dragged to.
    dragged: [f64; 3],
    /// What was last written into the fields and the slider.
    query: String,
    rename: String,
    thumb: f64,
    /// The folder the breadcrumb was made for.
    crumbs: String,
    /// The asset the details were last written for: what their buttons are about.
    details: Option<(AssetKind, String)>,
    /// The tile whose menu is open.
    menu: Option<(AssetKind, String)>,
}

impl Default for View {
    fn default() -> Self {
        Self {
            grid: Default::default(),
            tree: Default::default(),
            usages: Default::default(),
            folders: vec![],
            widths: [150.0, 380.0, 380.0],
            dragged: [0.0; 3],
            query: String::new(),
            rename: String::new(),
            thumb: 0.0,
            crumbs: String::new(),
            details: None,
            menu: None,
        }
    }
}

fn locked<T>(shared: &Mutex<T>) -> MutexGuard<'_, T> {
    // Only this thread uses them; a panic while one was held left at worst half a list.
    shared.lock().unwrap_or_else(|e| e.into_inner())
}

/// A bar between two columns: it writes where in the panel the pointer holds it.
struct SplitWidget;

impl WidgetPaintProvider for SplitWidget {
    fn emit_display_cmds(
        &self,
        _rect: Place,
        _props: &IndexMap<String, TypedValue>,
        _state: &IndexMap<String, TypedValue>,
        _out: &mut Vec<DisplayCmd>,
    ) {
    }

    fn emit_display_cmds_ctx(&self, ctx: &WidgetPaintCtx<'_>, out: &mut Vec<DisplayCmd>) {
        let ink = if ctx.pressed {
            theme::ACCENT
        } else if ctx.hovered {
            theme::MUTED
        } else {
            theme::BORDER
        };
        let r = ctx.rect;
        out.push(DisplayCmd::DrawGeometry {
            shape: Shape::rect(r.x + r.w * 0.5 - 0.5, r.y, 1.0, r.h),
            fill: Some(PaintFill::Solid(crate::editor::rows::color(ink))),
            stroke: None,
            shadow: None,
            antialias: false,
        });
    }

    fn cursor_icon(
        &self,
        _props: &IndexMap<String, TypedValue>,
        _state: &IndexMap<String, TypedValue>,
    ) -> Option<&'static str> {
        Some("ew-resize")
    }

    fn on_pointer_event(
        &self,
        ctx: &mut WidgetEventCtx<'_>,
        kind: &str,
        button: PointerButton,
        x: f32,
        _y: f32,
    ) -> bool {
        match kind {
            "pointerdown" if button == PointerButton::Left => {
                ctx.request_capture = Some(true);
                ctx.dirty_paint = true;
                true
            }
            "pointermove" if ctx.pressed => {
                ctx.propose_bind_write(TypedValue::Float(x.into()));
                true
            }
            "pointerup" => {
                ctx.request_capture = Some(false);
                ctx.dirty_paint = true;
                true
            }
            _ => false,
        }
    }
}

fn spec(scale: f32, view: [Arc<Mutex<List>>; 2], grid: Arc<Mutex<Grid>>) -> Spec {
    let (card, text, muted) = (hex(theme::CARD), hex(theme::TEXT), hex(MUTED));
    let (surface, control) = (hex(theme::SURFACE), hex(theme::CONTROL));
    let button =
        format!("h=24 radius=5 font=12.5 weight=400 bg={control} border={control} color={text}");
    let crumb =
        format!("h=24 radius=5 font=13 weight=400 bg={surface} border={surface} color={text}");
    // Icon buttons: `state` names the values of one that can be on.
    let tool = |id: &str, icon: Icon, tip: &str, state: bool, more: &str| {
        let (ink, back) = if state {
            (format!("@{id}_ink"), format!("@{id}_bg"))
        } else {
            (text.clone(), surface.clone())
        };
        format!(
            "Button #{id} \"\" w=24 h=24 radius=5 bg={back} border={surface} {} icon_tint={ink} tooltip=\"{tip}\" {more} -> {id}",
            panel::icon(icon, 16.0, scale)
        )
    };
    let document = format!(
        r#"use Studio

Window #root "":
  Column fill gap=4:
    WrapRow #bar gap=4 align=center justify=space-between:
      Row gap=0 align=center:
        Button #crumb_root "Assets" {crumb} -> root
        for c in @crumbs key=c.n:
          Text "›" pad=0 font=13 color={muted}
          Button @c.name {crumb} -> crumb(@c.n)
      Row gap=4 align=center:
        {tiles}
        {list}
        Slider #size w=150 h=24 min={min} max={max} step=1 visible=@is_grid tooltip="Thumbnail size" <-> thumb
        Box w=1 h=18 bg={border}
        Input #search placeholder="Search assets…" w=160 h=24 font=12.5 <-> query
        {filter}
        Box w=1 h=18 bg={border}
        Button #new "New…" {button} disabled=@busy -> new
        Progress #progress text=@progress w=90 h=18 visible=@making min=0 max=1 value=@made font=11 bg={card} bar_color={bar}
        Button #cancel "Cancel" {button} visible=@making -> cancel
        {generate}
    Row #body fill gap=0:
      Tree #tree w=@tree_w
      Split #split_tree w={SPLIT} <-> at_tree
      Column fill gap=4:
        Text #note @note visible=@has_note wrap=true font=11 color={muted}
        Grid #grid fill
      Split #split_usages w={SPLIT} visible=@has_usages <-> at_usages
      Column #usages w=@usages_w visible=@has_usages gap=4:
        Row gap=6 align=center:
          Text #usages_title @usages_title fill h=20 truncate=true font=11 color={muted}
          Button #usages_close "Close" h=20 radius=5 font=11 weight=400 bg={control} border={control} color={text} -> close_usages
        Usages #usage_rows fill
      Split #split_details w={SPLIT} visible=@has_selected <-> at_details
      ScrollView #details w=@details_w visible=@has_selected:
        Column w=@details_in gap=6 pad=4:
          WrapRow gap=6 align=center:
            Text @badge font=12.5 weight=700 font_family=monospace color=@badge_ink
            Text #selected @selected font=12.5 font_family=monospace color={accent}
            Text #detail @detail hit font=11 color={muted} tooltip=@path
          WrapRow gap=6 align=center:
            Button #open "Open" {button} disabled=@busy -> open
            Button #place "Place in Scene" {button} disabled=@no_place tooltip="Or drag the asset onto the Scene view" -> place
            Button #find "Find Usages" {button} -> find
            Button #rename "Rename…" {button} disabled=@no_rename -> rename
          WrapRow gap=6 align=center visible=@renaming:
            Input #rename_text w=200 h=24 font=12.5 <-> rename -> apply
            Button #rename_apply "Apply" {button} disabled=@busy -> apply
            Button #rename_cancel "Cancel" {button} -> cancel_rename
          Text #rename_acl @rename_acl visible=@renaming wrap=true font=11 color={muted}
"#,
        list = tool("list", Icon::List, "List", true, ""),
        tiles = tool("tiles", Icon::Grid, "Grid", true, ""),
        filter = tool("filter", Icon::Filter, "Filter by kind", true, ""),
        generate = tool(
            "generate",
            Icon::Texture,
            "Generate every model / image / material thumbnail in the background (cached by content hash)",
            false,
            "disabled=@generating",
        ),
        min = THUMB_RANGE.start(),
        max = THUMB_RANGE.end(),
        border = hex(theme::BORDER),
        bar = hex(theme::ACCENT_SOFT),
        accent = hex(ACCENT),
    );
    let [tree, usages] = view;
    locked(&tree).scale = scale;
    locked(&usages).scale = scale;
    Spec {
        document,
        widgets: vec![
            ("Tree", Arc::new(RowsWidget(tree))),
            ("Usages", Arc::new(RowsWidget(usages))),
            ("Grid", Arc::new(GridWidget::new(grid, scale))),
            ("Split", Arc::new(SplitWidget)),
        ],
    }
}

/// The path of the folder `filter` shows.
fn folder(filter: &Filter) -> &str {
    match filter {
        Filter::All => "",
        Filter::Kind(kind) => kind.title(),
        Filter::Path(path) => path,
    }
}

/// `path` up to its segment `n`.
fn up_to(path: &str, n: usize) -> &str {
    let end = path
        .match_indices('/')
        .nth(n)
        .map_or(path.len(), |(at, _)| at);
    &path[..end]
}

fn text(text: String, color: Color32, size: f32) -> Text {
    Text {
        text,
        color,
        size,
        mono: false,
        width: 0.0,
        cut: false,
    }
}

/// One row of the folder tree: its place, the fold arrow (`Some(open)` when it has children),
/// the folder, its name and how many assets are in it.
fn write_folder(
    row: &mut Row,
    name: &str,
    count: usize,
    depth: usize,
    selected: bool,
    fold: Option<bool>,
) {
    if depth > 0 {
        row.add(Cell::Text(Text {
            // With the gap after a cell, a level is LEVEL wide.
            width: indent(depth) - 8.0,
            ..text(String::new(), MUTED, 11.0)
        }));
    }
    match fold {
        Some(open) => row.add(Cell::Icon {
            icon: if open {
                Icon::ChevronDown
            } else {
                Icon::ChevronRight
            },
            size: 14.0,
            tint: MUTED,
        }),
        None => row.add(Cell::Text(Text {
            width: 14.0,
            ..text(String::new(), MUTED, 11.0)
        })),
    };
    row.add(Cell::Icon {
        icon: if selected || fold == Some(true) {
            Icon::FolderOpen
        } else {
            Icon::Folder
        },
        size: 16.0,
        tint: if selected { ACCENT } else { MUTED },
    });
    let ink = if selected {
        theme::TEXT
    } else {
        Color32::LIGHT_GRAY
    };
    row.add(Cell::Text(Text {
        cut: true,
        ..text(name.to_owned(), ink, 12.5)
    }));
    row.add(Cell::Space);
    row.add(Cell::Text(text(count.to_string(), MUTED, 11.0)));
    row.select(selected);
    if fold.is_some() {
        row.tip("The arrow expands / collapses it");
    }
}

/// The ID of a row or a tile, from what it stands for.
fn id_of(thing: impl Hash) -> u64 {
    let mut id = std::hash::DefaultHasher::new();
    thing.hash(&mut id);
    id.finish()
}

fn indent(depth: usize) -> f32 {
    depth.min(8) as f32 * LEVEL
}

impl AssetBrowser {
    /// The input of a frame, as what it asks for.
    fn input(&mut self, ui: &Ui, panel: &mut Panel, intents: &mut Vec<Intent>) {
        for action in panel.take() {
            // Another one was selected since: the button pressed was not about it.
            let selected = self.selected.clone();
            let selected = selected.filter(|s| self.view.details.as_ref() == Some(s));
            let of_selected = |intent: fn(AssetKind, String) -> Intent| {
                selected.clone().map(|(kind, id)| intent(kind, id))
            };
            match action.name.as_str() {
                "root" => intents.push(Intent::Folder(String::new())),
                "crumb" => {
                    if let Some(n) = action.args.first().and_then(|n| n.parse().ok()) {
                        let path = up_to(folder(&self.filter), n);
                        intents.push(Intent::Folder(path.to_owned()));
                    }
                }
                "list" => self.list = true,
                "tiles" => self.list = false,
                "generate" => intents.push(Intent::Command("asset.thumbnails")),
                "cancel" => intents.push(Intent::Command("asset.cancel_thumbnails")),
                "filter" => intents.push(Intent::Menu(FILTER_MENU)),
                "new" => intents.push(Intent::Menu(NEW_MENU)),
                "open" => intents.extend(of_selected(Intent::Open)),
                "place" => intents.extend(of_selected(Intent::Place)),
                "find" => intents.extend(of_selected(Intent::Usages)),
                "rename" => {
                    if let Some((_, id)) = selected {
                        self.rename = Some(id);
                    }
                }
                "apply" if self.rename.is_some() => {
                    // The text field's Enter, too: with what is in the field now.
                    let typed = panel.session().state_str("rename").map(str::to_owned);
                    if let (Some((kind, id)), Some(new)) = (selected, typed) {
                        intents.push(Intent::Rename(kind, id, new));
                    }
                }
                "cancel_rename" => intents.push(Intent::CancelRename),
                "close_usages" => intents.push(Intent::CloseUsages),
                _ => {}
            }
        }
        // Fields and the slider: a value other than the one written was typed.
        let session = panel.session();
        if let Some(typed) = session.state_str("query") {
            if typed != self.view.query {
                typed.clone_into(&mut self.query);
            }
        }
        if let (Some(typed), Some(new)) = (session.state_str("rename"), &mut self.rename) {
            if typed != self.view.rename {
                typed.clone_into(new);
            }
        }
        if let Some(thumb) = session.state_f64("thumb").filter(|t| *t != self.view.thumb) {
            self.thumb = thumb as f32;
        }
        let ends = [
            None,
            panel.rect("usages").map(|r| r.right()),
            panel.rect("details").map(|r| r.right()),
        ];
        let left = panel.rect("body").map_or(0.0, |r| r.left());
        for (n, [at, _]) in COLUMNS.into_iter().enumerate() {
            let Some(x) = panel.session().state_f64(at) else {
                continue;
            };
            if std::mem::replace(&mut self.view.dragged[n], x) == x {
                continue;
            }
            // The pointer is in the middle of the bar.
            let x = x as f32;
            self.view.widths[n] = match ends[n] {
                None => x - SPLIT * 0.5,
                Some(end) => end - left - x - SPLIT * 0.5,
            }
            .max(60.0);
        }
        let Some(rows) = &self.rows else { return };
        let mut tree = locked(&self.view.tree);
        let x = tree.clicked_x;
        for (id, button) in tree.clicks() {
            if button != PointerButton::Left {
                continue;
            }
            if id == id_of("") {
                intents.push(Intent::Folder(String::new()));
                continue;
            }
            let Some(node) = rows.tree.iter().find(|node| id_of(&*node.path) == id) else {
                continue;
            };
            let arrow = FOLD + indent(node.depth + 1);
            if !(node.children && (arrow - 3.0..arrow + 18.0).contains(&x)) {
                intents.push(Intent::Folder(node.path.clone()));
            } else if !self.collapsed.remove(&node.path) {
                self.collapsed.insert(node.path.clone());
            }
        }
        drop(tree);
        if let Some(view) = &self.usages {
            for (id, button) in locked(&self.view.usages).clicks() {
                let at = view.lines.iter().position(|line| id_of(line) == id);
                let usage = at.and_then(|at| view.rows.get(at));
                if let (Some(usage), PointerButton::Left) = (usage, button) {
                    intents.push(Intent::Jump(usage.owner.clone()));
                }
            }
        }
        for hit in locked(&self.view.grid).hits() {
            let (Hit::Click(id, _) | Hit::Drag(id)) = hit;
            // Not through `shown`, which is still of the revision before.
            let Some(entry) = rows
                .entries
                .iter()
                .find(|e| id_of((e.kind.name(), &e.id)) == id)
            else {
                continue;
            };
            let this = (entry.kind, entry.id.clone());
            if hit == Hit::Click(id, PointerButton::Right) {
                self.view.menu = Some(this);
                intents.push(Intent::Menu(TILE_MENU));
                continue;
            }
            if let Hit::Drag(_) = hit {
                // The Scene and the reference fields take it from egui.
                let (kind, id) = this.clone();
                egui::DragAndDrop::set_payload(ui.ctx(), AssetDrag { kind, id });
            } else if hit != Hit::Click(id, PointerButton::Left) {
                continue;
            } else if ui.input(|i| {
                i.pointer
                    .button_double_clicked(egui::PointerButton::Primary)
            }) {
                intents.push(Intent::Open(entry.kind, entry.id.clone()));
            }
            if self.selected.as_ref() != Some(&this) {
                self.selected = Some(this);
                self.rename = None;
            }
        }
    }

    /// Takes what was picked in the menus of the panel.
    fn picked(&mut self, menu: &str, at: usize, ctx: &egui::Context) -> Option<Intent> {
        match menu {
            FILTER_MENU => {
                self.filter = match at.checked_sub(1).and_then(|at| AssetKind::ALL.get(at)) {
                    Some(kind) => Filter::Kind(*kind),
                    None => Filter::All,
                };
                None
            }
            NEW_MENU => NEW.get(at).map(|(command, _)| Intent::Command(command)),
            _ => {
                let (kind, id) = self.view.menu.take()?;
                // It may be gone since the menu was drawn.
                self.rows.as_ref()?.find(kind, &id)?;
                Some(match at {
                    0 => Intent::Open(kind, id),
                    1 => Intent::Place(kind, id),
                    2 => Intent::Usages(kind, id),
                    3 => {
                        self.selected = Some((kind, id.clone()));
                        self.rename = Some(id);
                        return None;
                    }
                    _ => {
                        let path = None;
                        ctx.copy_text(AssetEntry { kind, id, path }.reference());
                        return None;
                    }
                })
            }
        }
    }

    /// The entries the filter and the search leave, made anew when one of them changed.
    fn refresh_shown(&mut self, rows: &Rows) {
        // Compared in place: nothing is built unless the version, filter or query changed.
        let fresh = |((version, filter, query), _): &((u64, Filter, String), Vec<u32>)| {
            *version == rows.version && *filter == self.filter && *query == self.query
        };
        if self.shown.as_ref().is_some_and(fresh) {
            return;
        }
        let lower = self.query.to_lowercase();
        let tokens: Vec<&str> = lower.split_whitespace().collect();
        let shown = (0..rows.entries.len())
            .filter(|&i| rows.matches(i, &self.filter, &tokens))
            .map(|i| i as u32)
            .collect();
        self.shown = Some((
            (rows.version, self.filter.clone(), self.query.clone()),
            shown,
        ));
        self.filters += 1;
    }

    /// The columns of `room` as wide as they were made, and narrower where the tiles would not
    /// have their room.
    fn column_widths(&self, room: f32, shown: [bool; 3]) -> [f32; 3] {
        let mut left = room - TILES;
        let mut widths = self.view.widths;
        let mut others = shown.iter().filter(|shown| **shown).count() as f32;
        for (width, shown) in widths.iter_mut().zip(shown) {
            if shown {
                *width = width.min((left / others).max(60.0)).floor();
                left -= *width + SPLIT;
                others -= 1.0;
            }
        }
        widths
    }

    fn write(&mut self, panel: &mut Panel, rows: &Rows, images: &Images, busy: bool) {
        let at = |(kind, id): &(AssetKind, String)| rows.find(*kind, id);
        let selected = self.selected.as_ref().and_then(at);
        let entry = selected.map(|i| &rows.entries[i]);
        self.write_bar(panel, busy);
        let usages = (self.usages.as_ref())
            .filter(|u| entry.is_some_and(|e| u.kind == e.kind && u.id == e.id));
        let mut v = panel.values();
        v.flag("has_selected", entry.is_some());
        v.flag("has_usages", usages.is_some());
        let shown = self.shown.as_ref().map_or(&[][..], |(_, shown)| shown);
        v.flag("has_note", shown.is_empty());
        v.text("note", if rows.entries.is_empty() {
            "This world names no assets yet: New… creates a material, prefab, FSM machine, UI document or input map."
        } else {
            "No asset matches the search / filter."
        });
        if let (Some(i), Some(entry)) = (selected, entry) {
            let (badge, ink) = badge(entry.kind);
            v.text("badge", badge);
            v.ink("badge_ink", ink);
            v.text("selected", &entry.id);
            v.text("detail", &rows.detail[i]);
            v.text("path", entry.path.as_deref().unwrap_or(""));
            v.flag("no_place", busy || !entry.kind.placeable());
            let fixed = entry.kind.singleton().is_some();
            v.flag("no_rename", busy || fixed || self.rename.is_some());
            v.flag("renaming", self.rename.is_some());
            if let Some(new) = &self.rename {
                v.text("rename", new);
                let (kind, id, new) = (entry.kind.name(), &entry.id, new.trim());
                v.text(
                    "rename_acl",
                    format_args!(
                        "ACL: asset rename {kind}:{id} {new}  (fixes {} reference(s), one revision)",
                        rows.refs[i]
                    ),
                );
            }
        }
        if let Some(view) = usages {
            v.text(
                "usages_title",
                format_args!(
                    "{} usage(s) · ACL: usages {}:{}",
                    view.rows.len(),
                    view.kind.name(),
                    view.id
                ),
            );
        }
        let room = panel.size("body").x;
        let widths = self.column_widths(room, [true, usages.is_some(), entry.is_some()]);
        // The details wrap inside their scroll bar.
        let inner = ("details_in", widths[2] - 14.0);
        let widths = COLUMNS.into_iter().map(|[_, name]| name).zip(widths);
        for (name, width) in widths.chain([inner]) {
            let width = TypedValue::Length(Length::Px(width));
            if panel.session().state(name) != Some(&width) {
                panel.session().set_state(name, width);
            }
        }
        let height = panel.height("usage_rows");
        let mut changed =
            usages.is_some_and(|usages| write_usages(&self.view.usages, height, usages));
        changed |= self.write_tree(panel.height("tree"), rows);
        changed |= self.write_tiles(panel.size("grid").into(), rows, selected, images);
        if changed {
            panel.redraw();
        }
    }

    fn write_bar(&mut self, panel: &mut Panel, busy: bool) {
        let path = folder(&self.filter);
        let session = panel.session();
        if session.state("crumbs").is_none() || self.view.crumbs != path {
            path.clone_into(&mut self.view.crumbs);
            let crumb = |(n, name): (usize, &str)| {
                let n = ("n".to_owned(), TypedValue::Int(n as i64));
                let name = ("name".to_owned(), TypedValue::String(name.to_owned()));
                TypedValue::Record([n, name].into_iter().collect())
            };
            let names = path.split('/').filter(|name| !name.is_empty());
            let crumbs = names.enumerate().map(crumb).collect();
            session.set_state("crumbs", TypedValue::List(crumbs));
        }
        for [at, _] in COLUMNS {
            if session.state(at).is_none() {
                session.set_state(at, 0.0);
            }
        }
        let thumb = f64::from(self.thumb);
        if session.state_f64("thumb") != Some(thumb) {
            session.set_state("thumb", thumb);
        }
        self.view.thumb = thumb;
        let mut v = panel.values();
        for (ink, back, on) in [
            ("list_ink", "list_bg", self.list),
            ("tiles_ink", "tiles_bg", !self.list),
            ("filter_ink", "filter_bg", self.filter != Filter::All),
        ] {
            let soft = theme::ACCENT_SOFT;
            v.ink(ink, if on { ACCENT } else { theme::TEXT });
            v.ink(back, if on { soft } else { theme::SURFACE });
        }
        v.flag("is_grid", !self.list);
        v.text("query", &self.query);
        v.flag("busy", busy);
        v.flag("generating", self.thumbs.explicit_running());
        let job = self.thumbs.running().map(|job| job.progress());
        v.flag("making", job.is_some());
        if let Some((done, total)) = job {
            v.text("progress", format_args!("{done}/{total}"));
            let made = done as f64 / total.max(1) as f64;
            if panel.session().state_f64("made") != Some(made) {
                panel.session().set_state("made", made);
            }
        }
    }

    fn write_tree(&mut self, height: f32, rows: &Rows) -> bool {
        let open = folder(&self.filter);
        let mut key = std::hash::DefaultHasher::new();
        (rows.version, open).hash(&mut key);
        let mut hidden_below: Option<usize> = None;
        self.view.folders.clear();
        for (at, node) in rows.tree.iter().enumerate() {
            if hidden_below.is_some_and(|depth| node.depth > depth) {
                continue;
            }
            let folded = self.collapsed.contains(&node.path);
            hidden_below = folded.then_some(node.depth);
            (at, folded).hash(&mut key);
            self.view.folders.push(at as u32);
        }
        let mut list = locked(&self.view.tree);
        list.height = TREE_ROW;
        let count = self.view.folders.len() + 1;
        list.fill(height, count, key.finish(), |at, row| {
            let Some(at) = at.checked_sub(1) else {
                let all = rows.entries.len();
                row.id(id_of(""));
                return write_folder(row, "Assets/", all, 0, open.is_empty(), None);
            };
            let node = &rows.tree[self.view.folders[at] as usize];
            row.id(id_of(&*node.path));
            let fold = (node.children).then(|| !self.collapsed.contains(&node.path));
            let selected = open == node.path;
            write_folder(row, &node.name, node.count, node.depth + 1, selected, fold);
        })
    }

    /// The entries on screen; what is not made of them yet joins the next thumbnail job.
    fn write_tiles(
        &mut self,
        view: [f32; 2],
        rows: &Rows,
        selected: Option<usize>,
        images: &Images,
    ) -> bool {
        let look = if self.list {
            Look {
                list: true,
                tile: [0.0, LIST_ROW],
            }
        } else {
            let size = cell_size(self.thumb);
            Look {
                list: false,
                tile: [size.x, size.y],
            }
        };
        let shown = self.shown.as_ref().map_or(&[][..], |(_, shown)| shown);
        let thumbs = &mut self.thumbs;
        let write = |at: usize, tile: &mut Tile, fresh: bool| {
            let i = shown[at] as usize;
            let request = rows.requests[i].as_ref();
            let face = match thumbs.shown(images, request) {
                Shown::Texture(picture) => Face::Picture(picture),
                Shown::Pending => Face::Pending,
                Shown::Failed => Face::Failed,
                Shown::None => Face::Icon,
            };
            let selected = selected == Some(i);
            if !fresh && tile.face == face && tile.selected == selected {
                return false;
            }
            (tile.face, tile.selected) = (face, selected);
            let entry = &rows.entries[i];
            tile.id = id_of((entry.kind.name(), &entry.id));
            let (badge, ink) = badge(entry.kind);
            (tile.badge, tile.ink) = (badge, ink);
            tile.icon = Some(kind_icon(entry.kind));
            tile.label.clone_from(&entry.id);
            tile.detail.clone_from(&rows.detail[i]);
            tile.tip = tip(entry, &rows.detail[i], thumbs.failure(request));
            true
        };
        locked(&self.view.grid).fill(view, look, shown.len(), self.filters as u64, write)
    }
}

fn tip(entry: &AssetEntry, detail: &str, failure: Option<&str>) -> String {
    let mut tip = format!("{} · {detail}\n", entry.reference());
    if let Some(path) = &entry.path {
        tip += path;
        tip.push('\n');
    }
    tip += "Drag onto the Scene or a reference field";
    if let Some(failure) = failure {
        tip += "\nThumbnail failed: ";
        tip += failure;
    }
    tip
}

fn write_usages(list: &Mutex<List>, height: f32, view: &UsageView) -> bool {
    let mut key = std::hash::DefaultHasher::new();
    (view.version, view.kind, &view.id).hash(&mut key);
    let mut list = locked(list);
    list.height = USAGE_ROW;
    list.fill(height, view.rows.len(), key.finish(), |at, row| {
        row.id(id_of(&view.lines[at]));
        row.add(Cell::Text(Text {
            cut: true,
            ..text(view.lines[at].clone(), theme::TEXT, 11.0)
        }));
    })
}

impl Editor {
    /// The Assets tab body.
    pub(in crate::editor) fn asset_browser(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        let view = &self.assets.view;
        let lists = [view.tree.clone(), view.usages.clone()];
        let grid = view.grid.clone();
        let spec = |scale| spec(scale, lists, grid);
        self.show_panel(ui, "assets", spec, |editor, ui, panel| {
            editor.asset_frame(ui, panel, actions)
        });
    }

    fn asset_frame(
        &mut self,
        ui: &mut Ui,
        panel: &mut Panel,
        actions: &mut Vec<Action>,
    ) -> anyhow::Result<()> {
        panel.begin(ui)?;
        self.asset_rows();
        if self.assets.thumb <= 0.0 {
            self.assets.thumb = THUMB_DEFAULT;
        }
        let mut intents = vec![];
        self.assets.input(ui, panel, &mut intents);
        if !panel.holds() {
            // Also when the panel was hidden with a button down.
            let view = &self.assets.view;
            locked(&view.grid).release();
            locked(&view.tree).release();
            locked(&view.usages).release();
        }
        for menu in [FILTER_MENU, NEW_MENU, TILE_MENU] {
            let at = self.take_pick(menu).and_then(|at| at.parse().ok());
            if let Some(at) = at {
                intents.extend(self.assets.picked(menu, at, ui.ctx()));
            }
        }
        for intent in intents {
            if let Intent::Menu(menu) = intent {
                self.panel_menu = self.asset_menu(menu, ui, panel);
                ui.ctx().request_repaint();
            } else {
                self.asset_intent(intent, actions);
            }
        }
        // A command may have changed the world's assets, or what is selected.
        self.asset_rows();
        let busy = self.dirty() || self.previewing;
        let images = self.panels.images().clone();
        let mut b = std::mem::take(&mut self.assets);
        let rows = b.rows.take().expect("asset_rows built it");
        let listed_again = b.usages.as_ref().filter(|u| {
            // The world changed while the list was shown: list it again.
            u.version != rows.version
                && b.selected.as_ref() == Some(&(u.kind, u.id.clone()))
                && rows.find(u.kind, &u.id).is_some()
        });
        let again = listed_again.map(|u| Intent::Relist(u.kind, u.id.clone()));
        b.refresh_shown(&rows);
        b.thumbs.begin();
        let result = panel.end(ui, Some("grid"), |panel| {
            b.write(panel, &rows, &images, busy);
        });
        b.thumbs.end();
        b.view.query.clone_from(&b.query);
        if b.view.details != b.selected {
            b.view.details.clone_from(&b.selected);
        }
        if let Some(new) = &b.rename {
            b.view.rename.clone_from(new);
        }
        #[cfg(test)]
        self.mark_assets(panel, &b, &rows);
        b.rows = Some(rows);
        self.assets = b;
        result?;
        if let Some(again) = again {
            self.asset_intent(again, actions);
            ui.ctx().request_repaint();
        }
        if let Some(drag) = egui::DragAndDrop::payload::<AssetDrag>(ui.ctx()) {
            // It leaves the panel: the name beside the pointer is egui's until the Scene and the
            // Inspector are not.
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
            if let Some(at) = ui.ctx().pointer_latest_pos() {
                let layer =
                    egui::LayerId::new(egui::Order::Tooltip, egui::Id::new("asset_drag_ghost"));
                ui.ctx().layer_painter(layer).text(
                    at + vec2(14.0, 0.0),
                    egui::Align2::LEFT_CENTER,
                    &drag.id,
                    egui::FontId::proportional(13.0),
                    ACCENT,
                );
            }
        }
        Ok(())
    }

    fn asset_menu(&self, menu: &'static str, ui: &Ui, panel: &Panel) -> Option<PanelMenu> {
        let below = |id: &str| panel.rect(id).map(|r| r.left_bottom() + vec2(0.0, 2.0));
        let at = match menu {
            FILTER_MENU => below("filter"),
            NEW_MENU => below("new"),
            _ => ui.ctx().pointer_latest_pos(),
        }?;
        Some(PanelMenu {
            panel: "assets",
            id: menu,
            at,
            items: Box::new(move |editor| editor.asset_items(menu)),
        })
    }

    /// The entries of a menu now; none when what it is about is gone.
    fn asset_items(&self, menu: &'static str) -> Vec<PanelItem> {
        let busy = self.dirty() || self.previewing;
        let rows = self.assets.rows.as_ref();
        let items: Vec<(String, bool, bool)> = match menu {
            FILTER_MENU => {
                let filter = &self.assets.filter;
                let all = ("All kinds".to_owned(), *filter == Filter::All, false);
                let kind = |(kind, title, _): &(AssetKind, String, usize)| {
                    (title.clone(), *filter == Filter::Kind(*kind), false)
                };
                let kinds = rows.map_or(&[][..], |rows| &rows.kind_titles);
                std::iter::once(all).chain(kinds.iter().map(kind)).collect()
            }
            NEW_MENU => {
                let item = |(command, title): (&str, &str)| {
                    let blocked = self.asset_command_blocked(command).is_some();
                    (title.to_owned(), false, blocked)
                };
                NEW.into_iter().map(item).collect()
            }
            _ => {
                let tile = self.assets.view.menu.as_ref();
                let there = |(kind, id): &&(AssetKind, String)| {
                    rows.is_some_and(|rows| rows.find(*kind, id).is_some())
                };
                let Some((kind, _)) = tile.filter(there) else {
                    return vec![];
                };
                let items = [
                    ("Open", busy),
                    ("Place in Scene", busy || !kind.placeable()),
                    ("Find Usages", false),
                    ("Rename…", busy || kind.singleton().is_some()),
                    ("Copy reference", false),
                ];
                let item = |(title, off): (&str, bool)| (title.to_owned(), false, off);
                items.into_iter().map(item).collect()
            }
        };
        let item = |(n, (label, checked, disabled)): (usize, _)| PanelItem {
            label,
            checked,
            disabled,
            run: BarRun::Pick(menu, n.to_string()),
        };
        items.into_iter().enumerate().map(item).collect()
    }

    #[cfg(test)]
    fn mark_assets(&mut self, panel: &Panel, b: &AssetBrowser, rows: &Rows) {
        let ours = |key: &str| key.starts_with("asset") || key.starts_with("usage:");
        self.rects.retain(|key, _| !ours(key));
        let mut mark = |key: String, rect: Option<Rect>| {
            self.rects.extend(rect.map(|r| (key, r)));
        };
        for (key, id) in [
            ("clip", "body"),
            ("crumb:root", "crumb_root"),
            ("thumbnails", "generate"),
            ("cancel", "cancel"),
            ("filter", "filter"),
            ("new", "new"),
            ("size", "size"),
            ("search", "search"),
            ("view:List", "list"),
            ("view:Grid", "tiles"),
            ("split:tree", "split_tree"),
            ("split:usages", "split_usages"),
            ("split:details", "split_details"),
            ("usages_close", "usages_close"),
            ("grid", "grid"),
            ("place", "place"),
            ("open", "open"),
            ("usages", "find"),
            ("rename", "rename"),
            ("rename_text", "rename_text"),
            ("rename_apply", "rename_apply"),
            ("rename_cancel", "rename_cancel"),
        ] {
            mark(format!("assets:{key}"), panel.rect(id));
        }
        for n in 0..folder(&b.filter).split('/').count() {
            mark(
                format!("assets:crumb:{n}"),
                panel.rect(&format!("crumbs_{n}_1")),
            );
        }
        for at in 0..=b.view.folders.len() {
            let key = match at
                .checked_sub(1)
                .map(|at| &rows.tree[b.view.folders[at] as usize])
            {
                None => "assets:tree:root".to_owned(),
                Some(TreeNode { kind: Some(k), .. }) => format!("assets:kind:{}", k.name()),
                Some(node) => format!("assets:tree:{}", node.path),
            };
            mark(
                key,
                panel.place_of("tree", |r| locked(&b.view.tree).place(r, at)),
            );
        }
        let usages = b.usages.as_ref().map_or(0, |u| u.rows.len());
        for n in 0..usages {
            let place = |r| locked(&b.view.usages).place(r, n);
            mark(format!("usage:{n}"), panel.place_of("usage_rows", place));
        }
        let shown = b.shown.as_ref().map_or(&[][..], |(_, shown)| shown);
        let mut places = vec![];
        panel.place_of("grid", |r| {
            places = locked(&b.view.grid).places(r);
            None
        });
        for (at, place) in places {
            let entry = &rows.entries[shown[at] as usize];
            let key = format!("asset:{}:{}", entry.kind.name(), entry.id);
            mark(key, panel.place_of("grid", |_| Some(place)));
        }
    }
}
