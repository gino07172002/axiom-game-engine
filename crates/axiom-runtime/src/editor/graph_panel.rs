//! The Graphs tab's toolbar and canvas, drawn by Axiom UI. The forms beside the canvas are
//! in `graph.rs` and `anim_graph.rs`.
use super::super::bars::{hex, BarRun, Values};
use super::super::canvas::{wheel_zoom, Canvas, CanvasCell, Gesture, Key, Painter, View as Look};
use super::super::panel::{Panel, PanelItem, PanelMenu, Spec};
use super::super::parts::{control, opens, Control, FIELD};
use super::super::theme;
use super::{
    Action, EdgeView, Editor, FsmEdit, GraphDoc, GraphUi, Hit, Menu, Model, NodeDrag, Sel, View,
    ACCENT, ANY_AT, ANY_SIZE, CANVAS, EDGE, FIT_MARGIN, LIVE, MUTED, NODE, NODE_FILL, PORT,
    WARNING, ZOOM_MAX, ZOOM_MIN,
};
use crate::ui_shell::{pos2, vec2, Align2, Color32, Pos2, Rect, Ui, Vec2};
use axiom_core::ops;
use axiom_ui::PointerButton;

/// Point where the segment from `center` toward `other` leaves a node rectangle.
fn boundary(center: Pos2, other: Pos2, half: Vec2) -> Pos2 {
    let d = other - center;
    if d.length_sq() < 1e-6 {
        return center;
    }
    let tx = if d.x.abs() > 1e-6 {
        half.x / d.x.abs()
    } else {
        f32::INFINITY
    };
    let ty = if d.y.abs() > 1e-6 {
        half.y / d.y.abs()
    } else {
        f32::INFINITY
    };
    center + d * tx.min(ty).min(1.0)
}

fn segment_distance(p: Pos2, a: Pos2, b: Pos2) -> f32 {
    let ab = b - a;
    let t = ((p - a).dot(ab) / ab.length_sq().max(1e-6)).clamp(0.0, 1.0);
    p.distance(a + ab * t)
}

/// What the canvas asked for this frame.
#[derive(Default)]
pub(super) struct Asked {
    select: Option<Option<Sel>>,
    moved: Option<(String, Pos2)>,
    link: Option<(String, String)>,
    add_at: Option<Pos2>,
    menu: Option<Menu>,
}

impl GraphUi {
    #[cfg(test)]
    pub(in crate::editor) fn canvas_view_for_test(&self) -> Look {
        self.look
    }
    #[cfg(test)]
    pub(in crate::editor) fn paints_for_test(&self) -> usize {
        self.canvas.get().paints
    }

    /// Points per canvas unit.
    pub(in crate::editor) fn zoom(&self) -> f32 {
        self.look.zoom
    }

    fn node_at(&self, model: &Model, look: Look, i: usize) -> Rect {
        let at = match &self.drag {
            Some(d) if d.node == i => d.at,
            _ => model.nodes[i].at,
        };
        Rect::from_min_size(look.to_canvas(at), NODE * look.zoom)
    }

    /// Bounds of every state (and the Any state) in canvas units.
    fn bounds(&self, model: &Model) -> Rect {
        let one = Look::default();
        let nodes = (0..model.nodes.len()).map(|i| self.node_at(model, one, i));
        let any = model.any.then(|| any_rect(one));
        nodes.chain(any).fold(Rect::NOTHING, |a, b| a.union(b))
    }

    /// Graph ▸ Frame: the largest zoom up to 100 % that shows `bounds` inside `size` with a
    /// margin, centered; when even the smallest zoom does not fit, its top-left corner just
    /// inside the canvas.
    fn frame_bounds(&mut self, bounds: Rect, size: Vec2) {
        if !bounds.is_positive() {
            return;
        }
        let room = size - Vec2::splat(2.0 * FIT_MARGIN);
        let fit = (room.x / bounds.width()).min(room.y / bounds.height());
        let zoom = fit.clamp(ZOOM_MIN, 1.0);
        let pan = if fit >= ZOOM_MIN {
            size / 2.0 - bounds.center().to_vec2() * zoom
        } else {
            Vec2::splat(FIT_MARGIN) - bounds.min.to_vec2() * zoom
        };
        self.look = Look { pan, zoom };
    }

