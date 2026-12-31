//! The dock on screen: the main surface and the floating windows with their tabs, and what the
//! pointer does with them. Where the tabs are is in [`super::layout`].
//!
//! The strips, edges and gaps of a surface are one Axiom UI panel with a widget of its own
//! (`DockFrame`): Axiom UI's `Dock` cannot do all this dock needs (GAPS.md G-140). A picture is
//! laid out at the start of a frame from the tabs as they are then; what the pointer did is
//! applied at its end.
use super::icons::Icon;
use super::layout::{self, DockState, Node, Place, Side, MAX_WINDOWS, MIN_WINDOW};
use super::panel::{Panel, PanelItem, PanelMenu, Spec};
use super::rows::{block, cut, edge, picture, wide};
use super::{bars::BarRun, theme, Action, Dock, Editor};
use crate::world::WorldRuntime;
use axiom_ui::{
    indexmap::IndexMap, DisplayCmd, PointerButton, TextAlign, TextMeasurer, TypedValue,
    WidgetEventCtx, WidgetPaintCtx, WidgetPaintProvider,
};
use egui::{pos2, vec2, Color32, CursorIcon, Id, LayerId, Order, Pos2, Rect, Ui, Vec2};
use std::hash::Hasher;
use std::sync::{Arc, Mutex, MutexGuard};

/// The panels of the surfaces.
const NAMES: [&str; MAX_WINDOWS + 1] = [
    "dock", "dock.1", "dock.2", "dock.3", "dock.4", "dock.5", "dock.6", "dock.7", "dock.8",
];
/// The panel that shows where a tab would go.
const DROP: &str = "dock.drop";
const MENU: &str = "dock_more";
/// Before the name of a tab in what the menu gives: it goes into a window.
const FLOAT: &str = "float:";

const STRIP: f32 = 36.0;
/// Between two parts of a split.
const GAP: f32 = 6.0;
const ROUND: f32 = 8.0;
/// Around what a tab shows, but not around a 3D view.
const MARGIN: f32 = 10.0;
const LABEL: f32 = 12.5;
const ICON: f32 = 15.0;
/// How far a tab is pulled before it comes along.
const PULL: f32 = 6.0;
/// The least width or height the pointer leaves a part of a split, if there is room.
const LEAST: f32 = 80.0;

