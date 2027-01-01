//! Dockable editor panels: where every tab is, the persisted form and the built-in layouts
//! (`dock_area` draws them and takes the pointer).
//!
//! The layout is saved in the editor preferences as a small JSON tree of tab names: unknown or
//! repeated names are dropped one by one (a newer build may add tabs).
//!
//! Spec v1: `{"v":1,"main":NODE|null,"windows":[{"rect":[x,y,w,h],"node":NODE}]}` where
//! `NODE = {"tabs":["scene",…],"active":0} | {"split":"h"|"v","fraction":F,"a":NODE,"b":NODE}`
//! and `F` is the share of `a` (left / top).
use super::Dock;
use crate::ui_shell;
use crate::ui_shell::Rect;
use serde_json::{json, Value};
use std::hash::{Hash, Hasher};

/// Built-in named layouts (not stored in the preferences file).
pub(crate) const BUILTIN: [&str; 3] = ["Default", "Tall Inspector", "Classic"];
/// Version of the built-in Default. A saved current layout from an older Default is replaced
/// by the new one once (named layouts are kept; Classic is the previous arrangement).
pub(crate) const LAYOUT_VERSION: u32 = 3;
/// The tabs that shared the old bottom dock; a reopened one joins the others.
const BOTTOM: [Dock; 11] = [
    Dock::Changes,
    Dock::Proposals,
    Dock::History,
    Dock::Problems,
    Dock::Scenarios,
    Dock::Graphs,
    Dock::Assets,
    Dock::Agent,
    Dock::Console,
    Dock::Profiler,
    Dock::Trace,
];
const MAX_DEPTH: usize = 12;
pub(crate) const MAX_WINDOWS: usize = 8;
pub(crate) const MIN_WINDOW: ui_shell::Vec2 = ui_shell::vec2(160.0, 100.0);
pub(crate) const MAX_NAMED: usize = 32;
/// Where the World tab opens when it is not in the layout (the old floating window).
const WORLD_WINDOW: [f32; 4] = [300.0, 50.0, 400.0, 560.0];

impl Dock {
    pub(crate) const ALL: [Dock; 21] = [
        Dock::Hierarchy,
        Dock::Scene,
        Dock::Game,
        Dock::Inspector,
        Dock::Changes,
        Dock::Proposals,
        Dock::History,
        Dock::Problems,
        Dock::Scenarios,
        Dock::Graphs,
        Dock::Assets,
        Dock::Agent,
        Dock::World,
        Dock::UiEditor,
        Dock::Console,
        Dock::Profiler,
        Dock::Trace,
        Dock::InputMap,
        Dock::Localization,
        Dock::Animation,
        Dock::Vfx,
    ];
    /// Stable name used by the preferences file, `window.*` commands and `editor_view {dock}`.
    pub(crate) fn name(self) -> &'static str {
        match self {
            Dock::Hierarchy => "hierarchy",
            Dock::Scene => "scene",
            Dock::Game => "game",
            Dock::Inspector => "inspector",
            Dock::Changes => "changes",
            Dock::Proposals => "proposals",
            Dock::History => "history",
            Dock::Problems => "problems",
            Dock::Scenarios => "scenarios",
            Dock::Graphs => "graphs",
            Dock::Assets => "assets",
            Dock::Agent => "agent",
            Dock::World => "world",
            Dock::UiEditor => "ui_editor",
            Dock::Console => "console",
            Dock::Profiler => "profiler",
            Dock::Trace => "trace",
            Dock::InputMap => "input_map",
            Dock::Localization => "localization",
            Dock::Animation => "animation",
            Dock::Vfx => "vfx",
        }
    }
    pub(crate) fn from_name(name: &str) -> Option<Dock> {
        Dock::ALL.into_iter().find(|d| d.name() == name)
    }
    pub(crate) fn title(self) -> &'static str {
        match self {
            Dock::Hierarchy => "Hierarchy",
            Dock::Scene => "Scene",
            Dock::Game => "Game",
            Dock::Inspector => "Inspector",
            Dock::Changes => "Changes",
            Dock::Proposals => "Proposals",
            Dock::History => "History",
            Dock::Problems => "Problems",
            Dock::Scenarios => "Scenarios",
            Dock::Graphs => "Graphs",
            Dock::Assets => "Assets",
            Dock::Agent => "AI / Protocol",
            Dock::World => "World",
            Dock::UiEditor => "UI Editor",
            Dock::Console => "Console",
            Dock::Profiler => "Profiler",
            Dock::Trace => "Event Trace",
            Dock::InputMap => "Input Map",
            Dock::Localization => "Localization",
            Dock::Animation => "Animation",
            Dock::Vfx => "VFX",
        }
    }
    fn bottom(self) -> bool {
        BOTTOM.contains(&self)
    }
    /// Tuning editors: closed in every built-in layout, opened into the bottom strip.
    fn tuning(self) -> bool {
        matches!(
            self,
            Dock::InputMap | Dock::Localization | Dock::Animation | Dock::Vfx
        )
    }
    /// It can be in a floating window. The renderer draws the Scene and the Game under the main
    /// surface; the canvas of the UI Editor stays in it too.
    pub(crate) fn floats(self) -> bool {
        !matches!(self, Dock::Scene | Dock::Game | Dock::UiEditor)
    }
}