    fn hit(&self, model: &Model, p: Pos2) -> Hit {
        let look = self.look;
        if let Some(i) = (0..model.nodes.len())
            .rev()
            .find(|&i| self.node_at(model, look, i).contains(p))
        {
            return Hit::Node(i);
        }
        if model.any && any_rect(look).contains(p) {
            return Hit::Any;
        }
        let mut best = (7.0, None);
        for (k, e) in model.edges.iter().enumerate() {
            let (a, b) = self.edge_ends(model, look, e);
            let d = segment_distance(p, a, b);
            if d < best.0 {
                best = (d, Some(k));
            }
        }
        match best.1 {
            Some(k) => Hit::Edge(k),
            None => Hit::Empty(look.to_content(p)),
        }
    }

    fn edge_ends(&self, model: &Model, look: Look, e: &EdgeView) -> (Pos2, Pos2) {
        let to = self.node_at(model, look, e.to);
        let from = match e.from {
            Some(i) => self.node_at(model, look, i),
            None => any_rect(look),
        };
        let (fc, tc) = (from.center(), to.center());
        let dir = (tc - fc).normalized();
        let offset = vec2(-dir.y, dir.x) * e.lane * look.zoom;
        let a = boundary(fc + offset, tc + offset, from.size() / 2.0);
        let b = boundary(tc + offset, fc + offset, to.size() / 2.0);
        (a, b)
    }

    /// Selection, node drags, linking, panning, zooming and the context menu. Returns where a
    /// menu is wanted.
    fn interact(&mut self, model: &Model, gestures: Vec<Gesture>, out: &mut Asked) -> Option<Pos2> {
        use PointerButton::{Left, Middle, Right};
        let mut opened = None;
        for gesture in gestures {
            match gesture {
                Gesture::Wheel { at, by, ctrl } => {
                    let zoom = self.look.zoom * wheel_zoom(by, ctrl);
                    self.look.zoom_around(at, zoom, ZOOM_MIN..=ZOOM_MAX);
                }
                Gesture::DragStart { button: Left, from } => self.grab(model, from, out),
                Gesture::Drag {
                    button: Left, at, ..
                } if self.drag.is_some() => {
                    let look = self.look;
                    if let Some(d) = &mut self.drag {
                        d.at = look.to_content(at - d.grab);
                    }
                }
                Gesture::Drag { button, by, .. } => {
                    if button == Middle || (button == Left && self.panning) {
                        self.look.pan += by;
                    }
                }
                Gesture::DragEnd { button: Left, at } => {
                    if let Some(d) = self.drag.take() {
                        let node = &model.nodes[d.node];
                        if (d.at - node.at).length() > 0.5 {
                            out.moved = Some((node.name.clone(), d.at));
                        }
                    }
                    if let (Some(from), Hit::Node(to)) = (self.link.take(), self.hit(model, at)) {
                        let from = from.map_or("*", |i| model.nodes[i].name.as_str());
                        if from != model.nodes[to].name {
                            out.link = Some((from.to_owned(), model.nodes[to].name.clone()));
                        }
                    }
                    self.panning = false;
                }
                Gesture::Cancel => self.let_go(),
                Gesture::Click {
                    button: Left,
                    at,
                    double,
                } => {
                    let hit = self.hit(model, at);
                    out.select = Some(match hit {
                        Hit::Node(i) => Some(Sel::State(model.nodes[i].name.clone())),
                        Hit::Edge(k) => Some(Sel::Transition(model.edges[k].index)),
                        Hit::Any | Hit::Empty(_) => None,
                    });
                    if let (true, Hit::Empty(at)) = (double, hit) {
                        out.add_at = Some(at);
                    }
                }
                Gesture::Click {
                    button: Right, at, ..
                } => {
                    self.menu_at(model, at);
                    opened = Some(at);
                }
                _ => {}
            }
        }
        opened
    }