/// What the pointer can be on.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Part {
    Tab(Dock),
    /// The "…" of the leaf that shows the tab.
    More(Dock),
    /// The gap of a split ([`Node::fraction_mut`]).
    Gap(u32),
    /// The right edge, the lower edge, or the corner of a window.
    Size(bool, bool),
    /// The free part of a window's strip.
    Strip,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Group {
    at: Rect,
    strip: Rect,
    body: Rect,
    /// The one shown.
    tab: Dock,
    /// It is the only one: a title.
    alone: bool,
    /// What the tab shows is behind the panel, or it has a ground of its own.
    open: bool,
    /// How many tabs before the first in the strip have no room.
    before: usize,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Tab {
    tab: Dock,
    /// The group it is in.
    group: usize,
    at: Rect,
    count: usize,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Gap {
    path: u32,
    vertical: bool,
    at: Rect,
    parent: Rect,
}

/// A surface as it is drawn, in window points.
#[derive(Debug, Default, PartialEq)]
struct Picture {
    area: Option<Rect>,
    window: bool,
    groups: Vec<Group>,
    tabs: Vec<Tab>,
    gaps: Vec<Gap>,
    over: Option<Part>,
    /// The button is held on `over`.
    held: bool,
    /// Only a mark: where this tab would go.
    mark: Option<Dock>,
}

/// What the widget and the dock share.
#[derive(Default)]
pub(crate) struct Chrome {
    now: Picture,
    stale: bool,
    /// Where a button went down, from the corner of the panel; true: the right one.
    press: Option<(Vec2, bool)>,
}

#[derive(Clone, Copy, Debug)]
enum Hold {
    Tab {
        tab: Dock,
        from: Pos2,
        pulled: bool,
    },
    More(Dock),
    Gap {
        slot: usize,
        path: u32,
        /// The tabs then: another tree has other splits.
        shape: u64,
        /// From the start of the gap to the pointer.
        by: f32,
    },
    /// From the corner of the window to the pointer.
    Window {
        slot: usize,
        by: Vec2,
    },
    /// From the lower right corner; the edges that follow.
    Size {
        slot: usize,
        by: Vec2,
        edges: (bool, bool),
    },
}

/// The dock on screen.
#[derive(Default)]
pub(crate) struct View {
    surfaces: [Arc<Mutex<Chrome>>; MAX_WINDOWS + 1],
    mark: Arc<Mutex<Chrome>>,
    /// The next picture; it takes the place of the last one if they differ.
    next: Picture,
    area: Option<Rect>,
    hold: Option<Hold>,
    over: Option<(usize, Part)>,
    drop: Option<(Dock, Place, Rect)>,
    /// How wide each title is, with the number it had then.
    wide: [Option<(usize, f32)>; Dock::ALL.len()],
}

fn lock(chrome: &Mutex<Chrome>) -> MutexGuard<'_, Chrome> {
    // Only this thread uses it; a picture is written again in the next frame.
    chrome.lock().unwrap_or_else(|e| e.into_inner())
}

fn canvas(tab: Dock) -> bool {
    matches!(tab, Dock::Scene | Dock::Game)
}

fn layer(slot: usize) -> LayerId {
    if slot == 0 {
        LayerId::background()
    } else {
        LayerId::new(Order::Middle, area_id(slot))
    }
}

fn area_id(slot: usize) -> Id {
    Id::new(("dock_window", slot))
}

fn title(tab: Dock, count: usize) -> String {
    if count == 0 {
        tab.title().to_owned()
    } else {
        format!("{} ({count})", tab.title())
    }
}

/// `rect`, moved and cut so that its strip can be reached in `area`.
fn within(rect: Rect, area: Rect) -> Rect {
    let size = rect.size().min(area.size().max(MIN_WINDOW));
    let left = area.min.x - size.x + 64.0;
    let x = rect.min.x.clamp(left, (area.max.x - 64.0).max(left));
    let lowest = (area.max.y - STRIP).max(area.min.y);
    let y = rect.min.y.clamp(area.min.y, lowest);
    Rect::from_min_size(pos2(x, y), size)
}

/// A new window for a tab that is let go at `at`.
fn window_at(at: Pos2, area: Rect) -> Rect {
    let size = vec2(400.0, 440.0).min(area.size() * 0.6).max(MIN_WINDOW);
    let most = (area.max - size).max(area.min);
    let min = (at - vec2(60.0, STRIP * 0.5)).clamp(area.min, most);
    whole(Rect::from_min_size(min, size), 1.0)
}

/// The window egui has to put on top next, so that they lie on each other as in `dock`. One at a
/// time: egui keeps the order of those that it raises together.
fn to_raise(ctx: &egui::Context, dock: &DockState) -> Option<LayerId> {
    ctx.memory(|m| {
        let mut below = None;
        let mut layers = dock.windows.iter().map(|w| layer(w.slot));
        layers.find(|window| {
            let at = m.layer_ids().position(|l| l == *window);
            let wrong = at.is_none() || at < below;
            below = at;
            wrong
        })
    })
}

/// On whole pixels.
fn whole(rect: Rect, scale: f32) -> Rect {
    let round = |p: Pos2| (p.to_vec2() * scale).round().to_pos2() / scale;
    Rect::from_min_max(round(rect.min), round(rect.max))
}

impl Picture {
    fn start(&mut self, area: Rect, window: bool) {
        self.area = Some(area);
        self.window = window;
        self.groups.clear();
        self.tabs.clear();
        self.gaps.clear();
        (self.over, self.held, self.mark) = (None, false, None);
    }

    fn lay_out(
        &mut self,
        node: &Node,
        at: Rect,
        path: u32,
        scale: f32,
        size: &mut impl FnMut(Dock) -> (usize, f32),
    ) {
        match node {
            Node::Leaf(tabs, active) => self.group(tabs, *active, at, size),
            Node::Split {
                vertical,
                fraction,
                a,
                b,
            } => {
                let axis = usize::from(*vertical);
                let room = (at.size()[axis] - GAP).max(0.0);
                let first = at.min[axis] + (room * fraction * scale).round() / scale;
                let (mut one, mut gap, mut two) = (at, at, at);
                one.max[axis] = first;
                gap.min[axis] = first;
                gap.max[axis] = first + GAP;
                two.min[axis] = (first + GAP).min(at.max[axis]);
                self.gaps.push(Gap {
                    path,
                    vertical: *vertical,
                    at: gap,
                    parent: at,
                });
                self.lay_out(a, one, path * 2, scale, size);
                self.lay_out(b, two, path * 2 + 1, scale, size);
            }
        }
    }

    fn group(
        &mut self,
        tabs: &[Dock],
        active: usize,
        at: Rect,
        size: &mut impl FnMut(Dock) -> (usize, f32),
    ) {
        let Some(&tab) = tabs.get(active).or(tabs.first()) else {
            return;
        };
        let mut strip = at;
        strip.max.y = (at.min.y + STRIP).min(at.max.y);
        let body = Rect::from_min_max(
            pos2(at.min.x + 1.0, strip.max.y),
            pos2(at.max.x - 1.0, at.max.y - 1.0),
        );
        let room = (strip.width() - 6.0 - 36.0).max(0.0);
        // The one shown is always there: tabs before it go when there is no room for all.
        let mut before = 0;
        let mut used: f32 = tabs[..=active.min(tabs.len() - 1)]
            .iter()
            .map(|t| size(*t).1 + 2.0)
            .sum();
        while used > room && before < active {
            used -= size(tabs[before]).1 + 2.0;
            before += 1;
        }
        let group = self.groups.len();
        let mut x = strip.min.x + 6.0;
        let end = x + room;
        for (k, tab) in tabs.iter().enumerate().skip(before) {
            let (count, width) = size(*tab);
            if x + width > end && k > active {
                break;
            }
            let width = width.min(end - x);
            if width < ICON {
                break;
            }
            let min = pos2(x, strip.min.y + 5.0);
            let at = Rect::from_min_size(min, vec2(width, STRIP - 10.0)).intersect(strip);
            self.tabs.push(Tab {
                tab: *tab,
                group,
                at,
                count,
            });
            x += width + 2.0;
        }
        self.groups.push(Group {
            at,
            strip,
            body,
            tab,
            alone: tabs.len() == 1,
            open: canvas(tab) || (tab == Dock::Inspector && !self.window),
            before,
        });
    }

    fn more(group: &Group) -> Rect {
        let min = pos2(group.strip.max.x - 30.0, group.strip.center().y - 11.0);
        Rect::from_min_size(min, vec2(22.0, 22.0))
    }

    /// Where the content of a tab takes the pointer: not at its edges, which are for the gaps
    /// and for the edges of a window.
    fn bodies(&self) -> impl Iterator<Item = Rect> + '_ {
        let edge = if self.window { ROUND } else { 3.0 };
        self.groups.iter().map(move |g| {
            let less = if canvas(g.tab) { 0.0 } else { edge };
            let mut body = g.body.shrink(less);
            body.min.y = g.body.min.y;
            body
        })
    }

    fn part_at(&self, at: Pos2) -> Option<Part> {
        let area = self.area.filter(|area| area.contains(at))?;
        if self.bodies().any(|body| body.contains(at)) {
            return None;
        }
        if self.window && at.y > area.min.y + STRIP {
            let near = area.max - at;
            let corner = near.x < 16.0 && near.y < 16.0;
            let edges = (near.x < ROUND || corner, near.y < ROUND || corner);
            if edges != (false, false) {
                return Some(Part::Size(edges.0, edges.1));
            }
        }
        if let Some(gap) = self.gaps.iter().find(|gap| {
            let mut wide = gap.at.expand(3.0);
            // Below it is the strip of the next leaf, whose tabs start further down.
            wide = wide.intersect(gap.parent);
            wide.contains(at)
        }) {
            return Some(Part::Gap(gap.path));
        }
        if let Some(tab) = self.tabs.iter().find(|tab| tab.at.contains(at)) {
            return Some(Part::Tab(tab.tab));
        }
        let group = self.groups.iter().find(|g| g.strip.contains(at))?;
        if Self::more(group).contains(at) {
            return Some(Part::More(group.tab));
        }
        self.window.then_some(Part::Strip)
    }
}