/// The editor's dock and what was last written to the preferences.
pub(crate) struct Layout {
    pub dock: DockState,
    /// What of it is on screen, and what the pointer does with it.
    /// `None` until the first frame, and while it is drawn.
    pub view: Option<super::dock_area::View>,
    /// Fingerprint of the state last copied into `Prefs::layout` (or loaded from it).
    pub synced: u64,
    /// Open tabs for `observe`, rebuilt when the fingerprint changes.
    observed: (u64, Value),
    /// Window ▸ Save Layout As… prompt text while it is open.
    pub save_as: Option<String>,
    /// Times the persisted spec was rebuilt (tests: not per frame in steady state).
    #[cfg(test)]
    pub syncs: usize,
}

impl Default for Layout {
    fn default() -> Self {
        let dock = default_state();
        Self {
            synced: fingerprint(&dock),
            dock,
            view: None,
            observed: (0, Value::Null),
            save_as: None,
            #[cfg(test)]
            syncs: 0,
        }
    }
}

impl Layout {
    #[cfg(test)]
    pub(crate) fn view(&self) -> &super::dock_area::View {
        self.view.as_ref().expect("drawn")
    }

    /// Open tabs (cached per layout and focus; current even before the next frame syncs).
    pub(crate) fn observed(&self) -> Value {
        if observed_key(&self.dock) == self.observed.0 {
            return self.observed.1.clone();
        }
        Value::Array(open_tabs(&self.dock))
    }

    /// Refreshes the `observe` cache; returns the persisted spec when the layout changed since
    /// it was last synced (`None` = unchanged, nothing to write).
    pub(crate) fn sync(&mut self) -> Option<Value> {
        let state = &self.dock;
        let key = observed_key(state);
        if self.observed.0 != key || self.observed.1.is_null() {
            self.observed = (key, Value::Array(open_tabs(state)));
        }
        let print = fingerprint(state);
        if print == self.synced {
            return None;
        }
        self.synced = print;
        #[cfg(test)]
        {
            self.syncs += 1;
        }
        Some(to_spec(state))
    }

    /// Replaces the dock; it counts as already persisted when `persisted` (just loaded).
    pub(crate) fn replace(&mut self, state: DockState, persisted: bool) {
        let print = fingerprint(&state);
        self.synced = if persisted { print } else { print ^ 1 };
        self.dock = state;
    }
}

/// A part of the dock: tabs that share a place, or two parts beside each other.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Node {
    /// The tabs, and which of them is shown.
    Leaf(Vec<Dock>, usize),
    Split {
        /// `a` is above `b`, not left of it.
        vertical: bool,
        /// The share of `a`.
        fraction: f32,
        a: Box<Node>,
        b: Box<Node>,
    },
}

/// A floating window of the dock.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Window {
    /// Its name while it is open, 1..=[`MAX_WINDOWS`].
    pub slot: usize,
    pub rect: Rect,
    pub node: Node,
}

/// Where every open tab is.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct DockState {
    pub main: Option<Node>,
    /// The one on top is last.
    pub windows: Vec<Window>,
    /// A tab of the leaf that has the focus.
    focus: Option<Dock>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Side {
    Left,
    Right,
    Top,
    Bottom,
}

/// Where a tab is dragged to.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Place {
    /// Among the tabs of the leaf with `of`, as number `at` of them without itself.
    Tab {
        of: Dock,
        at: usize,
    },
    /// Half of the leaf with `of`.
    Beside {
        of: Dock,
        side: Side,
    },
    /// The main surface, which is empty.
    Main,
    Window(Rect),
}

impl Node {
    /// The leaf with `tab`.
    pub(crate) fn leaf(&self, tab: Dock) -> Option<(&[Dock], usize)> {
        match self {
            Node::Leaf(tabs, active) => tabs.contains(&tab).then_some((tabs, *active)),
            Node::Split { a, b, .. } => a.leaf(tab).or_else(|| b.leaf(tab)),
        }
    }

    fn leaf_mut(&mut self, tab: Dock) -> Option<&mut Node> {
        match self {
            Node::Leaf(tabs, _) => tabs.contains(&tab).then_some(self),
            Node::Split { a, b, .. } => match a.leaf_mut(tab) {
                Some(leaf) => Some(leaf),
                None => b.leaf_mut(tab),
            },
        }
    }

    fn first_leaf(&mut self) -> &mut Node {
        match self {
            Node::Leaf(..) => self,
            Node::Split { a, .. } => a.first_leaf(),
        }
    }

    fn each(&self, on: &mut impl FnMut(&[Dock], usize)) {
        match self {
            Node::Leaf(tabs, active) => on(tabs, *active),
            Node::Split { a, b, .. } => {
                a.each(on);
                b.each(on);
            }
        }
    }

    fn depth(&self) -> usize {
        match self {
            Node::Leaf(..) => 0,
            Node::Split { a, b, .. } => 1 + a.depth().max(b.depth()),
        }
    }

    /// How deep the leaf with `tab` is.
    fn depth_of(&self, tab: Dock) -> Option<usize> {
        match self {
            Node::Leaf(tabs, _) => tabs.contains(&tab).then_some(0),
            Node::Split { a, b, .. } => a.depth_of(tab).or_else(|| b.depth_of(tab)).map(|d| d + 1),
        }
    }

