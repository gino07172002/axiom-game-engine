//! The tabs that are lists of text: Changes, Proposals, History, Scenarios, Problems and Agent
//! Protocol. Each is an Axiom UI panel with a virtual list, two of them with a second one beside
//! it. The lines are made when what they say changed, not per frame.
use super::bars::{hex, Values};
use super::canvas::Key;
use super::icons::Icon;
use super::panel::{Panel, Spec};
use super::parts::{control, Control};
use super::rows::{Cell, Row, Rows, RowsWidget, Text};
use super::theme::{self, ACCENT, MUTED, TEXT, WARNING};
use super::ui::truncate;
use super::{ghost::GhostSource, graph, Action, Dock, Draft, Editor};
use crate::ui_shell::{Color32, Ui};
use axiom_ui::PointerButton;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex, MutexGuard};

#[path = "overview.rs"]
mod overview;

const ROW: f32 = 22.0;

const APPROVE: Control = control!("approve");
const REBASE: Control = control!("rebase");
const REJECT: Control = control!("reject");
const GHOSTS: Control = control!("ghosts");
const MERGE: Control = control!("merge");
const CANCEL: Control = control!("cancel");
const VERIFY: Control = control!("verify");
const CLEAR: Control = control!("clear");
const DISCOVERY: Control = control!("discovery");
const QUERY: Control = control!("query");
const CONTEXT: Control = control!("context");
const LAST: Control = control!("last");

/// What a click on a line, or on its button, does.
#[derive(Clone, Debug, PartialEq)]
enum Run {
    Select(String),
    Proposal(i64),
    Revision(i64),
    Restore(i64),
    Scenario(String),
    Declare(String),
    /// Opens the graph of a problem: its path, machine and state.
    Graph(String, String, Option<String>),
    /// Opens or closes a heading of the overview.
    Fold(String),
}

#[derive(Default)]
struct Line {
    /// The same line has it in the next revision too.
    id: u64,
    cells: Vec<Cell>,
    tip: String,
    selected: bool,
    click: Option<Run>,
    button: Option<Run>,
}

impl Line {
    fn new(id: impl std::hash::Hash) -> Self {
        Self {
            id: Key::default().add(id).finish(),
            ..Default::default()
        }
    }

    fn text(mut self, text: impl Into<String>, color: Color32, size: f32, mono: bool) -> Self {
        self.cells.push(Cell::Text(Text {
            text: text.into(),
            color,
            size,
            mono,
            width: 0.0,
            cut: false,
        }));
        self
    }

    /// A click opens or closes what is below it.
    fn heading(title: &str, open: bool) -> Self {
        let icon = if open {
            Icon::ChevronDown
        } else {
            Icon::ChevronRight
        };
        let (size, tint) = (14.0, MUTED);
        let mut line = Self::new(title);
        line.cells.push(Cell::Icon { icon, size, tint });
        line.click = Some(Run::Fold(title.to_owned()));
        line.text(title, TEXT, 12.5, true).wide(None)
    }

    /// The last text keeps to `width`; without one it is cut short where the row ends.
    fn wide(mut self, width: Option<f32>) -> Self {
        if let Some(Cell::Text(text)) = self.cells.last_mut() {
            (text.width, text.cut) = (width.unwrap_or_default(), width.is_none());
        }
        self
    }

    fn tip(mut self, tip: &str) -> Self {
        if !self.tip.is_empty() {
            self.tip.push('\n');
        }
        self.tip.push_str(tip);
        self
    }

    /// At the right end.
    fn button(mut self, label: impl Into<String>, color: Color32, run: Option<Run>) -> Self {
        self.cells.push(Cell::Space);
        let color = if run.is_some() {
            color
        } else {
            MUTED.gamma_multiply(0.6)
        };
        self.cells.push(Cell::Button(label.into(), color));
        self.button = run;
        self
    }

    fn write(&self, row: &mut Row) {
        row.id(self.id).select(self.selected).tip(&self.tip);
        for cell in &self.cells {
            row.add(cell.clone());
        }
    }
}

fn hash(key: &mut Key, value: &Value) {
    match value {
        Value::Null => key.add(0u8),
        Value::Bool(b) => key.add(b),
        Value::Number(n) => key.add(n),
        Value::String(s) => key.add(s),
        Value::Array(list) => {
            key.add(list.len());
            list.iter().for_each(|v| hash(key, v));
            key
        }
        Value::Object(map) => {
            key.add(map.len());
            for (name, v) in map {
                key.add(name);
                hash(key, v);
            }
            key
        }
    };
}

/// One list and what it was made of.
#[derive(Default)]
struct List {
    key: u64,
    lines: Vec<Line>,
}

impl List {
    /// Has `make` make the lines anew if `key` is not the one they were made of.
    fn refresh(&mut self, key: &Key, make: impl FnOnce(&mut Vec<Line>)) -> bool {
        // 0: never made.
        let key = key.finish().max(1);
        let old = std::mem::replace(&mut self.key, key) != key;
        if old {
            self.lines.clear();
            make(&mut self.lines);
        }
        old
    }