    /// Forgets a drag, link or pan.
    pub(super) fn let_go(&mut self) {
        self.drag = None;
        self.link = None;
        self.panning = false;
    }

    /// A drag starts at `p`: of a transition out of a port, of a state, or of the whole graph.
    fn grab(&mut self, model: &Model, p: Pos2, out: &mut Asked) {
        let look = self.look;
        // Smaller nodes when zoomed out: the port's grab radius shrinks with them.
        let reach = (PORT + 2.0) * look.zoom.clamp(0.5, 1.0);
        let near = |r: Rect| r.right_center().distance(p) <= reach;
        let port = (0..model.nodes.len())
            .find(|&i| near(self.node_at(model, look, i)))
            .map(Some)
            .or_else(|| (model.any && near(any_rect(look))).then_some(None));
        match (port, self.hit(model, p)) {
            (Some(from), _) => self.link = Some(from),
            (None, Hit::Node(i)) => {
                let r = self.node_at(model, look, i);
                self.drag = Some(NodeDrag {
                    node: i,
                    grab: p - r.min,
                    at: look.to_content(r.min),
                });
                out.select = Some(Some(Sel::State(model.nodes[i].name.clone())));
            }
            _ => self.panning = true,
        }
    }

    /// The context menu for the canvas point `at`; what its entries do is kept in `menu`.
    fn menu_at(&mut self, model: &Model, at: Pos2) {
        self.menu = match self.hit(model, at) {
            Hit::Node(i) => {
                let name = &model.nodes[i].name;
                vec![
                    ("Set as initial state", Menu::Initial(name.clone())),
                    ("Rename…", Menu::Rename(name.clone())),
                    ("Delete state", Menu::Delete(Sel::State(name.clone()))),
                ]
            }
            Hit::Edge(k) => {
                let index = model.edges[k].index;
                let delete = Menu::Delete(Sel::Transition(index));
                vec![
                    ("Raise priority", Menu::Raise(index)),
                    ("Delete transition", delete),
                ]
            }
            Hit::Empty(at) => vec![("Add state here", Menu::AddState(at))],
            Hit::Any => vec![("Drag from a port to add a transition", Menu::Hint)],
        };
    }

    /// None once the graph was built anew: what they were for may be gone.
    fn menu_items(&self) -> Vec<PanelItem> {
        let item = |(label, menu): &(&str, Menu)| PanelItem {
            disabled: matches!(menu, Menu::Hint),
            ..PanelItem::new(*label, BarRun::Pick("graph", (*label).to_owned()))
        };
        self.menu.iter().map(item).collect()
    }

    /// Draws the graph on `canvas` if it changed.
    fn paint(
        &self,
        canvas: &mut Canvas,
        model: &Model,
        look: Look,
        size: Vec2,
        interactive: bool,
    ) -> bool {
        let fade = self.anim_live.as_ref().and_then(|l| l.fade);
        let mut key = Key::default();
        key.add((self.builds, &self.selected, &self.live, interactive))
            .view(look)
            .nums([size.x, size.y]);
        if let Some(d) = &self.drag {
            key.add(d.node).nums([d.at.x, d.at.y]);
        }
        if let Some(from) = self.link {
            key.add(from).nums([canvas.pointer.x, canvas.pointer.y]);
        }
        if let Some((node, weight)) = fade {
            key.add(node).nums([weight]);
        }
        let pointer = canvas.pointer;
        canvas.paint(key, |p| {
            let area = Rect::from_min_size(Pos2::ZERO, size);
            self.draw(p, model, look, area, interactive.then_some(pointer));
        })
    }