    /// Without `tab`; a leaf left empty gives its place to the other side.
    fn without(self, tab: Dock) -> Option<Node> {
        match self {
            Node::Leaf(mut tabs, mut active) => {
                if let Some(at) = tabs.iter().position(|t| *t == tab) {
                    tabs.remove(at);
                    if at <= active {
                        active = active.saturating_sub(1);
                    }
                }
                (!tabs.is_empty()).then_some(Node::Leaf(tabs, active))
            }
            Node::Split {
                vertical,
                fraction,
                a,
                b,
            } => match (a.without(tab), b.without(tab)) {
                (Some(a), Some(b)) => Some(Node::Split {
                    vertical,
                    fraction,
                    a: Box::new(a),
                    b: Box::new(b),
                }),
                (one, None) | (None, one) => one,
            },
        }
    }

    /// The share of `a` in the split `path`: 1 is this node, `2 * p` and `2 * p + 1` are the
    /// parts of `p`.
    pub(crate) fn fraction_mut(&mut self, path: u32) -> Option<&mut f32> {
        let Node::Split { fraction, a, b, .. } = self else {
            return None;
        };
        match path {
            0 => None,
            1 => Some(fraction),
            _ => {
                let top = 1 << (path.ilog2() - 1);
                let part = if path & top == 0 { a } else { b };
                // The rest of the path, from the part on.
                part.fraction_mut(path & (top - 1) | top)
            }
        }
    }

    /// Puts `tab` beside this node, which keeps `1 - share` of the place.
    fn beside(&mut self, tab: Dock, side: Side, share: f32) {
        let old = Box::new(std::mem::replace(self, Node::Leaf(vec![], 0)));
        let new = Box::new(Node::Leaf(vec![tab], 0));
        let first = matches!(side, Side::Left | Side::Top);
        let (a, b) = if first { (new, old) } else { (old, new) };
        *self = Node::Split {
            vertical: matches!(side, Side::Top | Side::Bottom),
            fraction: if first { share } else { 1.0 - share },
            a,
            b,
        };
    }

    /// Adds `tab` as number `at` and shows it.
    fn insert(&mut self, tab: Dock, at: usize) {
        if let Node::Leaf(tabs, active) = self {
            let at = at.min(tabs.len());
            tabs.insert(at, tab);
            *active = at;
        }
    }

    /// Parses one node. Unknown and already used names go to `dropped`; a leaf left without
    /// tabs disappears (its split collapses into the other side). `Err` = not a layout node.
    fn parse(
        value: &Value,
        depth: usize,
        used: &mut Vec<Dock>,
        dropped: &mut Vec<String>,
    ) -> Result<Option<Node>, String> {
        if depth > MAX_DEPTH {
            return Err(format!("nested deeper than {MAX_DEPTH}"));
        }
        if let Some(tabs) = value.get("tabs") {
            let tabs = tabs.as_array().ok_or("\"tabs\" is not a list")?;
            let active_name = tabs
                .get(value.get("active").and_then(Value::as_u64).unwrap_or(0) as usize)
                .and_then(Value::as_str);
            let mut leaf = vec![];
            let mut active = 0;
            for name in tabs {
                let name = name.as_str().ok_or("a tab name is not a string")?;
                match Dock::from_name(name).filter(|d| !used.contains(d)) {
                    Some(dock) => {
                        if Some(name) == active_name {
                            active = leaf.len();
                        }
                        used.push(dock);
                        leaf.push(dock);
                    }
                    // Reported in the status line: a few names are enough.
                    None if dropped.len() < 8 => dropped.push(name.chars().take(32).collect()),
                    None => {}
                }
            }
            return Ok((!leaf.is_empty()).then_some(Node::Leaf(leaf, active)));
        }
        let vertical = match value.get("split").and_then(Value::as_str) {
            Some("v") => true,
            Some("h") => false,
            _ => return Err("a node needs \"tabs\" or \"split\":\"h\"|\"v\"".into()),
        };
        let fraction = value
            .get("fraction")
            .and_then(Value::as_f64)
            .map(|f| f as f32)
            .filter(|f| f.is_finite())
            .unwrap_or(0.5)
            .clamp(0.05, 0.95);
        let a = Self::parse(
            value.get("a").ok_or("a split needs \"a\"")?,
            depth + 1,
            used,
            dropped,
        )?;
        let b = Self::parse(
            value.get("b").ok_or("a split needs \"b\"")?,
            depth + 1,
            used,
            dropped,
        )?;
        Ok(match (a, b) {
            (Some(a), Some(b)) => Some(Node::Split {
                vertical,
                fraction,
                a: Box::new(a),
                b: Box::new(b),
            }),
            (one, None) | (None, one) => one,
        })
    }

    fn spec(&self) -> Value {
        match self {
            Node::Leaf(tabs, active) => {
                json!({"tabs": tabs.iter().map(|t| t.name()).collect::<Vec<_>>(), "active": active})
            }
            Node::Split {
                vertical,
                fraction,
                a,
                b,
            } => {
                let fraction = (f64::from(*fraction) * 1000.0).round() / 1000.0;
                let split = if *vertical { "v" } else { "h" };
                json!({"split":split,"fraction":fraction,"a":a.spec(),"b":b.spec()})
            }
        }
    }