    /// Writes the lines on screen. `true`: they are to be drawn anew.
    fn write(&self, rows: &mut Rows, height: f32) -> bool {
        rows.height = ROW;
        rows.fill(height, self.lines.len(), self.key, |at, row| {
            self.lines[at].write(row);
        })
    }

    /// What the clicks since the last frame do. Once the lines are up to date: a button can be
    /// blocked, or its line gone, since it was drawn.
    fn clicked(&self, rows: &mut Rows, out: &mut Vec<Run>) {
        let clicks = rows.clicks().filter(|c| c.button == PointerButton::Left);
        out.extend(clicks.filter_map(|click| {
            let line = self.lines.iter().find(|line| line.id == click.id)?;
            let run = if click.on_button()? {
                &line.button
            } else {
                &line.click
            };
            run.clone()
        }));
    }
}

/// What a tab keeps between frames.
#[derive(Default)]
struct View {
    main: List,
    side: List,
    /// The rows of the second list.
    side_rows: Arc<Mutex<Rows>>,
}

impl View {
    fn clicked(&self, panel: &Panel, out: &mut Vec<Run>) {
        self.main.clicked(&mut panel.rows(), out);
        self.side.clicked(&mut self.side_rows(), out);
    }

    fn side_rows(&self) -> MutexGuard<'_, Rows> {
        self.side_rows.lock().unwrap_or_else(|e| e.into_inner())
    }
}

#[derive(Default)]
pub(super) struct Lists {
    changes: View,
    proposals: View,
    history: View,
    scenarios: View,
    problems: View,
    agent: View,
    overview: View,
    folds: overview::Folds,
    /// Times lines were made (tests: not per frame).
    #[cfg(test)]
    pub builds: usize,
}

/// The document: `head` stands above the list, `side` above the one beside it.
fn spec(scale: f32, head: &str, side: Option<(&str, Arc<Mutex<Rows>>)>) -> Spec {
    let note = format!(
        "Text #note @note visible=@has_note wrap=true font=11 color={}\n",
        hex(MUTED)
    );
    let column = |by: &str, lines: String| -> String {
        lines.lines().map(|line| format!("{by}{line}\n")).collect()
    };
    let main = format!("{head}{note}Rows #rows fill\n");
    let mut document = "use Studio\n\nWindow #root \"\" tooltip_max_width=560:\n".to_owned();
    let Some((side, rows)) = side else {
        document += "  Column fill gap=6:\n";
        document += &column("    ", main);
        return Spec {
            document,
            widgets: vec![],
        };
    };
    document += "  Row fill gap=10:\n    Column fill gap=6:\n";
    document += &column("      ", main);
    document += "    Column fill gap=6:\n";
    document += &column("      ", format!("{side}Side #side_rows fill\n"));
    let widget = Arc::new(RowsWidget(rows.clone()));
    rows.lock().unwrap_or_else(|e| e.into_inner()).scale = scale;
    Spec {
        document,
        widgets: vec![("Side", widget)],
    }
}

fn bar(more: &str, buttons: &[String]) -> String {
    let mut bar = format!("WrapRow #bar gap=6 align=center{more}:\n");
    for button in buttons {
        bar += "  ";
        bar += button;
        if !button.ends_with('\n') {
            bar.push('\n');
        }
    }
    bar
}

fn note(v: &mut Values, note: Option<&str>) {
    v.flag("has_note", note.is_some());
    v.text("note", note.unwrap_or_default());
}

fn str_of<'a>(value: &'a Value, name: &str) -> &'a str {
    value[name].as_str().unwrap_or("")
}

fn first_line(text: &str) -> &str {
    text.lines().next().unwrap_or("")
}

impl Lists {
    fn view(&mut self, tab: Dock) -> Option<&mut View> {
        Some(match tab {
            Dock::Changes => &mut self.changes,
            Dock::Proposals => &mut self.proposals,
            Dock::History => &mut self.history,
            Dock::Scenarios => &mut self.scenarios,
            Dock::Problems => &mut self.problems,
            Dock::Agent => &mut self.agent,
            _ => return None,
        })
    }
}

impl Editor {
    pub(super) fn list_tab(&mut self, ui: &mut Ui, tab: Dock, actions: &mut Vec<Action>) {
        let mut runs = vec![];
        let Some(kept) = self.lists.view(tab) else {
            return;
        };
        // Out of the editor while the panel borrows both.
        let mut view = std::mem::take(kept);
        match tab {
            Dock::Changes => self.changes_tab(ui, &mut view),
            Dock::Proposals => self.proposals_tab(ui, &mut view, &mut runs, actions),
            Dock::History => self.history_tab(ui, &mut view, &mut runs),
            Dock::Scenarios => self.scenarios_tab(ui, &mut view, &mut runs, actions),
            Dock::Problems => self.problems_tab(ui, &mut view, &mut runs),
            _ => self.agent_tab(ui, &mut view),
        }
        if let Some(kept) = self.lists.view(tab) {
            *kept = view;
        }
        for run in runs {
            self.run_line(run, actions);
        }
    }