impl View {
    fn lay_out(
        &mut self,
        dock: &DockState,
        area: Rect,
        scale: f32,
        size: &mut impl FnMut(Dock) -> (usize, f32),
    ) {
        self.area = Some(area);
        for slot in 0..NAMES.len() {
            let window = dock.windows.iter().find(|w| w.slot == slot);
            let node = window.map_or(dock.main.as_ref(), |w| Some(&w.node));
            if slot != 0 && window.is_none() {
                continue;
            }
            let at = window.map_or(area, |w| whole(within(w.rect, area), scale));
            self.next.start(at, slot != 0);
            if let Some(node) = node {
                self.next.lay_out(node, at, 1, scale, size);
            }
            let over = self.over.filter(|(on, _)| *on == slot);
            self.next.over = over.map(|(_, part)| part);
            self.next.held = self.next.over.is_some() && self.hold.is_some();
            Self::put(&mut self.next, &self.surfaces[slot]);
        }
    }

    fn put(next: &mut Picture, chrome: &Mutex<Chrome>) {
        let mut chrome = lock(chrome);
        if chrome.now != *next {
            std::mem::swap(&mut chrome.now, next);
            chrome.stale = true;
        }
    }

    /// The surface that is on top at `at`.
    fn surface_at(&self, ctx: &egui::Context, dock: &DockState, at: Pos2) -> Option<usize> {
        let top = ctx.layer_id_at(at);
        if top.is_none_or(|top| top.order == Order::Background) {
            return self.area.filter(|area| area.contains(at)).map(|_| 0);
        }
        let mut slots = dock.windows.iter().map(|w| w.slot);
        slots.find(|slot| top == Some(layer(*slot)))
    }

    /// Where `tab` goes if it is let go at `at`, and the place it takes.
    fn drop_at(
        &self,
        dock: &DockState,
        slot: Option<usize>,
        tab: Dock,
        at: Pos2,
    ) -> Option<(Dock, Place, Rect)> {
        let slot = slot?;
        let chrome = lock(&self.surfaces[slot]);
        let area = self.area?;
        let Some((k, g)) = (chrome.now.groups.iter().enumerate()).find(|(_, g)| g.at.contains(at))
        else {
            let empty = slot == 0 && dock.main.is_none();
            return empty.then_some((tab, Place::Main, area));
        };
        let (tabs, _) = dock.leaf(g.tab)?;
        let own = tabs.contains(&tab);
        let other = tabs.iter().copied().find(|t| *t != tab);
        let float = || {
            let rect = window_at(at, area);
            (Place::Window(rect), rect)
        };
        let middle = |r: Rect| (at - r.min) / r.size().max(Vec2::splat(1.0));
        let (place, rect) = if g.strip.contains(at) {
            let of = other?;
            let shown = chrome.now.tabs.iter().filter(|t| t.group == k);
            let shown = shown.filter(|t| t.tab != tab);
            let hidden = tabs[..g.before].iter().filter(|t| **t != tab).count();
            let (mut to, mut x) = (hidden, g.strip.min.x + 4.0);
            for t in shown.take_while(|t| t.at.center().x < at.x) {
                (to, x) = (to + 1, t.at.max.x - 1.0);
            }
            let min = pos2(x, g.strip.min.y + 3.0);
            let line = Rect::from_min_size(min, vec2(4.0, STRIP - 6.0));
            (Place::Tab { of, at: to }, line)
        } else {
            let (Vec2 { x, y }, half) = (middle(g.at), g.at.size() * 0.5);
            let side = if x < 0.25 {
                Some((Side::Left, Vec2::ZERO, vec2(half.x, g.at.height())))
            } else if x > 0.75 {
                let from = vec2(half.x, 0.0);
                Some((Side::Right, from, vec2(half.x, g.at.height())))
            } else if y < 0.25 {
                Some((Side::Top, Vec2::ZERO, vec2(g.at.width(), half.y)))
            } else if y > 0.75 {
                let from = vec2(0.0, half.y);
                Some((Side::Bottom, from, vec2(g.at.width(), half.y)))
            } else {
                None
            };
            match (side, other) {
                (Some((side, from, size)), Some(of)) => {
                    let rect = Rect::from_min_size(g.at.min + from, size);
                    (Place::Beside { of, side }, rect)
                }
                (None, Some(of)) if !own => {
                    let end = tabs.len();
                    (Place::Tab { of, at: end }, g.at)
                }
                // Over what it shows itself: out of the leaf.
                _ => float(),
            }
        };
        dock.can_move(tab, place).then_some((tab, place, rect))
    }