    /// The tabs and how they are split; with `all`, the fractions and the shown tabs too.
    pub(crate) fn hash(&self, all: bool, h: &mut impl Hasher) {
        match self {
            Node::Leaf(tabs, active) => {
                1u8.hash(h);
                tabs.hash(h);
                all.then_some(active).hash(h);
            }
            Node::Split {
                vertical,
                fraction,
                a,
                b,
            } => {
                (2 + u8::from(*vertical)).hash(h);
                let fraction = (fraction * 1000.0).round() as i32;
                all.then_some(fraction).hash(h);
                a.hash(all, h);
                b.hash(all, h);
            }
        }
    }
}

impl DockState {
    /// The surface with `tab` (0 is the main one, the others are windows), and what is on it.
    pub(crate) fn find(&self, tab: Dock) -> Option<(usize, &Node)> {
        self.surfaces().find(|(_, n)| n.leaf(tab).is_some())
    }

    pub(crate) fn surfaces(&self) -> impl Iterator<Item = (usize, &Node)> {
        let main = self.main.iter().map(|node| (0, node));
        main.chain(self.windows.iter().map(|w| (w.slot, &w.node)))
    }

    pub(crate) fn surface_mut(&mut self, slot: usize) -> Option<&mut Node> {
        if slot == 0 {
            return self.main.as_mut();
        }
        self.window_mut(slot).map(|w| &mut w.node)
    }

    pub(crate) fn window_mut(&mut self, slot: usize) -> Option<&mut Window> {
        self.windows.iter_mut().find(|w| w.slot == slot)
    }

    /// The tabs beside `tab` (with itself), and which of them is shown.
    pub(crate) fn leaf(&self, tab: Dock) -> Option<(&[Dock], usize)> {
        self.find(tab)?.1.leaf(tab)
    }

    fn leaf_mut(&mut self, tab: Dock) -> Option<&mut Node> {
        let (slot, _) = self.find(tab)?;
        self.surface_mut(slot)?.leaf_mut(tab)
    }

    /// Shows the open tab `tab`, its window on top, and gives it the focus.
    pub(crate) fn select(&mut self, tab: Dock) -> bool {
        let Some(Node::Leaf(tabs, active)) = self.leaf_mut(tab) else {
            return false;
        };
        *active = tabs.iter().position(|t| *t == tab).unwrap_or(0);
        self.focus_leaf(tab);
        true
    }

    /// The leaf with `tab` gets the focus, its window comes on top.
    pub(crate) fn focus_leaf(&mut self, tab: Dock) {
        self.focus = Some(tab);
        let slot = self.find(tab).map_or(0, |(slot, _)| slot);
        self.raise(slot);
    }

    /// Puts the window `slot` on top.
    pub(crate) fn raise(&mut self, slot: usize) {
        if let Some(at) = self.windows.iter().position(|w| w.slot == slot) {
            self.windows[at..].rotate_left(1);
        }
    }

    /// Takes `tab` out; false when it was not open.
    fn remove(&mut self, tab: Dock) -> bool {
        let Some((slot, _)) = self.find(tab) else {
            return false;
        };
        if self.focus.is_some_and(|f| self.leaf(f) == self.leaf(tab)) {
            // The others of its leaf keep the focus.
            let others = self.leaf(tab).map_or(&[][..], |(tabs, _)| tabs);
            self.focus = others.iter().copied().find(|t| *t != tab);
        }
        if slot == 0 {
            self.main = self.main.take().and_then(|node| node.without(tab));
        } else if let Some(at) = self.windows.iter().position(|w| w.slot == slot) {
            let window = self.windows.remove(at);
            if let Some(node) = window.node.without(tab) {
                self.windows.insert(at, Window { node, ..window });
            }
        }
        true
    }

    /// Adds a window on top, if there can be one more.
    fn add_window(&mut self, rect: Rect, node: Node) -> bool {
        let taken = |slot: &usize| self.windows.iter().any(|w| w.slot == *slot);
        let Some(slot) = (1..=MAX_WINDOWS).find(|slot| !taken(slot)) else {
            return false;
        };
        self.windows.push(Window { slot, rect, node });
        true
    }

    /// Whether the open tab `tab` can be moved to `place`.
    pub(crate) fn can_move(&self, tab: Dock, place: Place) -> bool {
        let Some((from, _)) = self.find(tab) else {
            return false;
        };
        match place {
            Place::Tab { of, .. } | Place::Beside { of, .. } => {
                let Some((slot, node)) = self.find(of).filter(|_| of != tab) else {
                    return false;
                };
                let deep = node.depth_of(of).is_some_and(|d| d >= MAX_DEPTH);
                let splits = matches!(place, Place::Beside { .. });
                (slot == 0 || tab.floats()) && !(splits && deep)
            }
            Place::Main => self.main.is_none(),
            Place::Window(_) => {
                let alone = self.leaf(tab).is_some_and(|(tabs, _)| tabs.len() == 1);
                let its_own =
                    from != 0 && alone && self.find(tab).is_some_and(|(_, node)| node.depth() == 0);
                tab.floats() && !its_own && self.windows.len() < MAX_WINDOWS
            }
        }
    }