    /// `pointer`: where a dragged transition ends; `None` where the graph is only looked at.
    fn draw(&self, p: &mut Painter, model: &Model, look: Look, area: Rect, pointer: Option<Pos2>) {
        let zoom = look.zoom;
        p.rect(area, 4.0, CANVAS, None);
        // Background grid (bounded by the canvas size; none when it would be denser than
        // one line per 10 points).
        let step = 40.0 * zoom;
        let grid = Color32::from_rgb(26, 31, 40);
        if step >= 10.0 {
            let mut x = look.pan.x.rem_euclid(step);
            while x < area.right() {
                p.line(pos2(x, 0.0), pos2(x, area.bottom()), 1.0, grid);
                x += step;
            }
            let mut y = look.pan.y.rem_euclid(step);
            while y < area.bottom() {
                p.line(pos2(0.0, y), pos2(area.right(), y), 1.0, grid);
                y += step;
            }
        }
        let selected_edge = match &self.selected {
            Some(Sel::Transition(i)) => Some(*i),
            _ => None,
        };
        for e in &model.edges {
            let (a, b) = self.edge_ends(model, look, e);
            if !area.intersects(Rect::from_two_pos(a, b).expand(4.0)) {
                continue;
            }
            let selected = selected_edge == Some(e.index);
            let (width, ink) = if selected { (2.5, ACCENT) } else { (1.5, EDGE) };
            p.line(a, b, width, ink);
            let dir = (b - a).normalized();
            let side = vec2(-dir.y, dir.x);
            for s in [-1.0, 1.0] {
                let end = b - dir * 10.0 * zoom + side * 5.0 * zoom * s;
                p.line(b, end, width, ink);
            }
            // Parallel / opposite transitions put their labels nearer their own start, so
            // the two labels of an A<->B pair do not cover each other.
            let mid = a + (b - a) * if e.lane != 0.0 { 0.35 } else { 0.5 };
            let ink = if selected { ACCENT } else { MUTED };
            let back = Color32::from_black_alpha(190);
            p.label(mid, &e.label, 11.0 * zoom, [ink, back]);
            #[cfg(test)]
            p.place(
                format!("graph:edge:{}", e.index),
                Rect::from_center_size(mid, vec2(8.0, 8.0)),
            );
        }
        // A transition being dragged out.
        if let (Some(from), Some(pointer)) = (self.link, pointer) {
            let start = match from {
                Some(i) => self.node_at(model, look, i),
                None => any_rect(look),
            };
            p.line(start.right_center(), pointer, 2.0, ACCENT);
        }
        if model.any {
            let r = any_rect(look);
            p.rect(r, 6.0, Color32::from_rgb(44, 40, 66), Some((1.0, MUTED)));
            let (at, middle) = (r.center(), Align2::CENTER_CENTER);
            p.text(at, middle, "Any state", 12.0 * zoom, Color32::WHITE);
            p.circle(r.right_center(), PORT * 0.7, MUTED, None);
        }
        for i in 0..model.nodes.len() {
            let r = self.node_at(model, look, i);
            if area.intersects(r.expand(PORT)) {
                self.draw_node(p, model, i, r, zoom, pointer.is_some());
            }
        }
        #[cfg(test)]
        p.place("graph:canvas".into(), area);
        if !model.exists {
            let text = "Pick or create a state machine above";
            p.text(area.center(), Align2::CENTER_CENTER, text, 14.0, MUTED);
        }
    }