    /// Whether it shows where a tab would go.
    #[cfg(test)]
    pub(super) fn dropping(&self) -> bool {
        self.drop.is_some()
    }

    #[cfg(test)]
    pub(super) fn tab(&self, tab: Dock) -> Option<Rect> {
        self.surfaces.iter().find_map(|chrome| {
            let chrome = lock(chrome);
            let found = chrome.now.tabs.iter().find(|t| t.tab == tab);
            found.map(|t| t.at)
        })
    }

    /// The whole leaf that shows `tab`.
    pub(super) fn leaf_of(&self, tab: Dock) -> Option<Rect> {
        self.surfaces.iter().find_map(|chrome| {
            let chrome = lock(chrome);
            let found = chrome.now.groups.iter().find(|g| g.tab == tab);
            found.map(|g| g.at)
        })
    }

    #[cfg(test)]
    pub(super) fn gap(&self, slot: usize, path: u32) -> Option<Rect> {
        let chrome = lock(&self.surfaces[slot]);
        let found = chrome.now.gaps.iter().find(|gap| gap.path == path);
        found.map(|gap| gap.at)
    }
}

impl Editor {
    /// How many entries a tab counts in its title.
    fn tab_count(&self, tab: Dock) -> usize {
        match tab {
            Dock::Problems => self.problems.len(),
            Dock::Proposals => self.proposals.len(),
            Dock::Console => self.debug.console.count(super::debug::Level::Error),
            _ => 0,
        }
    }

    #[cfg(test)]
    pub(super) fn tab_label(&self, tab: Dock) -> String {
        title(tab, self.tab_count(tab))
    }

    /// Draws the dock in what is left of the window. Returns whether the Scene and the Game were
    /// drawn.
    pub(super) fn dock_area(
        &mut self,
        ctx: &egui::Context,
        runtime: &WorldRuntime,
        actions: &mut Vec<Action>,
    ) -> [bool; 2] {
        let room = egui::CentralPanel::default().frame(egui::Frame::NONE);
        let room = room.show(ctx, |ui| ui.max_rect()).inner;
        let mut view = self.layout.view.take().unwrap_or_default();
        let scale = ctx.pixels_per_point();
        if let Some(picked) = self.take_pick(MENU) {
            let dock = &mut self.layout.dock;
            if let Some(tab) = picked.strip_prefix(FLOAT).and_then(Dock::from_name) {
                let at = view.leaf_of(tab).unwrap_or(room).min + vec2(80.0, 60.0);
                dock.move_tab(tab, Place::Window(window_at(at, whole(room, scale))));
            } else if let Some(tab) = Dock::from_name(&picked) {
                layout::show(dock, tab);
            }
        }
        let fonts = self.panels.fonts();
        let mut wide_of = view.wide;
        view.lay_out(&self.layout.dock, whole(room, scale), scale, &mut |tab| {
            let count = self.tab_count(tab);
            let known = &mut wide_of[tab as usize];
            match known {
                Some((of, width)) if *of == count => (count, *width),
                _ => {
                    let text = wide(&*fonts, &title(tab, count), LABEL, false);
                    let width = (text + ICON + 26.0).ceil();
                    *known = Some((count, width));
                    (count, width)
                }
            }
        });
        view.wide = wide_of;
        if let Some(window) = to_raise(ctx, &self.layout.dock) {
            ctx.move_to_top(window);
            ctx.request_repaint();
        }
        let (mut drawn, mut press) = ([false; 2], None);
        self.surface(ctx, 0, &view, &mut press);
        self.bodies(ctx, 0, &view, runtime, actions, &mut drawn);
        for at in 0..self.layout.dock.windows.len() {
            let Some(slot) = self.layout.dock.windows.get(at).map(|w| w.slot) else {
                break;
            };
            let Some(rect) = lock(&view.surfaces[slot]).now.area else {
                continue;
            };
            let area = egui::Area::new(area_id(slot)).order(Order::Middle);
            let area = area.fixed_pos(rect.min).constrain(false).fade_in(false);
            area.show(ctx, |ui| {
                ui.set_min_size(rect.size());
                self.surface(ctx, slot, &view, &mut press);
                self.bodies(ctx, slot, &view, runtime, actions, &mut drawn);
            });
        }
        self.dock_input(ctx, &mut view, press);
        self.show_mark(ctx, &mut view);
        self.layout.view = Some(view);
        drawn
    }

    /// The strips, edges and gaps of a surface.
    fn surface(
        &mut self,
        ctx: &egui::Context,
        slot: usize,
        view: &View,
        press: &mut Option<(usize, Pos2, bool)>,
    ) {
        let chrome = &view.surfaces[slot];
        let Some(area) = lock(chrome).now.area else {
            return;
        };
        let place = egui::UiBuilder::new().layer_id(layer(slot)).max_rect(area);
        let mut ui = Ui::new(ctx.clone(), Id::new(("dock_frame", slot)), place);
        let frame = |_: &mut Self, ui: &mut Ui, panel: &mut Panel| {
            panel.clear = true;
            panel.apart.clear();
            panel.apart.extend(lock(chrome).now.bodies());
            panel.begin(ui)?;
            panel.take();
            let (stale, down) = {
                let mut chrome = lock(chrome);
                (std::mem::take(&mut chrome.stale), chrome.press.take())
            };
            if stale {
                panel.redraw();
            }
            if let Some((by, right)) = down {
                *press = Some((slot, panel.global(by.into()), right));
            }
            panel.end(ui, None, |_| {})
        };
        self.show_panel(&mut ui, NAMES[slot], |scale| spec(chrome, scale), frame);
    }