    /// Moves the open tab `tab` to `place` and shows it there. False: it cannot be there.
    pub(crate) fn move_tab(&mut self, tab: Dock, place: Place) -> bool {
        if !self.can_move(tab, place) {
            return false;
        }
        self.remove(tab);
        match place {
            Place::Tab { of, at } => {
                if let Some(leaf) = self.leaf_mut(of) {
                    leaf.insert(tab, at);
                }
            }
            Place::Beside { of, side } => {
                if let Some(leaf) = self.leaf_mut(of) {
                    leaf.beside(tab, side, 0.5);
                }
            }
            Place::Main => self.main = Some(Node::Leaf(vec![tab], 0)),
            Place::Window(rect) => {
                self.add_window(rect, Node::Leaf(vec![tab], 0));
            }
        }
        self.focus_leaf(tab);
        true
    }
}

/// The persisted form of a dock state.
pub(crate) fn to_spec(state: &DockState) -> Value {
    let window = |w: &Window| {
        let r = w.rect;
        let rect = [r.min.x, r.min.y, r.width(), r.height()].map(f32::round);
        json!({"rect":rect,"node":w.node.spec()})
    };
    let windows: Vec<Value> = state.windows.iter().map(window).collect();
    let main = state.main.as_ref().map(Node::spec);
    json!({"v":1,"main":main,"windows":windows})
}

/// Builds a dock state from a persisted spec. `Ok` carries the names that were dropped
/// (unknown or repeated); `Err` means the spec is unusable and the caller falls back.
pub(crate) fn from_spec(spec: &Value) -> Result<(DockState, Vec<String>), String> {
    if spec.get("v").and_then(Value::as_u64) != Some(1) {
        return Err("unsupported layout version (expected \"v\":1)".into());
    }
    let (mut used, mut dropped) = (vec![], vec![]);
    let main = match spec.get("main") {
        None | Some(Value::Null) => None,
        Some(node) => Node::parse(node, 0, &mut used, &mut dropped)?,
    };
    let mut state = DockState {
        main,
        ..Default::default()
    };
    let listed = match spec.get("windows") {
        None | Some(Value::Null) => &[][..],
        Some(Value::Array(list)) => list.as_slice(),
        Some(_) => return Err("\"windows\" is not a list".into()),
    };
    for window in listed.iter().take(MAX_WINDOWS) {
        let rect: Option<[f32; 4]> = window
            .get("rect")
            .and_then(|r| serde_json::from_value::<[f32; 4]>(r.clone()).ok())
            .filter(|r| r.iter().all(|v| v.is_finite()));
        let node = window.get("node").ok_or("a window needs \"node\"")?;
        if let Some(node) = Node::parse(node, 0, &mut used, &mut dropped)? {
            state.add_window(window_rect(rect.unwrap_or(WORLD_WINDOW)), node);
        }
    }
    // The 3D view is only under the main surface.
    for tab in Dock::ALL.into_iter().filter(|tab| !tab.floats()) {
        if state.find(tab).is_some_and(|(slot, _)| slot != 0) {
            close(&mut state, tab);
            show(&mut state, tab);
        }
    }
    // Those that moved had it.
    state.focus = None;
    Ok((state, dropped))
}

fn window_rect([x, y, w, h]: [f32; 4]) -> Rect {
    Rect::from_min_size(
        ui_shell::pos2(x.clamp(-4096.0, 16384.0), y.clamp(-4096.0, 16384.0)),
        ui_shell::vec2(w.clamp(MIN_WINDOW.x, 8192.0), h.clamp(MIN_WINDOW.y, 8192.0)),
    )
}

/// A built-in layout by name.
pub(crate) fn builtin(name: &str) -> Option<Value> {
    let bottom: Vec<&str> = BOTTOM.iter().map(|d| d.name()).collect();
    match name {
        // Hierarchy | Scene, Game, Graphs over Assets, Console, Problems, History |
        // full-height Inspector. Changes, Proposals, Scenarios, AI / Protocol, Profiler and
        // Event Trace open from the Window menu (into the bottom leaf).
        "Default" => Some(json!({"v":1,"main":{
            "split":"h","fraction":0.17,
            "a":{"tabs":["hierarchy"]},
            "b":{"split":"h","fraction":0.77,
                "a":{"split":"v","fraction":0.7,
                    "a":{"tabs":["scene","game","graphs"],"active":0},
                    "b":{"tabs":["assets","console","problems","history"],"active":0}},
                "b":{"tabs":["inspector"]}}},"windows":[]})),
        // The inspector gets the full window height (long component forms on 1080p screens).
        "Tall Inspector" => Some(json!({"v":1,"main":{
            "split":"h","fraction":0.72,
            "a":{"split":"v","fraction":0.7,
                "a":{"split":"h","fraction":0.24,"a":{"tabs":["hierarchy"]},"b":{"tabs":["scene","game","graphs"],"active":0}},
                "b":{"tabs":["assets","console","problems","history"],"active":0}},
            "b":{"tabs":["inspector"]}},"windows":[]})),
        // The arrangement before M-UI: every tool tab in one full-width bottom strip.
        "Classic" => Some(json!({"v":1,"main":{
            "split":"v","fraction":0.72,
            "a":{"split":"h","fraction":0.18,
                "a":{"tabs":["hierarchy"]},
                "b":{"split":"h","fraction":0.71,"a":{"tabs":["scene","game"]},"b":{"tabs":["inspector"]}}},
            "b":{"tabs":bottom,"active":0}},"windows":[]})),
        _ => None,
    }
}