    fn draw_node(&self, p: &mut Painter, model: &Model, i: usize, r: Rect, zoom: f32, port: bool) {
        let node = &model.nodes[i];
        let selected =
            matches!(&self.selected, Some(Sel::State(s)) if s.as_str() == node.name.as_str());
        let live = self.live.get(i).copied().unwrap_or(0);
        let fill = if live > 0 {
            Color32::from_rgb(34, 82, 58)
        } else {
            NODE_FILL
        };
        let edge = if selected {
            (2.5, ACCENT)
        } else if node.problem.is_some() {
            (2.0, WARNING)
        } else if live > 0 {
            (2.0, LIVE)
        } else {
            (1.0, Color32::from_rgb(70, 84, 104))
        };
        p.rect(r, 6.0 * zoom, fill, Some(edge));
        if node.name == model.initial {
            // Initial state: green bar on the left edge.
            let bar = Rect::from_min_size(r.min, vec2(5.0 * zoom, r.height()));
            p.rect(bar, 2.5 * zoom, LIVE, None);
        }
        // Names and subtitles longer than the node are cut at its edge.
        p.clip(r.shrink(3.0 * zoom), |p| {
            let at = |y: f32| r.min + vec2(12.0, y) * zoom;
            let top = Align2::LEFT_TOP;
            p.text(at(7.0), top, &node.name, 14.0 * zoom, Color32::WHITE);
            p.text(at(27.0), top, &node.detail, 10.5 * zoom, MUTED);
        });
        let corner = |x: f32, y: f32| pos2(r.right() - x * zoom, r.top() + y * zoom);
        let top = Align2::RIGHT_TOP;
        if live > 0 {
            let text = format!("live {live}");
            p.text(corner(8.0, 7.0), top, &text, 11.0 * zoom, LIVE);
        } else if node.problem.is_some() {
            p.text(corner(9.0, 6.0), top, "!", 15.0 * zoom, WARNING);
        }
        // Animator in Play: how far the current state has faded in.
        let fade = self.anim_live.as_ref().and_then(|l| l.fade);
        if let Some((_, weight)) = fade.filter(|(n, _)| *n == i) {
            let high = 4.0 * zoom;
            let at = r.left_bottom() - vec2(0.0, high);
            let bar = Rect::from_min_size(at, vec2(r.width() * weight, high));
            p.rect(bar, 0.0, LIVE, None);
        }
        if port {
            p.circle(r.right_center(), PORT * 0.7, ACCENT, None);
        }
        #[cfg(test)]
        {
            p.place(format!("graph:node:{}", node.name), r);
            p.place(
                format!("graph:port:{}", node.name),
                Rect::from_center_size(r.right_center(), Vec2::splat(PORT * 2.0)),
            );
        }
    }
}

fn any_rect(look: Look) -> Rect {
    Rect::from_min_size(look.to_canvas(ANY_AT), ANY_SIZE * look.zoom)
}

/// A panel that is all canvas.
fn canvas_spec(cell: &CanvasCell) -> Spec {
    Spec {
        document: "use Studio\n\nWindow #root \"\":\n  Board #canvas fill tooltip=@tip\n".into(),
        widgets: vec![("Board", cell.widget())],
    }
}

const VIEWS: [(Control, &str, View); 4] = [
    (control!("machine_view"), "State machine", View::Machine),
    (control!("animator_view"), "Animator", View::Animator),
    (control!("rules_view"), "Rules", View::Rules),
    (control!("overview"), "Overview", View::Overview),
];
/// The buttons that run a command: title, command.
const TOOLS: [(Control, &str, &str); 4] = [
    (control!("add_state"), "+ State", "graph.add_state"),
    (control!("set_initial"), "Set initial", "graph.set_initial"),
    (control!("delete"), "Delete", "graph.delete"),
    (control!("frame"), "Frame", "graph.frame"),
];
const MACHINE: Control = control!("machine");
const NEW: Control = control!("new");
const CREATE: Control = control!("create");
const ZOOM: Control = control!("zoom");