    /// What the shown tabs of a surface show.
    fn bodies(
        &mut self,
        ctx: &egui::Context,
        slot: usize,
        view: &View,
        runtime: &WorldRuntime,
        actions: &mut Vec<Action>,
        drawn: &mut [bool; 2],
    ) {
        let group = |k: usize| lock(&view.surfaces[slot]).now.groups.get(k).copied();
        for g in (0..).map_while(group) {
            #[cfg(test)]
            self.rects
                .insert(format!("panel:more:{}", g.tab.name()), Picture::more(&g));
            let inner = if canvas(g.tab) {
                g.body
            } else {
                g.body.shrink(MARGIN - 1.0)
            };
            if canvas(g.tab) && !inner.is_positive() {
                continue;
            }
            // Without room its panel is told so: it gives back the keyboard.
            let inner = Rect::from_min_max(inner.min, inner.max.max(inner.min));
            let place = egui::UiBuilder::new().layer_id(layer(slot)).max_rect(inner);
            // The same ID wherever the tab is.
            let id = Id::new(("editor_tab", g.tab.name()));
            let mut ui = Ui::new(ctx.clone(), id, place);
            ui.set_clip_rect(g.body);
            self.dock_tab(&mut ui, g.tab, slot != 0, runtime, actions, drawn);
        }
    }

    /// The menu of the leaf that shows `tab`: its tabs, also those that have no room in the
    /// strip, and what can be done with them. Empty when the tab is not shown any more.
    fn dock_menu(&self, tab: Dock) -> Vec<PanelItem> {
        let Some((tabs, active)) = self.layout.dock.leaf(tab) else {
            return vec![];
        };
        if tabs.get(active) != Some(&tab) {
            return vec![];
        }
        let mut items: Vec<PanelItem> = vec![];
        if tabs.len() > 1 {
            items.extend(tabs.iter().map(|t| PanelItem {
                checked: *t == tab,
                ..PanelItem::new(
                    title(*t, self.tab_count(*t)),
                    BarRun::Pick(MENU, t.name().into()),
                )
            }));
        }
        let line = !items.is_empty();
        let close = BarRun::Command("window.close", Some(tab.name().into()));
        let close = PanelItem::new(format!("Close {}", tab.title()), close);
        items.push(PanelItem { line, ..close });
        let float = BarRun::Pick(MENU, format!("{FLOAT}{}", tab.name()));
        items.push(PanelItem {
            disabled: !(self.layout.dock).can_move(tab, Place::Window(Rect::ZERO)),
            ..PanelItem::new("Move to a Window", float)
        });
        let reset = BarRun::Command("layout.reset", None);
        items.push(PanelItem::new("Reset Layout", reset));
        items
    }

    /// What the pointer did in this frame, on the pictures of this frame.
    fn dock_input(
        &mut self,
        ctx: &egui::Context,
        view: &mut View,
        press: Option<(usize, Pos2, bool)>,
    ) {
        let (at, down, up, twice, pressed, any, escape) = ctx.input(|i| {
            let p = &i.pointer;
            let escape = i.key_pressed(egui::Key::Escape);
            let pressed = p.primary_pressed().then(|| p.interact_pos()).flatten();
            (
                p.latest_pos(),
                p.primary_down(),
                p.primary_released(),
                p.button_double_clicked(egui::PointerButton::Primary),
                pressed,
                p.any_pressed().then(|| p.interact_pos()).flatten(),
                escape,
            )
        });
        let (hold, over) = (view.hold, view.over);
        if hold.is_none() && press.is_none() && any.is_none() && over.is_none() && at.is_none() {
            return;
        }
        let before = layout::observed_key(&self.layout.dock);
        let before_drop = view.drop;
        let dock = &mut self.layout.dock;
        // egui puts a window on top with any button.
        if let Some(slot) = any.and_then(|at| view.surface_at(ctx, dock, at)) {
            dock.raise(slot);
        }
        // A press anywhere in a leaf gives it the focus.
        if let Some(at) = pressed {
            let slot = view.surface_at(ctx, dock, at);
            let group = slot.and_then(|slot| {
                let chrome = lock(&view.surfaces[slot]);
                let group = chrome.now.groups.iter().find(|g| g.at.contains(at));
                group.map(|g| g.tab)
            });
            if let Some(tab) = group {
                dock.focus_leaf(tab);
            }
        }
        let mut more = None;
        match press.filter(|_| hold.is_none()) {
            Some((slot, at, false)) => view.press(dock, slot, at),
            Some((slot, at, true)) => {
                let part = lock(&view.surfaces[slot]).now.part_at(at);
                if let Some(Part::Tab(tab) | Part::More(tab)) = part {
                    dock.select(tab);
                    more = Some((slot, tab, at));
                }
            }
            None => {}
        }
        if let Some(hold) = view.hold {
            let to = at.filter(|_| !escape && (down || up));
            let slot = to.and_then(|at| view.surface_at(ctx, dock, at));
            match to {
                Some(at) => more = view.follow(dock, hold, slot, at, up),
                None => view.let_go(),
            }
            if up || !down {
                view.let_go();
            }
            if let (Hold::Gap { slot, path, .. }, true) = (hold, twice) {
                let node = dock.surface_mut(slot);
                if let Some(fraction) = node.and_then(|node| node.fraction_mut(path)) {
                    *fraction = 0.5;
                }
            }
        }
        if let Some((slot, tab, at)) = more {
            self.panel_menu = Some(PanelMenu {
                panel: NAMES[slot],
                id: MENU,
                at,
                items: Box::new(move |editor: &Editor| editor.dock_menu(tab)),
            });
        }
        let dock = &self.layout.dock;
        // What was pressed stays marked; nothing is while another button or panel is held.
        if view.hold.is_none() {
            let free = at.filter(|_| !ctx.input(|i| i.pointer.any_down()));
            view.over = free.and_then(|at| {
                let slot = view.surface_at(ctx, dock, at)?;
                let part = lock(&view.surfaces[slot]).now.part_at(at)?;
                Some((slot, part))
            });
        }
        if let Some(cursor) = view.cursor() {
            ctx.set_cursor_icon(cursor);
        }
        if view.over != over || view.drop != before_drop || before != layout::observed_key(dock) {
            // It shows in the next frame.
            ctx.request_repaint();
        }
    }