pub(crate) fn default_state() -> DockState {
    from_spec(&builtin("Default").unwrap())
        .expect("the built-in layout is valid")
        .0
}

/// Opens `tab` if it is closed, then makes it the active, focused tab of its leaf.
/// A reopened tab returns near where the default layout puts it.
pub(crate) fn show(state: &mut DockState, tab: Dock) {
    if state.select(tab) {
        return;
    }
    // Canvas tabs (UI Editor, Graphs) open beside Scene, the tools beside each other, and Game
    // and Scene share a leaf (as in the built-in layouts).
    let open = |tab: &Dock| is_open(state, *tab);
    let beside = match tab {
        Dock::UiEditor | Dock::Graphs => Some(Dock::Scene).filter(open),
        _ => None,
    };
    let tool = tab.bottom() || tab.tuning();
    let beside = beside
        .or_else(|| BOTTOM.into_iter().find(|b| tool && open(b)))
        .or_else(|| match tab {
            Dock::Game => Some(Dock::Scene).filter(open),
            Dock::Scene => Some(Dock::Game).filter(open),
            _ => None,
        });
    if let Some(leaf) = beside.and_then(|b| state.leaf_mut(b)) {
        leaf.insert(tab, usize::MAX);
    } else if tab == Dock::World
        && state.add_window(window_rect(WORLD_WINDOW), Node::Leaf(vec![tab], 0))
    {
        // In a window of its own.
    } else if let Some(main) = &mut state.main {
        if main.depth() >= MAX_DEPTH {
            main.first_leaf().insert(tab, usize::MAX);
        } else {
            let (side, share) = match tab {
                Dock::Hierarchy => (Side::Left, 0.18),
                Dock::Inspector => (Side::Right, 0.24),
                Dock::Scene | Dock::Game => (Side::Top, 0.7),
                _ => (Side::Bottom, 0.28),
            };
            main.beside(tab, side, share);
        }
    } else {
        state.main = Some(Node::Leaf(vec![tab], 0));
    }
    state.focus_leaf(tab);
}

/// Closes `tab`; false when it was not open.
pub(crate) fn close(state: &mut DockState, tab: Dock) -> bool {
    state.remove(tab)
}

/// Whether `tab` is open (anywhere) / the active tab of its leaf.
pub(crate) fn is_open(state: &DockState, tab: Dock) -> bool {
    state.find(tab).is_some()
}
pub(crate) fn is_active(state: &DockState, tab: Dock) -> bool {
    let leaf = state.leaf(tab);
    leaf.is_some_and(|(tabs, active)| tabs.get(active) == Some(&tab))
}

/// The focused tab (active tab of the focused leaf), if any.
pub(crate) fn focused(state: &DockState) -> Option<Dock> {
    let (tabs, active) = state.leaf(state.focus?)?;
    tabs.get(active).copied()
}

/// The active tab of the leaf holding the old bottom-dock tabs (kept in prefs as `dock`).
pub(crate) fn active_bottom(state: &DockState) -> Option<Dock> {
    BOTTOM
        .into_iter()
        .find(|d| is_active(state, *d))
        .or_else(|| BOTTOM.into_iter().find(|d| is_open(state, *d)))
}

/// Open tabs, surface by surface, with their state, for `observe` and `discover`.
pub(crate) fn open_tabs(state: &DockState) -> Vec<Value> {
    let focused = focused(state);
    let mut rows = vec![];
    for (slot, node) in state.surfaces() {
        node.each(&mut |tabs, active| {
            for (at, tab) in tabs.iter().enumerate() {
                let mut row = json!({"tab": tab.name(), "active": at == active});
                if slot != 0 {
                    row["floating"] = json!(true);
                }
                if Some(*tab) == focused {
                    row["focused"] = json!(true);
                }
                rows.push(row);
            }
        });
    }
    rows
}

/// A cheap, allocation-free fingerprint of everything the persisted spec contains.
pub(crate) fn fingerprint(state: &DockState) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    state.main.is_some().hash(&mut h);
    if let Some(main) = &state.main {
        main.hash(true, &mut h);
    }
    for window in &state.windows {
        let r = window.rect;
        [r.min.x, r.min.y, r.width(), r.height()]
            .map(|v| v.round() as i32)
            .hash(&mut h);
        window.node.hash(true, &mut h);
    }
    h.finish()
}

/// The persisted content plus the focused leaf (reported by `observe`, not saved).
pub(crate) fn observed_key(state: &DockState) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    fingerprint(state).hash(&mut h);
    focused(state).hash(&mut h);
    h.finish()
}

/// Bounds the user's named layouts (names and count); invalid entries are dropped.
pub(crate) fn sanitize_named(named: &mut std::collections::BTreeMap<String, Value>) {
    named.retain(|name, spec| {
        valid_name(name).is_ok() && !BUILTIN.contains(&name.as_str()) && spec.is_object()
    });
    while named.len() > MAX_NAMED {
        named.pop_last();
    }
}