    fn run_line(&mut self, run: Run, actions: &mut Vec<Action>) {
        match run {
            Run::Select(id) => {
                self.try_select(Some(id));
                self.frame_selection = true;
            }
            // Focusing a proposal shows its ghosts in the Scene view.
            Run::Proposal(id) => self.run_arg("ghost.show", &format!("proposal:{id}"), actions),
            Run::Revision(rev) => {
                actions.push(Action::LoadDiff { rev });
                // The Scene view shows what this revision moved.
                self.run_arg("ghost.show", &format!("rev:{rev}"), actions);
            }
            Run::Fold(title) => {
                let folds = &mut self.lists.folds;
                if !folds.remove(&title) {
                    folds.insert(title);
                }
            }
            Run::Restore(rev) => actions.push(Action::RestoreTo { rev }),
            Run::Scenario(path) => actions.push(Action::RunScenario { path }),
            Run::Declare(name) => actions.extend(self.declare_event(&name)),
            Run::Graph(path, machine, state) => {
                // An agent naming a missing machine: select the agent instead.
                if let Some(entity) = super::entity_in_path(&path, &self.world) {
                    return self.run_line(Run::Select(entity), actions);
                }
                match self.graph_open(&machine) {
                    Ok(()) => self.graph_select(state.map(graph::Sel::State)),
                    Err(e) => self.problem(&e),
                }
            }
        }
    }

    pub(super) fn run_arg(&mut self, id: &str, arg: &str, actions: &mut Vec<Action>) {
        match self.run_command_with(id, Some(arg)) {
            Ok(more) => actions.extend(more),
            Err(e) => self.set_error(format!("{e:#}")),
        }
    }

    /// The end of the frame of a tab: `write` writes what is not a list. `side`: with the
    /// second list.
    fn end_list(
        &mut self,
        ui: &Ui,
        panel: &mut Panel,
        view: &View,
        side: bool,
        mut write: impl FnMut(&Self, &mut Values),
    ) -> anyhow::Result<()> {
        let list = if side { "side_rows" } else { "rows" };
        panel.end(ui, Some(list), |panel| {
            write(self, &mut panel.values());
            let height = panel.height("rows");
            let mut drawn = view.main.write(&mut panel.rows(), height);
            if side {
                let height = panel.height("side_rows");
                drawn |= view.side.write(&mut view.side_rows(), height);
            }
            if drawn {
                panel.redraw();
            }
        })?;
        #[cfg(test)]
        self.mark_list(panel, view, side);
        Ok(())
    }

    fn begin_list(ui: &mut Ui, panel: &mut Panel, view: &View) -> anyhow::Result<()> {
        panel.begin(ui)?;
        if !panel.holds() {
            // Also when the panel was hidden with a button down.
            panel.rows().release();
            view.side_rows().release();
        }
        Ok(())
    }

    fn changes_tab(&mut self, ui: &mut Ui, view: &mut View) {
        self.show_panel(
            ui,
            "changes",
            |scale| spec(scale, "", None),
            |e, ui, panel| {
                Self::begin_list(ui, panel, view)?;
                let made = view.main.refresh(Key::default().add(&e.changes), |lines| {
                    lines.extend(e.changes.iter().enumerate().map(|(at, change)| {
                        let line = Line::new((at, change)).text(change, TEXT, 12.0, true);
                        line.wide(None).tip(change)
                    }));
                });
                e.count_lists(made);
                view.clicked(panel, &mut vec![]);
                e.end_list(ui, panel, view, false, |e, v| {
                    let empty =
                        "Preview an inspector draft or commit an edit to see stable change paths.";
                    note(v, e.changes.is_empty().then_some(empty));
                })
            },
        );
    }

    /// What the world has of machines, story and rules, to read.
    pub(super) fn graph_overview(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        let mut view = std::mem::take(&mut self.lists.overview);
        let mut runs = vec![];
        self.show_panel(
            ui,
            "graph_overview",
            |scale| spec(scale, "", None),
            |e, ui, panel| {
                Self::begin_list(ui, panel, &view)?;
                // The clicks were on the lines as they still are.
                view.clicked(panel, &mut runs);
                for run in runs.drain(..) {
                    e.run_line(run, actions);
                }
                let mut key = Key::default();
                key.add((e.world_version, &e.lists.folds));
                let made = (view.main).refresh(&key, |lines| {
                    overview::lines(&e.world.resources, &e.lists.folds, lines);
                });
                e.count_lists(made);
                let empty = view.main.lines.is_empty();
                e.end_list(ui, panel, &view, false, |_, v| {
                    note(v, empty.then_some(overview::EMPTY));
                })
            },
        );
        self.lists.overview = view;
    }

    fn count_lists(&mut self, made: bool) {
        #[cfg(test)]
        {
            self.lists.builds += usize::from(made);
        }
        let _ = made;
    }