    /// Where the tab that is dragged would go, over everything.
    fn show_mark(&mut self, ctx: &egui::Context, view: &mut View) {
        let Some((tab, _, rect)) = view.drop else {
            return;
        };
        let rect = whole(rect, ctx.pixels_per_point());
        view.next.start(rect, false);
        view.next.mark = Some(tab);
        View::put(&mut view.next, &view.mark);
        let chrome = &view.mark;
        // A layer egui knows no area of: the pointer goes through it.
        let layer = LayerId::new(Order::Foreground, Id::new(DROP));
        let place = egui::UiBuilder::new().layer_id(layer).max_rect(rect);
        let mut ui = Ui::new(ctx.clone(), Id::new(DROP), place);
        let frame = |_: &mut Self, ui: &mut Ui, panel: &mut Panel| {
            panel.clear = true;
            panel.begin(ui)?;
            panel.take();
            if std::mem::take(&mut lock(chrome).stale) {
                panel.redraw();
            }
            panel.end(ui, None, |_| {})
        };
        self.show_panel(&mut ui, DROP, |scale| spec(chrome, scale), frame);
    }
}

impl View {
    fn let_go(&mut self) {
        (self.hold, self.drop) = (None, None);
    }

    /// The button went down at `at` on the surface `slot`.
    fn press(&mut self, dock: &mut DockState, slot: usize, at: Pos2) {
        let chrome = lock(&self.surfaces[slot]);
        let Some((part, area)) = chrome.now.part_at(at).zip(chrome.now.area) else {
            return;
        };
        self.hold = match part {
            Part::Tab(tab) => dock.select(tab).then_some(Hold::Tab {
                tab,
                from: at,
                pulled: false,
            }),
            Part::More(tab) => Some(Hold::More(tab)),
            Part::Gap(path) => {
                let gap = chrome.now.gaps.iter().find(|gap| gap.path == path);
                let shape = dock.surface_mut(slot).map(|node| shape(node));
                gap.zip(shape).map(|(gap, shape)| {
                    let axis = usize::from(gap.vertical);
                    Hold::Gap {
                        slot,
                        path,
                        shape,
                        by: at[axis] - gap.at.min[axis],
                    }
                })
            }
            Part::Strip | Part::Size(..) => dock.window_mut(slot).map(|window| {
                // From where it is seen: the main window can be smaller than it was.
                window.rect = area;
                match part {
                    Part::Size(right, lower) => Hold::Size {
                        slot,
                        by: at - area.max,
                        edges: (right, lower),
                    },
                    _ => Hold::Window {
                        slot,
                        by: at - area.min,
                    },
                }
            }),
        };
        self.over = self.hold.map(|_| (slot, part));
    }

    /// The pointer is at `at`, over the surface `slot`; `up`: the button was let go there.
    /// Returns the leaf whose menu opens, and where.
    fn follow(
        &mut self,
        dock: &mut DockState,
        hold: Hold,
        slot: Option<usize>,
        at: Pos2,
        up: bool,
    ) -> Option<(usize, Dock, Pos2)> {
        match hold {
            Hold::Tab { tab, from, pulled } => {
                let pulled = pulled || from.distance(at) > PULL;
                self.hold = Some(Hold::Tab { tab, from, pulled });
                self.drop = pulled.then(|| self.drop_at(dock, slot, tab, at)).flatten();
                if let Some((_, place, _)) = self.drop.filter(|_| up) {
                    dock.move_tab(tab, place);
                }
            }
            Hold::More(tab) => {
                let slot = slot.filter(|_| up)?;
                let chrome = lock(&self.surfaces[slot]);
                let group = chrome.now.groups.iter().find(|g| g.tab == tab)?;
                let same = chrome.now.part_at(at) == Some(Part::More(tab));
                let under = Picture::more(group).left_bottom() + vec2(0.0, 2.0);
                return same.then_some((slot, tab, under));
            }
            Hold::Gap {
                slot,
                path,
                shape: tabs,
                by,
            } => {
                let chrome = lock(&self.surfaces[slot]);
                let gap = chrome.now.gaps.iter().find(|gap| gap.path == path).copied();
                drop(chrome);
                let node = dock.surface_mut(slot).filter(|node| shape(node) == tabs);
                let fraction = node.and_then(|node| node.fraction_mut(path));
                let Some((gap, fraction)) = gap.zip(fraction) else {
                    self.let_go();
                    return None;
                };
                let axis = usize::from(gap.vertical);
                let room = (gap.parent.size()[axis] - GAP).max(1.0);
                let least = (LEAST / room).clamp(0.05, 0.5);
                let to = (at[axis] - by - gap.parent.min[axis]) / room;
                *fraction = to.clamp(least, 1.0 - least);
            }
            Hold::Window { slot, by } => {
                let (window, area) = dock.window_mut(slot).zip(self.area)?;
                let to = Rect::from_min_size(at - by, window.rect.size());
                window.rect = within(to, area);
            }
            Hold::Size { slot, by, edges } => {
                let (window, area) = dock.window_mut(slot).zip(self.area)?;
                let to = (at - by).min(area.max).max(window.rect.min + MIN_WINDOW);
                if edges.0 {
                    window.rect.max.x = to.x;
                }
                if edges.1 {
                    window.rect.max.y = to.y;
                }
            }
        }
        None
    }