/// Layout names: 1..=48 characters, printable, not only spaces.
pub(crate) fn valid_name(name: &str) -> Result<(), &'static str> {
    if name.trim().is_empty() || name.chars().count() > 48 || name.chars().any(char::is_control) {
        return Err("layout names are 1..48 printable characters");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtins_round_trip_through_the_dock_state() {
        for name in BUILTIN {
            let spec = builtin(name).unwrap();
            let (state, dropped) = from_spec(&spec).unwrap();
            assert!(dropped.is_empty());
            // Saved form = the built-in plus explicit `active` indices; loading it is lossless.
            let saved = to_spec(&state);
            assert_eq!(
                saved["main"]["fraction"], spec["main"]["fraction"],
                "{name}"
            );
            assert_eq!(to_spec(&from_spec(&saved).unwrap().0), saved, "{name}");
            for tab in Dock::ALL {
                // World floats and the UI Editor opens beside Scene on demand; Default and Tall
                // Inspector keep only Assets, Console, Problems and History in the bottom
                // strip (the other tool tabs open from the Window menu); Classic has them all.
                let on_demand = matches!(tab, Dock::World | Dock::UiEditor)
                    || tab.tuning()
                    || (name != "Classic"
                        && matches!(
                            tab,
                            Dock::Changes
                                | Dock::Proposals
                                | Dock::Scenarios
                                | Dock::Agent
                                | Dock::Profiler
                                | Dock::Trace
                        ));
                assert_eq!(is_open(&state, tab), !on_demand, "{name} {tab:?}");
            }
        }
    }

    #[test]
    fn unknown_repeated_and_empty_entries_are_dropped_and_bad_specs_rejected() {
        let spec = json!({"v":1,"main":{"split":"h","fraction":7.0,
            "a":{"tabs":["terminal","scene","scene"],"active":1},
            "b":{"split":"v","fraction":null,"a":{"tabs":["nope"]},"b":{"tabs":["inspector"]}}},
            "windows":[{"rect":[1,2,"x",4],"node":{"tabs":["world"]}}]});
        let (state, dropped) = from_spec(&spec).unwrap();
        assert_eq!(dropped, ["terminal", "scene", "nope"]);
        // The empty leaf collapsed its split; the fraction was clamped.
        assert_eq!(
            to_spec(&state)["main"],
            json!({"split":"h","fraction":0.95,"a":{"tabs":["scene"],"active":0},"b":{"tabs":["inspector"],"active":0}})
        );
        assert!(
            is_open(&state, Dock::World),
            "a window with a bad rect uses the default one"
        );
        for bad in [
            json!(null),
            json!({"v":2,"main":null}),
            json!({"v":1,"main":{"split":"x","a":{"tabs":[]},"b":{"tabs":[]}}}),
            json!({"v":1,"main":{"tabs":"scene"}}),
            json!({"v":1,"main":{"tabs":[1]}}),
            json!({"v":1,"windows":{}}),
        ] {
            assert!(from_spec(&bad).is_err(), "{bad}");
        }
        let mut deep = json!({"tabs":["scene"]});
        for _ in 0..20 {
            deep = json!({"split":"h","a":deep,"b":{"tabs":[]}});
        }
        assert!(from_spec(&json!({"v":1,"main":deep})).is_err());
        // Everything closed is a valid layout.
        let (empty, _) = from_spec(&json!({"v":1,"main":null})).unwrap();
        assert!(empty.main.is_none());
        assert_eq!(to_spec(&empty), json!({"v":1,"main":null,"windows":[]}));
    }

    #[test]
    fn closed_tabs_reopen_near_their_default_place() {
        let mut state = default_state();
        for tab in [Dock::History, Dock::Hierarchy, Dock::Inspector, Dock::Scene] {
            assert!(close(&mut state, tab));
            assert!(!close(&mut state, tab));
            assert!(!is_open(&state, tab));
            show(&mut state, tab);
            assert!(
                is_active(&state, tab) && focused(&state) == Some(tab),
                "{tab:?}"
            );
        }
        // History rejoined the other bottom tabs; Changes (closed by default) opens there too,
        // and Graphs opens beside Scene.
        let together = |state: &DockState, a, b| state.leaf(a).unwrap().0.contains(&b);
        assert!(together(&state, Dock::History, Dock::Assets));
        show(&mut state, Dock::Changes);
        assert!(together(&state, Dock::History, Dock::Changes));
        assert!(close(&mut state, Dock::Graphs));
        show(&mut state, Dock::Graphs);
        assert!(together(&state, Dock::Scene, Dock::Graphs));
        // World opens as a floating window; closing it removes the window.
        show(&mut state, Dock::World);
        assert_ne!(state.find(Dock::World).unwrap().0, 0);
        assert!(close(&mut state, Dock::World));
        assert_eq!(to_spec(&state)["windows"], json!([]));
        // The UI Editor joins Scene's leaf as the active tab.
        show(&mut state, Dock::UiEditor);
        assert!(together(&state, Dock::Scene, Dock::UiEditor));
        assert!(is_active(&state, Dock::UiEditor) && !is_active(&state, Dock::Scene));
        assert!(close(&mut state, Dock::UiEditor));
        // From an empty main surface every tab comes back.
        let (mut empty, _) = from_spec(&json!({"v":1,"main":null})).unwrap();
        for tab in Dock::ALL {
            show(&mut empty, tab);
        }
        assert!(Dock::ALL.iter().all(|t| is_open(&empty, *t)));
        // Fingerprint follows the persisted content.
        let a = fingerprint(&state);
        assert_eq!(a, fingerprint(&state));
        show(&mut state, Dock::Problems);
        assert_ne!(a, fingerprint(&state));
    }

    #[test]
    fn tabs_move_between_leaves_sides_and_windows() {
        use Dock::*;
        let at = Rect::from_min_size(ui_shell::pos2(9.0, 9.0), ui_shell::vec2(300.0, 200.0));
        let mut state = default_state();
        // Before the second tab of another leaf; its old leaf shows the one before it.
        let beside = Place::Tab { of: Scene, at: 1 };
        assert!(state.move_tab(Console, beside));
        assert_eq!(
            state.leaf(Scene),
            Some((&[Scene, Console, Game, Graphs][..], 1))
        );
        assert_eq!(
            state.leaf(Assets),
            Some((&[Assets, Problems, History][..], 0))
        );
        // Its own leaf splits; the only tab of a leaf leaves nothing behind.
        let side = Side::Left;
        assert!(state.move_tab(Console, Place::Beside { of: Scene, side }));
        assert_eq!(state.leaf(Console), Some((&[Console][..], 0)));
        assert!(!state.can_move(Console, Place::Beside { of: Console, side }));
        assert!(state.move_tab(Console, Place::Tab { of: Assets, at: 99 }));
        let built = to_spec(&default_state());
        assert_eq!(
            to_spec(&state)["main"]["b"]["a"]["a"],
            built["main"]["b"]["a"]["a"]
        );
        // Into a window and into the same window, not the 3D view, and back.
        assert!(state.move_tab(Console, Place::Window(at)));
        assert!(
            !state.can_move(Console, Place::Window(at)),
            "it is one already"
        );
        assert!(state.move_tab(History, Place::Beside { of: Console, side }));
        assert!(state.can_move(History, Place::Window(at)));
        for tab in [Scene, Game, UiEditor] {
            show(&mut state, tab);
            assert!(!state.can_move(tab, Place::Tab { of: Console, at: 0 }));
            assert!(!state.can_move(tab, Place::Window(at)));
        }
        let (loaded, _) = from_spec(&to_spec(&state)).unwrap();
        assert_eq!(to_spec(&loaded), to_spec(&state));
        assert_eq!(loaded.windows.len(), 1);
        assert!(close(&mut state, History) && close(&mut state, Console));
        assert!(state.windows.is_empty());
        // The window last used is on top; there are only so many.
        for tab in [World, Assets, Problems] {
            show(&mut state, tab);
            state.move_tab(tab, Place::Window(at));
        }
        let slots = |s: &DockState| s.windows.iter().map(|w| w.slot).collect::<Vec<_>>();
        assert_eq!(slots(&state), [1, 2, 3]);
        assert!(state.select(World));
        assert_eq!(
            (slots(&state), focused(&state)),
            (vec![2, 3, 1], Some(World))
        );
        assert!(!state.can_move(World, Place::Main), "it is not empty");
        for tab in [Console, History, Changes, Trace, Profiler, Agent] {
            show(&mut state, tab);
            state.move_tab(tab, Place::Window(at));
        }
        assert_eq!(state.windows.len(), MAX_WINDOWS);
        assert!(
            state.leaf(Agent).unwrap().0.contains(&Changes),
            "one too many"
        );
        // The 3D view of a saved window comes back under the main surface.
        let spec = json!({"v":1,"main":null,"windows":[
            {"rect":[0,0,300,300],"node":{"tabs":["scene","world"]}}]});
        let (state, dropped) = from_spec(&spec).unwrap();
        assert!(dropped.is_empty());
        assert_eq!(state.find(Scene).unwrap().0, 0);
        assert_eq!(state.find(World).unwrap().0, 1);
    }

    #[test]
    fn a_layout_is_never_nested_deeper_than_it_can_be_loaded() {
        let mut state = DockState::default();
        show(&mut state, Dock::Scene);
        let mut refused = 0;
        for tab in Dock::ALL.into_iter().filter(|t| *t != Dock::Scene) {
            show(&mut state, tab);
            let (of, side) = (Dock::Scene, Side::Right);
            refused += usize::from(!state.move_tab(tab, Place::Beside { of, side }));
            assert!(from_spec(&to_spec(&state)).is_ok(), "{tab:?}");
        }
        assert!(refused > 0);
    }

    #[test]
    fn a_split_is_found_by_its_path() {
        let mut state = default_state();
        let main = state.main.as_mut().unwrap();
        assert_eq!(main.fraction_mut(1), Some(&mut 0.17));
        assert_eq!(main.fraction_mut(2), None, "the Hierarchy is no split");
        assert_eq!(main.fraction_mut(3), Some(&mut 0.77));
        assert_eq!(main.fraction_mut(6), Some(&mut 0.7));
        assert_eq!(main.fraction_mut(7), None);
        assert_eq!(main.fraction_mut(0), None);
    }
}