    /// The lines of a diff: what they say, and the paths, which select the object they name.
    fn diff_lines(&self, diff: &Value, says: &[String], lines: &mut Vec<Line>) {
        let changes = diff["changes"].as_array().into_iter().flatten();
        for (at, (change, says)) in changes.zip(says).enumerate() {
            if says.is_empty() {
                continue;
            }
            let path = change["path"].as_str().unwrap_or("?");
            let target = super::entity_in_path(path, &self.world);
            let mut line = Line::new((at, path, says)).text(says, TEXT, 11.5, true);
            line = line.wide(None).tip(says).tip(path);
            if let Some(target) = target {
                line = line.tip("Click to select");
                line.click = Some(Run::Select(target));
            }
            lines.push(line);
        }
    }

    fn proposals_tab(
        &mut self,
        ui: &mut Ui,
        view: &mut View,
        runs: &mut Vec<Run>,
        actions: &mut Vec<Action>,
    ) {
        let rows = view.side_rows.clone();
        let spec = |scale| {
            let buttons = [
                APPROVE.button(
                    "\"Approve\"",
                    "tooltip=\"Apply against the proposal's base revision\"",
                ),
                REBASE.button(
                    "\"Rebase & approve\"",
                    "tooltip=\"Re-validate against the current revision, then apply\"",
                ),
                REJECT.button("\"Reject\"", ""),
                GHOSTS.toggle(
                    "\"Ghosts\"",
                    "tooltip=\"Show where this proposal moves, adds and removes objects in the Scene view (preview only)\"",
                ),
                MERGE.button(
                    "\"Merge…\"",
                    "visible=@stale tooltip=\"Pick, field by field, the proposal's or the current value where both changed; approve as one revision\"",
                ),
            ];
            let mut side = bar(" visible=@some", &buttons);
            side += &format!(
                "Text #stale_text @stale_text visible=@stale hit wrap=true font=11 color={} tooltip=\"Rebase replays the same edits on the latest world;\\nMerge… lets you pick per field where both changed.\"\n",
                hex(WARNING)
            );
            spec(scale, "", Some((&side, rows)))
        };
        self.show_panel(ui, "proposals", spec, |e, ui, panel| {
            // The buttons are about the proposal that is shown.
            let subject = |e: &Self| Key::default().add(e.proposal_focus).finish();
            panel.about(subject(e));
            Self::begin_list(ui, panel, view)?;
            let clean = !e.dirty();
            if let Some(p) = e.focused_proposal().map(|at| &e.proposals[at]) {
                let id = p["id"].as_i64().unwrap_or(0);
                let current = p["base_rev"].as_i64().unwrap_or(0) == e.rev;
                let resolve = |approve, rebase| Action::ResolveProposal {
                    id,
                    approve,
                    rebase,
                    keep: None,
                    expected_rev: None,
                };
                for action in panel.take() {
                    match action.name.as_str() {
                        "approve" if clean && current => actions.push(resolve(true, false)),
                        "rebase" if clean => actions.push(resolve(true, true)),
                        "reject" => actions.push(resolve(false, false)),
                        "ghosts" => {
                            let show = if e.shows_ghosts(id) {
                                "off".to_owned()
                            } else {
                                format!("proposal:{id}")
                            };
                            e.run_arg("ghost.show", &show, actions);
                        }
                        "merge" if clean && !current => {
                            e.run_arg("merge.open", &format!("proposal:{id}"), actions);
                        }
                        _ => {}
                    }
                }
            }
            e.proposal_lists(view);
            view.clicked(panel, runs);
            e.end_list(ui, panel, view, true, |e, v| {
                let empty = "No pending proposals. Agents queue edits with `axiom acl --propose …` or {\"op\":\"propose\"}.";
                note(v, e.proposals.is_empty().then_some(empty));
                let focus = e.focused_proposal().map(|at| &e.proposals[at]);
                v.flag("some", focus.is_some());
                let base = focus.map_or(e.rev, |p| p["base_rev"].as_i64().unwrap_or(0));
                let draft = e.dirty().then_some("Apply or discard the edit in the Inspector first");
                let stale = base != e.rev;
                let old = "Its base revision is not the current one";
                APPROVE.blocked(v, draft.or(stale.then_some(old)));
                REBASE.blocked(v, draft);
                REJECT.ready(v, WARNING);
                MERGE.blocked(v, draft);
                let id = focus.and_then(|p| p["id"].as_i64());
                GHOSTS.on(v, id.is_some_and(|id| e.shows_ghosts(id)));
                v.flag("stale", stale);
                v.text("stale_text", format_args!("Base revision {base} is behind current {}: rebase, or merge field by field.", e.rev));
            })?;
            panel.drew(subject(e));
            Ok(())
        });
    }

    /// Where the proposal that is shown is among the proposals.
    fn focused_proposal(&self) -> Option<usize> {
        let id = self.proposal_focus?;
        (self.proposals.iter()).position(|p| p["id"].as_i64() == Some(id))
    }

    fn shows_ghosts(&self, proposal: i64) -> bool {
        self.prefs.ghosts && self.ghost.source == Some(GhostSource::Proposal(proposal))
    }