fn bar_spec(scale: f32) -> Spec {
    let mut document = String::from("use Studio\n\nWindow #root \"\":\n  WrapRow #bar gap=8:\n");
    let mut add = |line: String| {
        document += "    ";
        document += &line;
    };
    for (control, title, _) in &VIEWS {
        add(control.toggle(&format!("\"{title}\""), ""));
    }
    let shown = "visible=@open";
    add(format!(
        "Column w=1 h=24 bg={} visible=@open\n",
        hex(theme::BORDER)
    ));
    let chevron = opens(scale);
    add(MACHINE.button("@machine", &format!("{chevron} {shown}")));
    add(NEW.button("@new", shown));
    add(format!(
        "Input #name placeholder=@hint w=140 {FIELD} visible=@naming <-> name -> create\n"
    ));
    add(CREATE.button("\"Create\"", "visible=@naming tooltip=@acl"));
    for (control, title, _) in &TOOLS {
        add(control.button(&format!("\"{title}\""), shown));
    }
    add(ZOOM.button(
        "@zoom",
        "visible=@open tooltip=\"Zoom: wheel over the graph (around the pointer); click for 100 %\"",
    ));
    add("Text #problems @problems h=24 font=11 color=@problems_ink\n".into());
    Spec {
        document,
        widgets: vec![],
    }
}

impl Editor {
    /// The toolbar of the Graphs tab.
    pub(super) fn graph_bar(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        self.show_bar(ui, "graph_bar", bar_spec, |e, ui, panel| {
            e.graph_bar_frame(ui, panel, actions)
        });
    }

    fn graph_bar_frame(
        &mut self,
        ui: &mut Ui,
        panel: &mut Panel,
        actions: &mut Vec<Action>,
    ) -> anyhow::Result<()> {
        let subject = |graph: &GraphUi| {
            let mut key = Key::default();
            key.add((&graph.machine, &graph.selected, graph.builds));
            key.finish()
        };
        panel.about(subject(&self.graph));
        panel.begin(ui)?;
        for action in panel.take() {
            match action.name.as_str() {
                "machine" => self.graph_machine_menu(ui, panel),
                "new" => self.graph.naming ^= true,
                "create" => {
                    let id = panel.session().state_str("name").unwrap_or_default().trim();
                    if !id.is_empty() {
                        let id = id.to_owned();
                        panel.values().text("name", "");
                        self.graph.naming = false;
                        self.graph_create(id, actions);
                    }
                }
                "zoom" => {
                    if let Err(e) = self.run_command_with("graph.zoom", Some("reset")) {
                        self.set_error(format!("{e:#}"));
                    }
                }
                name => {
                    if let Some((_, _, view)) = VIEWS.iter().find(|(c, ..)| c.id == name) {
                        // What is edited in the one before is out of sight now.
                        self.graph_flush();
                        self.graph.view = *view;
                        self.graph.naming = false;
                        match view {
                            View::Machine => self.graph_set_doc(GraphDoc::Fsm),
                            View::Animator => self.graph_set_doc(GraphDoc::Animator),
                            View::Rules | View::Overview => {}
                        }
                    }
                    if let Some((_, _, command)) = TOOLS.iter().find(|(c, ..)| c.id == name) {
                        self.run_into(command, actions);
                    }
                }
            }
        }
        // What was picked can have changed the graph.
        self.graph_refresh();
        panel.end(ui, None, |panel| self.write_graph_bar(&mut panel.values()))?;
        panel.drew(subject(&self.graph));
        #[cfg(test)]
        for (key, id) in [
            ("graph:view:State machine", "machine_view"),
            ("graph:view:Animator", "animator_view"),
            ("graph:view:Rules", "rules_view"),
            ("graph:view:Overview", "overview"),
            ("graph:machine", "machine"),
            ("graph:new", "new"),
            ("graph:new:name", "name"),
            ("graph:new:create", "create"),
            ("graph:graph.add_state", "add_state"),
            ("graph:graph.set_initial", "set_initial"),
            ("graph:graph.delete", "delete"),
            ("graph:graph.frame", "frame"),
            ("graph:zoom", "zoom"),
        ] {
            self.rects
                .extend(panel.rect(id).map(|r| (key.to_owned(), r)));
        }
        Ok(())
    }