    fn cursor(&self) -> Option<CursorIcon> {
        if let Some(Hold::Tab { pulled, .. }) = self.hold {
            return pulled.then_some(CursorIcon::Grabbing);
        }
        let (slot, part) = self.over?;
        Some(match part {
            Part::Gap(path) => {
                let chrome = lock(&self.surfaces[slot]);
                let gap = chrome.now.gaps.iter().find(|gap| gap.path == path)?;
                if gap.vertical {
                    CursorIcon::ResizeVertical
                } else {
                    CursorIcon::ResizeHorizontal
                }
            }
            Part::Size(true, true) => CursorIcon::ResizeNwSe,
            Part::Size(true, false) => CursorIcon::ResizeHorizontal,
            Part::Size(false, _) => CursorIcon::ResizeVertical,
            Part::Strip if self.hold.is_some() => CursorIcon::Grabbing,
            _ => return None,
        })
    }
}

/// The tabs of a surface and how they are split.
fn shape(node: &Node) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    node.hash(false, &mut h);
    h.finish()
}

fn spec(chrome: &Arc<Mutex<Chrome>>, scale: f32) -> Spec {
    // A new panel has no picture yet.
    lock(chrome).stale = true;
    let widget = DockFrame {
        chrome: chrome.clone(),
        scale,
    };
    Spec {
        document:
            "use Studio\n\nWindow #root \"\":\n  Column fill gap=0:\n    DockFrame #dock fill\n"
                .into(),
        widgets: vec![("DockFrame", Arc::new(widget))],
    }
}

/// Draws a surface of the dock, and says where the button goes down.
struct DockFrame {
    chrome: Arc<Mutex<Chrome>>,
    scale: f32,
}

impl WidgetPaintProvider for DockFrame {
    fn preferred_size(
        &self,
        _props: &IndexMap<String, TypedValue>,
        _state: &IndexMap<String, TypedValue>,
    ) -> Option<(f32, f32)> {
        Some((40.0, 40.0))
    }

    fn emit_display_cmds(
        &self,
        _rect: axiom_ui::Rect,
        _props: &IndexMap<String, TypedValue>,
        _state: &IndexMap<String, TypedValue>,
        _out: &mut Vec<DisplayCmd>,
    ) {
    }

    fn emit_display_cmds_ctx(&self, ctx: &WidgetPaintCtx<'_>, out: &mut Vec<DisplayCmd>) {
        let chrome = lock(&self.chrome);
        let Some(area) = chrome.now.area else {
            return;
        };
        let to = vec2(ctx.rect.x, ctx.rect.y) - area.min.to_vec2();
        let mut paint = Paint {
            to,
            scale: self.scale,
            measure: ctx.text_measurer,
            out,
        };
        match chrome.now.mark {
            Some(tab) => paint.mark(area, tab),
            None => paint.surface(area, &chrome.now),
        }
    }

    fn on_pointer_event(
        &self,
        ctx: &mut WidgetEventCtx<'_>,
        kind: &str,
        button: PointerButton,
        x: f32,
        y: f32,
    ) -> bool {
        let right = button == PointerButton::Right;
        let down = kind == "pointerdown" && (right || button == PointerButton::Left);
        if down {
            lock(&self.chrome).press = Some((vec2(x - ctx.rect.x, y - ctx.rect.y), right));
        }
        down
    }
}

struct Paint<'a> {
    /// From window points to the widget's.
    to: Vec2,
    scale: f32,
    measure: &'a dyn TextMeasurer,
    out: &'a mut Vec<DisplayCmd>,
}