    fn proposal_lists(&mut self, view: &mut View) {
        let mut key = Key::default();
        key.add((self.rev, self.proposal_focus));
        for p in &self.proposals {
            for name in ["id", "base_rev", "note"] {
                hash(&mut key, &p[name]);
            }
            hash(&mut key, &p["diff"]["total_changes"]);
        }
        let mut made = view.main.refresh(&key, |lines| {
            for p in &self.proposals {
                let id = p["id"].as_i64().unwrap_or(0);
                let base = p["base_rev"].as_i64().unwrap_or(0);
                let mut line = Line::new(id);
                line = line.text(format!("#{id}"), theme::PREFAB, 12.0, true);
                let total = &p["diff"]["total_changes"];
                line = line.text(format!("rev {base}  {total} change(s)"), TEXT, 12.0, true);
                if base != self.rev {
                    line = line.text("stale base", WARNING, 11.0, false);
                }
                let says = str_of(p, "note");
                line = line.text(first_line(says), MUTED, 11.5, false).wide(None);
                line = line.tip(if says.is_empty() { "No note" } else { says });
                line.selected = self.proposal_focus == Some(id);
                line.click = Some(Run::Proposal(id));
                lines.push(line);
            }
        });
        let focus = self.focused_proposal();
        let mut key = Key::default();
        key.add((self.world_version, self.proposal_focus));
        key.add(focus.and_then(|at| self.proposal_lines.get(at)));
        made |= view.side.refresh(&key, |lines| {
            let Some(at) = focus else { return };
            let diff = &self.proposals[at]["diff"];
            let says = self.proposal_lines.get(at).map_or(&[][..], Vec::as_slice);
            self.diff_lines(diff, says, lines);
            if diff["truncated"] == true {
                let more = "… diff truncated to 64 changes";
                lines.push(Line::new("more").text(more, MUTED, 11.0, false));
            }
        });
        self.count_lists(made);
    }

    fn history_tab(&mut self, ui: &mut Ui, view: &mut View, runs: &mut Vec<Run>) {
        let rows = view.side_rows.clone();
        let spec = |scale| {
            let title = |id: &str, text: &str| {
                let muted = hex(MUTED);
                format!("Text #{id} {text} h=18 font=11 truncate=true color={muted}\n")
            };
            let head = title("title", "\"REVISIONS · newest first\"");
            let side = title("diff_title", "@diff_title");
            spec(scale, &head, Some((&side, rows)))
        };
        self.show_panel(ui, "history", spec, |e, ui, panel| {
            Self::begin_list(ui, panel, view)?;
            e.history_lists(view);
            view.clicked(panel, runs);
            e.end_list(ui, panel, view, true, |e, v| {
                note(v, None);
                match &e.history_diff {
                    None => v.text(
                        "diff_title",
                        "Select a revision to see its before → after changes.",
                    ),
                    Some((rev, diff)) => v.text(
                        "diff_title",
                        format_args!("{} → {rev} · {} change(s)", rev - 1, diff["total_changes"]),
                    ),
                }
            })
        });
    }

    fn history_lists(&mut self, view: &mut View) {
        let shown = self.history_diff.as_ref().map(|(rev, _)| *rev);
        let clean = !self.dirty();
        let mut key = Key::default();
        key.add((self.rev, shown, clean));
        for row in &self.history {
            for name in ["rev", "reason", "created_at", "proposal", "author"] {
                hash(&mut key, &row[name]);
            }
        }
        let mut made = view.main.refresh(&key, |lines| {
            for row in &self.history {
                let rev = row["rev"].as_i64().unwrap_or(0);
                let current = rev == self.rev;
                // Who made it: an approved proposal, an agent, the person, or the system
                // (initialize / migrations / older databases).
                let by = row["author"].as_str();
                let (tag, color, tip) = match (row["proposal"].as_i64(), by) {
                    (Some(p), by) => (
                        format!("#{p}"),
                        theme::PREFAB,
                        format!("Approved proposal #{p} (approved by {})", by.unwrap_or("?")),
                    ),
                    (None, Some("agent")) => (
                        "AI".into(),
                        WARNING,
                        "Committed by an agent (bridge, CLI or editor_command)".into(),
                    ),
                    (None, Some("human")) => (
                        "You".into(),
                        theme::SUCCESS,
                        "Committed in the editor".into(),
                    ),
                    (None, _) => (
                        "—".into(),
                        MUTED,
                        "No author recorded (initialize, migration or an older build)".into(),
                    ),
                };
                let reason = str_of(row, "reason");
                let time = str_of(row, "created_at").get(11..19).unwrap_or("");
                let mark = if current { "●" } else { "" };
                let mut line = Line::new(rev);
                line = line.text(tag, color, 11.0, false).wide(Some(34.0));
                line = line.text(mark, theme::SUCCESS, 11.0, false).wide(Some(8.0));
                line = line
                    .text(rev.to_string(), TEXT, 12.0, true)
                    .wide(Some(36.0));
                line = line.text(time, MUTED, 12.0, true).wide(Some(60.0));
                line = line.text(first_line(reason), TEXT, 12.0, false).wide(None);
                line = line.tip(reason).tip(&tip);
                if !current {
                    let run = clean.then_some(Run::Restore(rev));
                    line = line.button("Restore", TEXT, run);
                    line = line.tip(&if clean {
                        format!("Restore appends a revision restoring {rev}; history is kept")
                    } else {
                        "Restore: apply or discard the edit in the Inspector first".into()
                    });
                }
                line.selected = shown == Some(rev);
                line.click = (rev > 1).then_some(Run::Revision(rev));
                lines.push(line);
            }
        });
        let mut key = Key::default();
        key.add((self.world_version, shown, &self.history_lines));
        made |= view.side.refresh(&key, |lines| {
            let Some((_, diff)) = &self.history_diff else {
                return;
            };
            self.diff_lines(diff, &self.history_lines, lines);
            if diff["next_offset"].is_number() {
                let more = "… more changes; use `axiom acl -e \"diff A B\"`";
                lines.push(Line::new("more").text(more, MUTED, 11.0, false));
            }
        });
        self.count_lists(made);
    }