    fn write_graph_bar(&self, v: &mut Values) {
        let graph = &self.graph;
        for (control, _, view) in &VIEWS {
            control.on(v, graph.view == *view);
        }
        let open = matches!(graph.view, View::Machine | View::Animator);
        v.flag("open", open);
        v.flag("naming", open && graph.naming);
        let animator = graph.doc == GraphDoc::Animator;
        let none = ["(no machine)", "(no controller)"][usize::from(animator)];
        let machine = graph.machine.as_deref().filter(|m| !m.is_empty());
        v.text("machine", machine.unwrap_or(none));
        let [new, hint, acl] = if animator {
            ["New controller…", "controller id", "ACL: animctl ID create"]
        } else {
            ["New machine…", "machine id", "ACL: fsm ID create"]
        };
        v.text("new", new);
        v.text("hint", hint);
        v.text("acl", acl);
        for control in [&MACHINE, &NEW, &CREATE] {
            control.blocked(v, None);
        }
        for (control, _, command) in &TOOLS {
            control.blocked(v, self.command_blocked(command));
        }
        ZOOM.blocked(v, self.command_blocked("graph.zoom"));
        v.text("zoom", format_args!("{:.0}%", graph.zoom() * 100.0));
        match graph.problems.as_ref().map_or(0, |(_, p)| p.len()) {
            0 => {
                v.text("problems", "no graph problems");
                v.ink("problems_ink", MUTED);
            }
            n => {
                v.text("problems", format_args!("{n} problem(s) · see Problems"));
                v.ink("problems_ink", WARNING);
            }
        }
    }

    fn graph_machine_menu(&mut self, ui: &Ui, panel: &Panel) {
        let items = |e: &Editor| {
            let command = match e.graph.doc {
                GraphDoc::Fsm => "graph.open",
                GraphDoc::Animator => "graph.open_controller",
            };
            let item = |now: &str, m: &String| PanelItem {
                checked: m == now,
                ..PanelItem::new(m, BarRun::Command(command, Some(m.clone())))
            };
            let model = e.graph.model.iter();
            model
                .flat_map(|model| model.machines.iter().map(|m| item(&model.machine, m)))
                .collect()
        };
        self.panel_menu = panel.rect("machine").map(|r| PanelMenu {
            panel: "graph_bar",
            id: "graph_machine",
            at: r.left_bottom() + vec2(0.0, 2.0),
            items: Box::new(items),
        });
        ui.ctx().request_repaint();
    }

    /// Creates the machine or controller `id` and opens it.
    fn graph_create(&mut self, id: String, actions: &mut Vec<Action>) {
        if self.graph.doc == GraphDoc::Animator {
            actions.extend(self.anim_new_controller(&id));
            return;
        }
        let result = ops::fsm_create_machine(self.graph_world(), &self.registry, &id, None);
        if let Some(action) = self.graph_write(result) {
            actions.push(action);
            self.graph.machine = Some(id);
            self.graph_select(None);
        }
    }

    /// The canvas, in all of `ui`.
    pub(super) fn graph_canvas(&mut self, ui: &mut Ui) -> Asked {
        let mut asked = Asked::default();
        let cell = self.graph.canvas.clone();
        let spec = |_| canvas_spec(&cell);
        self.show_panel(ui, "graph", spec, |e, ui, panel| {
            let model = e.graph.model.take();
            let result = match &model {
                Some(model) => e.graph_canvas_frame(ui, panel, model, &mut asked),
                None => Ok(()),
            };
            e.graph.model = model;
            result
        });
        asked
    }