impl Paint<'_> {
    fn rect(&self, r: Rect) -> axiom_ui::Rect {
        let r = r.translate(self.to);
        axiom_ui::Rect::new(r.min.x, r.min.y, r.width(), r.height())
    }

    fn block(&mut self, r: Rect, round: f32, fill: Color32) {
        if r.is_positive() {
            self.out.push(block(self.rect(r), round, fill));
        }
    }

    fn edge(&mut self, r: Rect, round: f32, width: f32, ink: Color32) {
        if r.width() > 2.0 * width && r.height() > 2.0 * width {
            self.out.push(edge(self.rect(r), round, width, ink));
        }
    }

    /// The icon and the title of `tab` in `at`, from `x` on.
    fn label(&mut self, at: Rect, x: f32, tab: Dock, count: usize, [ink, tint]: [Color32; 2]) {
        let middle = at.center().y;
        let icon = pos2(x, middle - ICON * 0.5) + self.to;
        let icon_at = [icon.x, icon.y];
        (self.out).push(picture(tab_icon(tab), ICON, tint, icon_at, self.scale));
        let from = x + ICON + 6.0;
        let room = at.max.x - 6.0 - from;
        if room < 8.0 {
            return;
        }
        let (text, _) = cut(self.measure, &title(tab, count), LABEL, false, room);
        self.out.push(DisplayCmd::DrawGlyphRun {
            font_family: "sans".into(),
            text,
            x: from + self.to.x,
            y: middle + self.to.y,
            size: LABEL,
            weight: 400,
            color: super::rows::color(ink),
            align: TextAlign::Left,
            max_width: None,
            glyphs: vec![],
        });
    }

    fn mark(&mut self, area: Rect, tab: Dock) {
        let ink = theme::ACCENT;
        if area.width() < 40.0 {
            return self.block(area, 2.0, ink);
        }
        let [r, g, b, _] = ink.to_array();
        self.block(area, ROUND, Color32::from_rgba_unmultiplied(r, g, b, 60));
        self.edge(area, ROUND, 2.0, ink);
        let wide = wide(self.measure, tab.title(), LABEL, false) + ICON + 6.0;
        let x = area.center().x - wide * 0.5;
        if x > area.min.x + 6.0 {
            self.label(area, x, tab, 0, [Color32::WHITE; 2]);
        }
    }

    fn surface(&mut self, area: Rect, now: &Picture) {
        let split = !now.gaps.is_empty() || now.groups.is_empty();
        let hot = |part: Part| now.over == Some(part);
        if now.groups.is_empty() || (now.window && split) {
            let round = if now.window { ROUND } else { 0.0 };
            self.block(area, round, theme::BACKDROP);
        }
        for gap in &now.gaps {
            self.block(gap.at, 0.0, theme::BACKDROP);
            if hot(Part::Gap(gap.path)) {
                let ink = if now.held {
                    theme::ACCENT
                } else {
                    theme::CONTROL_HOVER
                };
                let across = if gap.vertical {
                    vec2(0.0, 2.0)
                } else {
                    vec2(2.0, 0.0)
                };
                self.block(gap.at.shrink2(across), 1.0, ink);
            }
        }
        for g in &now.groups {
            self.group(g, now.window, hot(Part::More(g.tab)));
        }
        for tab in &now.tabs {
            let g = &now.groups[tab.group];
            let active = tab.tab == g.tab;
            let over = hot(Part::Tab(tab.tab));
            if g.alone {
                // The title of the panel.
            } else if active {
                self.block(tab.at, 7.0, theme::ACCENT_SOFT);
                self.edge(tab.at, 7.0, 1.0, theme::ACCENT_EDGE);
            } else if over {
                self.block(tab.at, 7.0, theme::CONTROL);
            }
            let ink = if g.alone || (over && !active) {
                theme::TEXT
            } else if active {
                Color32::WHITE
            } else {
                theme::MUTED
            };
            let tint = if active { theme::ACCENT } else { theme::MUTED };
            self.label(tab.at, tab.at.min.x + 10.0, tab.tab, tab.count, [ink, tint]);
        }
        if now.window {
            let sized = matches!(now.over, Some(Part::Size(..)));
            let ink = if sized {
                theme::ACCENT_EDGE
            } else {
                theme::CONTROL_HOVER
            };
            self.edge(area, ROUND, 1.0, ink);
            // The corner that sizes it.
            for [x, y] in [[4.0, 4.0], [8.0, 4.0], [4.0, 8.0]] {
                let dot = Rect::from_center_size(area.max - vec2(x, y), Vec2::splat(2.0));
                self.block(dot, 0.0, theme::MUTED);
            }
        }
    }

    fn group(&mut self, g: &Group, window: bool, over: bool) {
        // Of an open one only the strip is there: the rest is not the panel's.
        let ground = if g.open { g.strip } else { g.at };
        if !window {
            self.block(ground, 0.0, theme::BACKDROP);
        }
        self.block(ground, ROUND, theme::SURFACE);
        if g.open {
            let mut lower = g.strip;
            lower.min.y += ROUND;
            self.block(lower, 0.0, theme::SURFACE);
            // Around what is there instead.
            for side in [
                Rect::from_min_max(g.strip.left_bottom(), g.body.left_bottom()),
                Rect::from_min_max(g.body.right_top(), pos2(g.at.max.x, g.body.max.y)),
                Rect::from_min_max(pos2(g.at.min.x, g.body.max.y), g.at.max),
            ] {
                self.block(side, 0.0, theme::BACKDROP);
            }
        }
        let mut line = g.strip;
        line.min.y = line.max.y - 1.0;
        self.block(line, 0.0, theme::BORDER);
        self.edge(g.at, ROUND, 1.0, theme::BORDER);
        let more = Picture::more(g);
        if over {
            self.block(more, 5.0, theme::CONTROL_HOVER);
        }
        if g.strip.width() > 40.0 && g.strip.height() >= more.height() {
            let at = more.center() - Vec2::splat(ICON * 0.5) + self.to;
            let icon = picture(Icon::More, ICON, theme::TEXT, [at.x, at.y], self.scale);
            self.out.push(icon);
        }
    }
}

/// Icon of a dock tab.
fn tab_icon(tab: Dock) -> Icon {
    match tab {
        Dock::Hierarchy => Icon::Hierarchy,
        Dock::Scene => Icon::Scene,
        Dock::Game => Icon::Game,
        Dock::Inspector => Icon::Inspector,
        Dock::World => Icon::World,
        Dock::Changes => Icon::Layers,
        Dock::Proposals => Icon::Proposals,
        Dock::History => Icon::History,
        Dock::Problems => Icon::Problems,
        Dock::Scenarios => Icon::Scenarios,
        Dock::Graphs => Icon::Graphs,
        Dock::Assets => Icon::Assets,
        Dock::Agent => Icon::Agent,
        Dock::UiEditor => Icon::UiDocument,
        Dock::Console => Icon::Console,
        Dock::Profiler => Icon::Chip,
        Dock::Trace => Icon::Event,
        Dock::InputMap => Icon::Input,
        Dock::Localization => Icon::Localization,
        Dock::Animation => Icon::Animation,
        Dock::Vfx => Icon::Vfx,
    }
}