    fn scenarios_tab(
        &mut self,
        ui: &mut Ui,
        view: &mut View,
        runs: &mut Vec<Run>,
        actions: &mut Vec<Action>,
    ) {
        let spec = |scale| {
            let [card, fill] = [theme::SURFACE, theme::ACCENT_SOFT].map(hex);
            let head = [
                format!("Progress #progress text=@progress w=220 h=20 min=0 max=1 value=@done font=11 bg={card} bar_color={fill}"),
                format!("Text #job @job h=24 font=11 font_family=monospace color={}", hex(TEXT)),
                CANCEL.button("\"Cancel\"", "tooltip=\"Stop the scenario at its next tick\""),
            ];
            spec(scale, &bar(" visible=@running", &head), None)
        };
        self.show_panel(ui, "scenarios", spec, |e, ui, panel| {
            Self::begin_list(ui, panel, view)?;
            let cancel = panel.take().iter().any(|action| action.name == "cancel");
            if cancel && e.scenario_job.is_some() {
                actions.push(Action::CancelScenario);
            }
            e.scenario_list(&mut view.main);
            view.clicked(panel, runs);
            e.end_list(ui, panel, view, false, |e, v| {
                let empty = "No examples/*.scenario.json found in the working directory.";
                note(v, e.scenarios.is_empty().then_some(empty));
                CANCEL.blocked(v, None);
                v.flag("running", e.scenario_job.is_some());
                if let Some(job) = &e.scenario_job {
                    let (done, total) = job.progress();
                    v.number("done", done as f64 / total.max(1) as f64);
                    let seconds = job.elapsed().as_secs_f32();
                    v.text(
                        "progress",
                        format_args!("{done} / {total} ticks · {seconds:.1} s"),
                    );
                    v.text("job", &job.label);
                }
            })
        });
    }

    fn scenario_list(&mut self, list: &mut List) {
        let why = if self.scenario_job.is_some() {
            Some("a scenario is running")
        } else {
            (self.dirty()).then_some("apply or discard the edit in the Inspector first")
        };
        let mut key = Key::default();
        key.add((why, &self.scenarios));
        for (path, result) in &self.scenario_results {
            hash(key.add(path), result);
        }
        let made = list.refresh(&key, |lines| {
            for path in &self.scenarios {
                let result = self.scenario_results.get(path);
                let ok = result.map(|r| r["ok"] == true);
                let (badge, color) = match ok {
                    Some(true) => ("PASS", theme::SUCCESS),
                    Some(false) => ("FAIL", WARNING),
                    None => ("", MUTED),
                };
                let mut line = Line::new(path);
                line = line.text(badge, color, 12.0, true).wide(Some(34.0));
                line = line.text(path, TEXT, 12.0, true);
                if let Some((r, hash)) = result.and_then(|r| Some((r, r["state_hash"].as_str()?))) {
                    let says = format!("ticks {} · hash {hash}", r["ticks"]);
                    line = line.text(says, MUTED, 11.0, false).wide(None);
                }
                line = line.tip(path);
                line = line.tip(&match why {
                    None => "Run: headless, deterministic, against the current revision".into(),
                    Some(why) => format!("Run: {why}"),
                });
                let run = why.is_none().then(|| Run::Scenario(path.clone()));
                lines.push(line.button("Run", TEXT, run));
                let Some(result) = result else { continue };
                let mut under = |at: usize, says: String, color, mono| {
                    let line = Line::new((path, at)).text("", MUTED, 11.0, false);
                    let line = line.wide(Some(34.0)).text(&says, color, 11.0, mono);
                    lines.push(line.wide(None).tip(&says));
                };
                if ok == Some(true) {
                    let done = result["assertions"].as_array().into_iter().flatten();
                    for (at, a) in done.enumerate() {
                        let what = &a["assertion"];
                        let kind = what["kind"].as_str().unwrap_or("?");
                        let names = ["entity", "action", "name", "pointer", "id"];
                        let target = names.iter().find_map(|k| what[*k].as_str());
                        let actual = axiom_core::local::display_value(&a["actual"]);
                        let target = target.unwrap_or("");
                        under(at, format!("✓ {kind} {target} = {actual}"), TEXT, true);
                    }
                } else {
                    let error = result["error"].as_str().unwrap_or("failed");
                    for (at, says) in error.lines().enumerate() {
                        under(at, says.to_owned(), WARNING, false);
                    }
                }
            }
        });
        self.count_lists(made);
    }