    fn graph_canvas_frame(
        &mut self,
        ui: &mut Ui,
        panel: &mut Panel,
        model: &Model,
        asked: &mut Asked,
    ) -> anyhow::Result<()> {
        let interactive = !self.dirty();
        panel.begin(ui)?;
        let picked = self.take_pick("graph");
        let graph = &mut self.graph;
        if let Some(label) = picked {
            let entry = graph.menu.drain(..).find(|(l, _)| *l == label);
            asked.menu = entry.map(|(_, menu)| menu);
        }
        let cell = graph.canvas.clone();
        let mut canvas = cell.get();
        canvas.inert = !interactive;
        let gestures = canvas.take(ui.input(|i| i.time), panel.holds());
        if interactive {
            let opened = graph.interact(model, gestures, asked);
            if let (Some(at), Some(place)) = (opened, panel.rect("canvas")) {
                self.panel_menu = Some(PanelMenu {
                    panel: "graph",
                    id: "graph",
                    at: place.min + at.to_vec2(),
                    items: Box::new(|e| e.graph.menu_items()),
                });
                ui.ctx().request_repaint();
            }
        } else {
            graph.let_go();
        }
        let tip = match graph.hit(model, canvas.pointer) {
            Hit::Node(i) => model.nodes[i].problem.as_deref(),
            _ => None,
        };
        drop(canvas);
        panel.end(ui, Some("canvas"), |panel| {
            let size = panel.size("canvas");
            graph.canvas_size = size;
            if size != Vec2::ZERO && std::mem::take(&mut graph.fit) {
                let bounds = graph.bounds(model);
                graph.frame_bounds(bounds, size);
            }
            panel.values().text("tip", tip.unwrap_or_default());
            if graph.paint(&mut cell.get(), model, graph.look, size, interactive) {
                panel.redraw();
            }
        })?;
        #[cfg(test)]
        cell.get().mark(panel.rect("canvas"), &mut self.rects);
        Ok(())
    }

    /// Does what the canvas asked for.
    pub(super) fn graph_asked(&mut self, ui: &Ui, asked: Asked, actions: &mut Vec<Action>) {
        // What it changes shows in the next frame.
        if asked.select.is_some() || asked.menu.is_some() {
            ui.ctx().request_repaint();
        }
        if let Some(sel) = asked.select {
            self.graph_select(sel);
        }
        if let Some((name, at)) = asked.moved {
            let machine = self.graph.machine.clone().unwrap_or_default();
            let (world, doc) = (self.graph_world(), self.graph.doc);
            let result = ops::graph_set_node(world, doc, &machine, &name, [at.x, at.y]);
            actions.extend(self.graph_write(result));
        }
        if let Some((from, to)) = asked.link {
            let when = None;
            if let Some(action) = self.graph_edit(FsmEdit::AddTransition { from, to, when }) {
                actions.push(action);
                let index = self.graph.model.as_ref().map_or(0, |m| m.transitions);
                self.graph_select(Some(Sel::Transition(index)));
            }
        }
        if let Some(at) = asked.add_at {
            actions.extend(self.graph_add_state(Some(at)));
        }
        match asked.menu {
            Some(Menu::Initial(s)) => actions.extend(self.graph_edit(FsmEdit::SetInitial(s))),
            Some(Menu::Rename(s)) => {
                self.graph_select(Some(Sel::State(s.clone())));
                self.graph.name = s;
                self.graph.rename = true;
            }
            Some(Menu::Delete(sel)) => actions.extend(self.graph_delete(sel)),
            Some(Menu::Raise(i)) if i > 0 => {
                let action = self.graph_edit(FsmEdit::MoveTransition(i, i - 1));
                if action.is_some() {
                    self.graph_select(Some(Sel::Transition(i - 1)));
                }
                actions.extend(action);
            }
            Some(Menu::AddState(at)) => actions.extend(self.graph_add_state(Some(at))),
            _ => {}
        }
    }

    /// The graph during Play in all of `ui`: to look at, at 100 % whatever the tab's zoom.
    pub(super) fn graph_overlay_canvas(&mut self, ui: &mut Ui, model: &Model) {
        let cell = self.graph.overlay.clone();
        let spec = |_| canvas_spec(&cell);
        self.show_panel(ui, "graph_overlay", spec, |e, ui, panel| {
            panel.begin(ui)?;
            let look = Look {
                zoom: 1.0,
                ..e.graph.look
            };
            cell.get().inert = true;
            panel.end(ui, Some("canvas"), |panel| {
                let size = panel.size("canvas");
                if (e.graph).paint(&mut cell.get(), model, look, size, false) {
                    panel.redraw();
                }
            })
        });
    }
}