    fn problems_tab(&mut self, ui: &mut Ui, view: &mut View, runs: &mut Vec<Run>) {
        let spec = |scale| {
            let buttons = [
                VERIFY.button("\"Verify world\"", ""),
                CLEAR.button("\"Clear\"", "visible=@some"),
            ];
            spec(scale, &bar("", &buttons), None)
        };
        self.show_panel(ui, "problems", spec, |e, ui, panel| {
            Self::begin_list(ui, panel, view)?;
            for action in panel.take() {
                match action.name.as_str() {
                    "verify" => {
                        if let Err(error) = e.start_verify() {
                            e.set_error(format!("{error:#}"));
                        }
                    }
                    "clear" => e.problems.clear(),
                    _ => {}
                }
            }
            e.problem_list(&mut view.main);
            view.clicked(panel, runs);
            e.end_list(ui, panel, view, false, |e, v| {
                let empty = "No problems. Failed edits and verification errors appear here with their paths.";
                note(v, e.problems.is_empty().then_some(empty));
                v.flag("some", !e.problems.is_empty());
                VERIFY.blocked(v, None);
                CLEAR.blocked(v, None);
            })
        });
    }

    fn problem_list(&mut self, list: &mut List) {
        // Resource, material and prefab drafts would be reset by the write of a declared event;
        // the object draft is applied with it.
        let asset_draft = self.dirty() && !self.draft.as_ref().is_some_and(Draft::dirty);
        let can_declare = self.saving == 0 && !asset_draft;
        let mut key = Key::default();
        key.add((can_declare, self.world_version));
        for p in &self.problems {
            for name in ["code", "path", "message"] {
                hash(&mut key, &p[name]);
            }
        }
        self.graph_checks();
        let checks = self.graph.rows.as_ref().map_or(&[][..], |(_, p)| p);
        for p in checks {
            key.add((p.code, &p.path, &p.machine, &p.state, &p.message));
        }
        let made = list.refresh(&key, |lines| {
            if !checks.is_empty() {
                let title = format!("STATE MACHINES · {} check(s)", checks.len());
                lines.push(Line::new("checks").text(title, MUTED, 11.0, false));
            }
            for (at, p) in checks.iter().enumerate().take(64) {
                let id = ("graph", at, p.code, &p.path);
                let open = Run::Graph(p.path.clone(), p.machine.clone(), p.state.clone());
                let line = problem_line(id, p.code, &p.path, &p.message);
                lines.push(line.button("Open graph", TEXT, Some(open)));
            }
            for (at, p) in self.problems.iter().enumerate() {
                let [code, path, message] = ["code", "path", "message"].map(|n| str_of(p, n));
                let code = if code.is_empty() { "error" } else { code };
                // New ones come first: counted from the end a problem keeps its place.
                let id = ("problem", self.problems.len() - at, code, path);
                let mut line = problem_line(id, code, path, message);
                if let Some(target) = super::entity_in_path(path, &self.world) {
                    line = line.tip(&format!("Click to select {target}"));
                    line.click = Some(Run::Select(target));
                }
                // Declare-on-use: an event typed into a field that behavior.program does not
                // declare yet (declared and applied with the Inspector draft).
                if let Some(name) = axiom_core::ops::undeclared_event(message) {
                    let run = can_declare.then(|| Run::Declare(name.to_owned()));
                    line = line.button(format!("Declare event {name}"), ACCENT, run);
                    line = line.tip("Declare: adds it to behavior.program (ACL: event declare NAME); a waiting Inspector draft is applied with it");
                }
                lines.push(line);
            }
        });
        self.count_lists(made);
    }

    fn agent_tab(&mut self, ui: &mut Ui, view: &mut View) {
        let spec = |scale| {
            let buttons = [
                DISCOVERY.button("\"Copy discovery\"", ""),
                QUERY.button("\"Copy scene query\"", ""),
                CONTEXT.button(
                    "\"Copy selection context\"",
                    "tooltip=\"Compact text of every selected object (effective components) to paste into an AI conversation\"",
                ),
                LAST.button("\"Copy last request\"", "visible=@has_last"),
            ];
            spec(scale, &bar("", &buttons), None)
        };
        self.show_panel(ui, "agent", spec, |e, ui, panel| {
            Self::begin_list(ui, panel, view)?;
            for action in panel.take() {
                let text = match action.name.as_str() {
                    "discovery" => r#"{"op":"discover","topic":"editor"}"#.to_owned(),
                    "query" => {
                        json!({"op":"scene_tree","query":{"scene":e.scene,"limit":32}}).to_string()
                    }
                    "context" if e.selected.is_some() => {
                        let count = e.selection().len();
                        e.status = format!("Copied context for {count} object(s)");
                        e.context_text()
                    }
                    "last" => match &e.last_request {
                        Some(request) => serde_json::to_string_pretty(request)?,
                        None => continue,
                    },
                    _ => continue,
                };
                ui.ctx().copy_text(text);
            }
            let mut key = Key::default();
            key.add((e.rev, e.world_version, &e.selected, &e.extra));
            let made = view.main.refresh(&key, |lines| {
                if e.selected.is_none() {
                    return;
                }
                for (at, says) in e.context_text().lines().enumerate() {
                    let line = Line::new((at, says)).text(says, TEXT, 11.5, true);
                    // A whole component can be in it.
                    lines.push(line.wide(None).tip(&truncate(says, 1200)));
                }
            });
            e.count_lists(made);
            view.clicked(panel, &mut vec![]);
            e.end_list(ui, panel, view, false, |e, v| {
                v.flag("has_note", true);
                let says = "Stable IDs · expected revision · local diffs · durable execute receipts";
                match e.last_bytes {
                    None => v.text("note", says),
                    Some((request, response)) => v.text("note", format_args!("{says}\nLast request {request} B → response {response} B (bytes, not tokens)")),
                }
                DISCOVERY.blocked(v, None);
                QUERY.blocked(v, None);
                CONTEXT.blocked(v, e.selected.is_none().then_some("Nothing is selected"));
                v.flag("has_last", e.last_request.is_some());
                LAST.blocked(v, None);
            })
        });
    }

    /// `row:N` and `button:N` of the list `NAME` go by what they do.
    #[cfg(test)]
    fn mark_list(&mut self, panel: &Panel, view: &View, side: bool) {
        for id in ["merge", "ghosts"] {
            let id_of = self.proposal_focus.unwrap_or_default();
            let rect = panel.rect(id).filter(|_| side);
            (self.rects).extend(rect.map(|r| (format!("proposal:{id}:{id_of}"), r)));
        }
        for id in ["approve", "rebase", "reject", "verify", "clear", "cancel"] {
            (self.rects).extend(panel.rect(id).map(|r| (format!("list:{id}"), r)));
        }
        for id in ["discovery", "query", "context", "last"] {
            (self.rects).extend(panel.rect(id).map(|r| (format!("agent:{id}"), r)));
        }
        let mut graphs = 0;
        let mut name = |run: &Run| match run {
            Run::Select(id) => format!("line:{id}"),
            Run::Proposal(id) => format!("proposal:{id}"),
            Run::Revision(rev) => format!("history:{rev}"),
            Run::Restore(rev) => format!("history:restore:{rev}"),
            Run::Scenario(path) => format!("scenario:{path}"),
            Run::Declare(name) => format!("problem:declare:{name}"),
            Run::Graph(..) => {
                graphs += 1;
                format!("problem:graph:{}", graphs - 1)
            }
            Run::Fold(title) => format!("overview:{title}"),
        };
        for (at, line) in view.main.lines.iter().enumerate() {
            let click = line.click.as_ref().map(&mut name);
            let button = line.button.as_ref().map(&mut name);
            let row = |r| panel.rows().place(r, at);
            let on = |r| panel.rows().button(r, at);
            for (key, place) in [
                (click, panel.place_of("rows", row)),
                (button, panel.place_of("rows", on)),
            ] {
                self.rects.extend(key.zip(place));
            }
        }
        for (at, line) in view.side.lines.iter().enumerate().filter(|_| side) {
            let place = panel.place_of("side_rows", |r| view.side_rows().place(r, at));
            let key = line.click.as_ref().map(&mut name);
            self.rects.extend(key.zip(place));
        }
    }
}

fn problem_line(id: impl std::hash::Hash, code: &str, path: &str, message: &str) -> Line {
    let mut line = Line::new(id).text(code, WARNING, 12.0, true);
    if !path.is_empty() {
        line = line.text(path, TEXT, 11.5, true);
    }
    let line = line.text(first_line(message), TEXT, 12.5, false);
    line.wide(None).tip(path).tip(message)
}

#[cfg(test)]
impl Lists {
    /// What the lines of the first list of `tab` say.
    pub(super) fn lines(&self, tab: &str) -> Vec<String> {
        let view = match tab {
            "changes" => &self.changes,
            "proposals" => &self.proposals,
            "history" => &self.history,
            "scenarios" => &self.scenarios,
            "overview" => &self.overview,
            "problems" => &self.problems,
            _ => &self.agent,
        };
        let says = |cell: &Cell| match cell {
            Cell::Text(text) => Some(text.text.clone()),
            Cell::Button(text, _) => Some(text.clone()),
            _ => None,
        };
        let line = |line: &Line| line.cells.iter().filter_map(says).collect::<Vec<_>>();
        let lines = view.main.lines.iter().map(line);
        lines.map(|says| says.join("|")).collect()
    }
}
