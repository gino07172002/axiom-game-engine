//! Field-wise conflict merge (`ops::merge`): a stale Inspector draft or a stale proposal
//! against the newer revision. Each conflicting field is picked mine / theirs, then the
//! merge commits as one revision (a proposal through `resolve_proposal {keep}`, a draft as
//! one apply). Preparing and building the merge run on background jobs.
use super::bars::hex;
use super::canvas::Key;
use super::panel::{Panel, Spec};
use super::parts::{control, Control, BUTTON};
use super::rows::{Cell, Text, GAP};
use super::window::{At, Window};
use super::{theme, Action, Editor};
use crate::jobs::{Job, Outcome};
use crate::ui_shell;
use crate::ui_shell::{Color32, Ui};
use axiom_core::{ops, Edit, Request, Store, World};
use axiom_ui::PointerButton;
use serde_json::{json, Value};
use std::{collections::BTreeSet, sync::Arc, time::Duration};

const MERGE_TIMEOUT: Duration = Duration::from_secs(30);
const WIDTH: f32 = 720.0;
const ROW: f32 = 24.0;
const LIST_HEIGHT: f32 = 320.0;

const CLOSE: Control = control!("close");
const CANCEL: Control = control!("cancel");
const ALL_MINE: Control = control!("all_mine");
const ALL_THEIRS: Control = control!("all_theirs");

fn spec(_scale: f32) -> Spec {
    let [muted, error, text] = [theme::MUTED, theme::ERROR, theme::TEXT].map(hex);
    let line = |value: &str, shown: &str, ink: &str, size: f32| {
        format!("Text {value} visible=@{shown} pad=0 wrap=true font={size} color={ink}")
    };
    let mut document =
        "use Studio\n\nWindow #root \"\":\n  Column #bar w=@width gap=6 pad=0:\n".to_owned();
    for part in [
        line("@error", "has_error", &error, 12.5),
        line("\"Listing conflicting fields…\"", "preparing", &text, 12.5),
        CLOSE.button("\"Close\"", "visible=@unlisted"),
        line("@facts", "listed", &muted, 11.0),
        line(
            "\"No field was changed on both sides: committing merges everything.\"",
            "clean",
            &text,
            12.5,
        ),
        format!("Row #head gap=0 h=20 align=center visible=@some:\n      Text \"FIELD\" w=@field_w font=11 weight=600 color={muted}\n      Text \"BASE\" w=@value_w font=11 weight=600 color={muted}\n      Text @mine w=@value_w font=11 weight=600 color={muted}\n      Text @theirs w=@value_w font=11 weight=600 color={muted}"),
        "Rows #rows h=@list_h visible=@some".into(),
        format!(
            "Row gap=6 align=center visible=@listed:\n      {}      {}      {}      Button #commit \"Commit merge\" {BUTTON} bg={} color=#ffffff disabled=@commit_off tooltip=\"One revision: unconflicting changes from both sides plus your picks\" -> commit\n      Text \"Committing…\" visible=@committing h=24 font=12.5 color={muted}",
            ALL_MINE.button("@all_mine", ""),
            ALL_THEIRS.button("@all_theirs", ""),
            CANCEL.button("\"Cancel\"", ""),
            hex(theme::ACCENT),
        ),
    ] {
        document += "    ";
        document += part.trim_end();
        document.push('\n');
    }
    Spec {
        document,
        widgets: vec![],
    }
}

/// How wide the columns of a list are: the field, and each of the three values.
#[derive(Clone, Copy)]
struct Columns {
    field: f32,
    value: f32,
}

impl Columns {
    fn of(width: f32) -> Self {
        // The scroll bar has its place too.
        let width = (width - 12.0).max(4.0);
        let field = (width * 0.34).floor();
        let value = ((width - field) / 3.0).floor();
        Self { field, value }
    }

    /// The side whose value is at `x`: `true` is theirs.
    fn side(&self, x: f32) -> Option<bool> {
        let at = ((x - self.field) / self.value).floor();
        match at {
            1.0 => Some(false),
            2.0 => Some(true),
            _ => None,
        }
    }
}

fn short(value: &Option<Value>) -> String {
    match value {
        None => "(none)".to_owned(),
        Some(value) => axiom_core::local::display_value(value).to_string(),
    }
}

fn id_of(path: &str) -> u64 {
    Key::default().add(path).finish()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MergeSource {
    /// A pending proposal (mine = the proposal, theirs = the current revision).
    Proposal(i64),
    /// The stale Inspector draft (mine = the draft, theirs = the current revision).
    Draft,
}

impl MergeSource {
    fn name(self) -> String {
        match self {
            Self::Proposal(id) => format!("proposal:{id}"),
            Self::Draft => "draft".into(),
        }
    }
}

/// A prepared merge: the conflicts, and (for a draft) the three worlds the commit merges.
pub(crate) struct Prepared {
    pub view: ops::MergeView,
    pub base_rev: i64,
    /// The revision "theirs" is (the commit expects it).
    pub rev: i64,
    worlds: Option<[Arc<World>; 3]>,
    /// Draft merges: the draft's edit batch the conflicts were listed for (edited since =
    /// list again).
    draft: Option<String>,
}

#[derive(Default)]
pub(crate) struct MergeState {
    pub source: Option<MergeSource>,
    pub job: Option<Job<anyhow::Result<Prepared>>>,
    pub prepared: Option<Prepared>,
    /// The lists there were in this editor, this one included: a new one has no picks.
    listed: u64,
    /// Conflict paths picked "theirs" (the rest take mine).
    pub theirs: BTreeSet<String>,
    /// Building a draft merge's edit batch.
    pub commit: Option<Job<anyhow::Result<Vec<Edit>>>>,
    /// The built merge, emitted as a write on the next drawn frame.
    pub write: Option<Action>,
    pub error: Option<String>,
    /// The running draft-merge commit was asked for by an agent (`editor_view`): its write
    /// is the agent's, even though it is emitted on a later frame (R8 N1).
    pub by_agent: bool,
}

impl MergeState {
    fn state(&self) -> &'static str {
        match () {
            _ if self.source.is_none() => "closed",
            _ if self.commit.is_some() || self.write.is_some() => "committing",
            _ if self.job.is_some() => "preparing",
            _ if self.prepared.is_some() => "ready",
            _ => "error",
        }
    }
}

/// A conflict path as people read it: `/entities/@a~1b/components/C/F` -> `a/b · C/F`.
fn field_label(path: &str) -> String {
    let unescape = |s: &str| s.replace("~1", "/").replace("~0", "~");
    match path.strip_prefix("/entities/@") {
        Some(rest) => match rest.split_once("/components/") {
            Some((id, field)) => format!("{} · {}", unescape(id), unescape(field)),
            None => match rest.split_once('/') {
                Some((id, field)) => format!("{} · {}", unescape(id), unescape(field)),
                None => unescape(rest),
            },
        },
        None => unescape(path),
    }
}

/// (mine, theirs) column titles.
fn sides(source: MergeSource) -> (&'static str, &'static str) {
    match source {
        MergeSource::Proposal(_) => ("Proposal", "Current"),
        MergeSource::Draft => ("Mine", "Theirs"),
    }
}

impl Editor {
    /// Why a merge command cannot run now.
    pub(crate) fn merge_blocked(&self, id: &str) -> Option<&'static str> {
        let m = &self.merge;
        match id {
            "merge.pick" | "merge.commit" if m.prepared.is_none() => {
                Some("no prepared merge (merge.open proposal:N or draft first)")
            }
            "merge.commit" if m.commit.is_some() || m.write.is_some() => {
                Some("the merge is being committed")
            }
            // While edits save, the editor shows their optimistic world, not a revision: the
            // conflicts would be listed against the wrong "theirs".
            "merge.open" | "merge.commit" if self.saving > 0 => {
                Some("wait for the queued edits to save")
            }
            "merge.cancel" if m.source.is_none() => Some("no merge open"),
            _ => None,
        }
    }

    pub(crate) fn merge_command(
        &mut self,
        id: &str,
        arg: Option<&str>,
    ) -> anyhow::Result<Vec<Action>> {
        match id {
            "merge.open" => {
                let Some(arg) = arg else {
                    self.show_dock(super::Dock::Proposals);
                    return Ok(vec![]);
                };
                self.close_merge();
                if arg.trim() == "draft" {
                    self.prepare_draft_merge()?;
                    return Ok(vec![]);
                }
                let id: i64 = arg
                    .trim()
                    .strip_prefix("proposal:")
                    .map(|n| n.trim_start_matches('#'))
                    .and_then(|n| n.parse().ok())
                    .ok_or_else(|| anyhow::anyhow!("merge.open takes proposal:N or draft"))?;
                self.merge.source = Some(MergeSource::Proposal(id));
                Ok(vec![Action::PrepareMerge { proposal: id }])
            }
            "merge.pick" => {
                let arg =
                    arg.ok_or_else(|| anyhow::anyhow!("merge.pick takes PATH=mine|theirs"))?;
                let (path, side) = arg
                    .rsplit_once('=')
                    .ok_or_else(|| anyhow::anyhow!("merge.pick takes PATH=mine|theirs"))?;
                let theirs = match side.trim() {
                    "theirs" | "current" => true,
                    "mine" | "proposal" => false,
                    other => anyhow::bail!("pick mine or theirs, not {other:?}"),
                };
                let paths: Vec<String> = {
                    let conflicts = &self.merge.prepared.as_ref().unwrap().view.conflicts;
                    if path.trim() == "all" {
                        conflicts.iter().map(|c| c.path.clone()).collect()
                    } else {
                        let path = path.trim();
                        anyhow::ensure!(
                            conflicts.iter().any(|c| c.path == path),
                            "{path} is not a conflicting field"
                        );
                        vec![path.to_owned()]
                    }
                };
                for path in paths {
                    if theirs {
                        self.merge.theirs.insert(path);
                    } else {
                        self.merge.theirs.remove(&path);
                    }
                }
                Ok(vec![])
            }
            "merge.commit" => self.commit_merge(),
            "merge.cancel" => {
                self.close_merge();
                Ok(vec![])
            }
            _ => anyhow::bail!("unknown merge command {id}"),
        }
    }

    pub(crate) fn close_merge(&mut self) {
        let m = std::mem::take(&mut self.merge);
        self.merge.listed = m.listed;
        if let Some(job) = m.job {
            job.detach();
        }
        if let Some(job) = m.commit {
            job.detach();
        }
    }

    /// Mine = the base revision of the stale draft with the draft's edits; theirs = now.
    fn prepare_draft_merge(&mut self) -> anyhow::Result<()> {
        let (base_rev, base, edits, fingerprint) = self.draft_merge_edits()?;
        let (theirs, rev, registry) = (self.world.clone(), self.rev, self.registry.clone());
        self.merge.source = Some(MergeSource::Draft);
        self.merge.job = Some(Job::spawn("merge", "draft", MERGE_TIMEOUT, move |_| {
            let mine = Arc::new(ops::apply_edits(&base, &edits, &registry)?);
            let view = ops::merge_view(&base, &mine, &theirs);
            Ok(Prepared {
                view,
                base_rev,
                rev,
                worlds: Some([base, mine, theirs]),
                draft: Some(fingerprint),
            })
        })?);
        Ok(())
    }

    /// The stale draft's base revision and its edit batch on that revision (+ the batch as
    /// JSON, to notice later edits of the draft).
    #[allow(clippy::type_complexity)]
    fn draft_merge_edits(&self) -> anyhow::Result<(i64, Arc<World>, Vec<Edit>, String)> {
        let (base_rev, base) = self.merge_base.clone().ok_or_else(|| {
            anyhow::anyhow!("no stale Inspector draft to merge (it is up to date or was reloaded)")
        })?;
        let draft = self
            .draft
            .as_ref()
            .filter(|d| d.dirty() && d.rev == base_rev)
            .ok_or_else(|| anyhow::anyhow!("no stale Inspector draft to merge"))?;
        let edits = super::inspector_edits(&base, &self.registry, draft, &self.extra)?;
        let fingerprint = serde_json::to_string(&edits)?;
        Ok((base_rev, base, edits, fingerprint))
    }

    /// The prepared merge no longer matches the editor: a newer revision arrived, edits are
    /// saving, or (draft) the draft was edited after its conflicts were listed.
    fn merge_outdated(&self) -> bool {
        let Some(p) = self.merge.prepared.as_ref() else {
            return true;
        };
        p.rev != self.rev
            || self.saving > 0
            || p.draft.as_ref().is_some_and(|listed| {
                self.draft_merge_edits()
                    .map_or(true, |(.., now)| &now != listed)
            })
    }

    /// Lists the conflicts again (the merge window stays open meanwhile).
    fn relist_merge(&mut self) -> anyhow::Result<Vec<Action>> {
        let source = self.merge.source;
        self.close_merge();
        self.set_error(
            "The world or the draft changed; conflicts listed again. Review and commit.",
        );
        match source {
            Some(MergeSource::Draft) => {
                self.prepare_draft_merge()?;
                Ok(vec![])
            }
            Some(MergeSource::Proposal(id)) => {
                self.merge.source = source;
                Ok(vec![Action::PrepareMerge { proposal: id }])
            }
            None => Ok(vec![]),
        }
    }

    fn commit_merge(&mut self) -> anyhow::Result<Vec<Action>> {
        if self.merge_outdated() {
            return self.relist_merge();
        }
        let prepared = self.merge.prepared.as_ref().unwrap();
        let keep: Vec<String> = self.merge.theirs.iter().cloned().collect();
        let prepared_rev = prepared.rev;
        match self.merge.source {
            Some(MergeSource::Proposal(id)) => {
                self.close_merge();
                Ok(vec![Action::ResolveProposal {
                    id,
                    approve: true,
                    rebase: false,
                    keep: Some(keep),
                    expected_rev: Some(prepared_rev),
                }])
            }
            Some(MergeSource::Draft) => {
                let [base, mine, theirs] = prepared.worlds.clone().unwrap();
                // `remote_command` marks an agent's commit once this returns.
                self.merge.by_agent = false;
                self.merge.commit = Some(Job::spawn(
                    "merge",
                    "draft commit",
                    MERGE_TIMEOUT,
                    move |_| ops::merge(&base, &mine, &theirs, &keep),
                )?);
                Ok(vec![])
            }
            None => Ok(vec![]),
        }
    }

    /// Once per frame (from `poll_jobs`).
    pub(crate) fn poll_merge(&mut self) {
        let failed = |stop: crate::jobs::Stop| format!("merge job {}", stop.name());
        if let Some(job) = &mut self.merge.job {
            if let Some(outcome) = job.poll() {
                self.merge.job = None;
                match outcome {
                    Outcome::Done {
                        value: Ok(prepared),
                        stop: None,
                    } => {
                        self.merge.theirs.clear();
                        self.merge.error = None;
                        self.merge.listed += 1;
                        self.merge.prepared = Some(prepared);
                    }
                    Outcome::Done { value: Err(e), .. } => {
                        self.merge.error = Some(format!("{e:#}"))
                    }
                    Outcome::Done { stop: Some(s), .. } | Outcome::Abandoned { stop: s } => {
                        self.merge.error = Some(failed(s))
                    }
                }
            }
        }
        if let Some(job) = &mut self.merge.commit {
            if let Some(outcome) = job.poll() {
                self.merge.commit = None;
                let rev = self.merge.prepared.as_ref().map_or(self.rev, |p| p.rev);
                match outcome {
                    Outcome::Done {
                        value: Ok(edits),
                        stop: None,
                    } if edits.is_empty() => {
                        if self.merge_outdated() {
                            // Computed before the world or the draft moved on: the draft stays.
                            if let Err(e) = self.relist_merge() {
                                self.set_error(format!("{e:#}"));
                            }
                        } else {
                            // Another writer may have committed since the last poll: the
                            // host confirms the database revision first (R8 F2).
                            self.merge.write = Some(Action::EmptyMerge { rev });
                        }
                    }
                    Outcome::Done {
                        value: Ok(edits),
                        stop: None,
                    } => {
                        self.merge.write = Some(Action::Write {
                            request: Request::Apply {
                                expected_rev: Some(rev),
                                edits,
                            },
                            select: None,
                        });
                    }
                    Outcome::Done { value: Err(e), .. } => {
                        self.merge.error = Some(format!("{e:#}"))
                    }
                    Outcome::Done { stop: Some(s), .. } | Outcome::Abandoned { stop: s } => {
                        self.merge.error = Some(failed(s))
                    }
                }
            }
        }
    }

    /// The merge built in the background, as this frame's write (then the merge closes).
    pub(crate) fn take_merge_write(&mut self, actions: &mut Vec<Action>) {
        if self.merge.write.is_some() && self.merge_outdated() {
            // Built while the world or the draft moved on: never commit it over that.
            self.merge.write = None;
            match self.relist_merge() {
                Ok(more) => actions.extend(more),
                Err(e) => self.set_error(format!("{e:#}")),
            }
            return;
        }
        if let Some(Action::EmptyMerge { rev }) = self.merge.write {
            // Nothing to write: the draft is dropped once the host confirms `rev`.
            self.merge.write = None;
            actions.push(Action::EmptyMerge { rev });
            return;
        }
        if let Some(write) = self.merge.write.take() {
            // The stale draft is kept until the merge commits: a refused merge brings it
            // back with its base, ready to merge again.
            if let (
                Some(draft),
                Some((_, base)),
                Action::Write {
                    request: Request::Apply { edits, .. },
                    ..
                },
            ) = (self.draft.clone(), self.merge_base.clone(), &write)
            {
                self.track_submitted(draft, base, edits);
            }
            actions.push(if self.merge.by_agent {
                Action::ByAgent(Box::new(write))
            } else {
                write
            });
            self.close_merge();
            // The stale draft is replaced by the merge (also when the live Inspector would
            // otherwise keep a dirty draft across the commit).
            self.reset_draft();
            self.notice("Merged draft committed as one revision");
        }
    }

    /// Host side of `Action::EmptyMerge`: the database is at `latest`. The stale draft is
    /// dropped only when nothing moved since the merge was built against `rev`; otherwise
    /// it stays, and Commit lists the conflicts again once the newer revision is shown.
    pub(crate) fn confirm_empty_merge(&mut self, rev: i64, latest: i64) {
        if self.merge.source != Some(MergeSource::Draft) {
            return;
        }
        if self.merge_outdated() {
            if let Err(e) = self.relist_merge() {
                self.set_error(format!("{e:#}"));
            }
        } else if latest == rev {
            self.close_merge();
            self.reset_draft();
            self.notice("Merged: the newer revision already has every change");
        } else {
            self.merge.error = Some(format!(
                "Revision {latest} was committed while merging; your draft is kept. Commit lists the conflicts against it again."
            ));
            self.set_error(format!(
                "Merge not finished: revision {latest} arrived; the draft is kept"
            ));
        }
    }

    pub(crate) fn merge_jobs_observation(&self) -> impl Iterator<Item = Value> + '_ {
        self.merge
            .job
            .iter()
            .map(|j| j.observation())
            .chain(self.merge.commit.iter().map(|j| j.observation()))
            .chain(self.ghost.job.iter().map(|(_, j)| j.observation()))
    }

    pub(crate) fn merge_observation(&self) -> Value {
        let m = &self.merge;
        let prepared = m.prepared.as_ref();
        json!({
            "source":m.source.map(MergeSource::name),
            "state":m.state(),
            "base_rev":prepared.map(|p| p.base_rev),
            "rev":prepared.map(|p| p.rev),
            "conflicts":prepared.map(|p| p.view.conflicts.iter().map(|c| json!({"path":c.path,"pick":if m.theirs.contains(&c.path) {"theirs"} else {"mine"}})).collect::<Vec<_>>()),
            "mine_only":prepared.map(|p| p.view.mine_only),
            "theirs_only":prepared.map(|p| p.view.theirs_only),
            "error":m.error,
        })
    }

    /// The merge window (open while a merge is).
    pub(crate) fn merge_window(&mut self, ctx: &ui_shell::Context, actions: &mut Vec<Action>) {
        self.take_merge_write(actions);
        let Some(source) = self.merge.source else {
            return;
        };
        let mut runs: Vec<(&'static str, Option<String>)> = vec![];
        let title = match source {
            MergeSource::Proposal(id) => format!("Merge proposal #{id}"),
            MergeSource::Draft => "Merge Inspector draft".to_owned(),
        };
        let width = WIDTH.min(ctx.screen_rect().width() - 40.0);
        let window = Window {
            name: "merge.window",
            title: &title,
            size: ui_shell::vec2(width, self.panels.bar_height("merge")),
            at: At::Centre,
            ..Default::default()
        };
        self.show_window(ctx, window, |e, ui| {
            e.show_bar(ui, "merge", spec, |e, ui, panel| {
                e.merge_frame(ui, panel, source, &mut runs)
            });
        });
        for (id, arg) in runs {
            match self.run_command_with(id, arg.as_deref()) {
                Ok(more) => actions.extend(more),
                Err(e) => self.set_error(format!("{e:#}")),
            }
        }
    }

    fn merge_frame(
        &mut self,
        ui: &mut Ui,
        panel: &mut Panel,
        source: MergeSource,
        runs: &mut Vec<(&'static str, Option<String>)>,
    ) -> anyhow::Result<()> {
        // A button is for the list it was pressed on.
        let subject = Key::default()
            .add((source.name(), self.merge.listed))
            .finish();
        panel.about(subject);
        panel.begin(ui)?;
        let conflicts = self.merge.prepared.as_ref().map(|p| &p.view.conflicts[..]);
        let columns = Columns::of(panel.size("rows").x);
        {
            let mut rows = panel.rows();
            if !panel.holds() {
                rows.release();
            }
            // Rows of a list before this one, which are still shown, are not for this one.
            let ours = rows.shape == self.merge.shape(&columns);
            for click in rows
                .clicks()
                .filter(|c| ours && c.button == PointerButton::Left)
            {
                let side = click.part(|x, _| columns.side(x)).flatten();
                let mut found = conflicts.unwrap_or_default().iter();
                let found = found.find(|c| id_of(&c.path) == click.id);
                if let (Some(theirs), Some(c)) = (side, found) {
                    let side = if theirs { "theirs" } else { "mine" };
                    runs.push(("merge.pick", Some(format!("{}={side}", c.path))));
                }
            }
        }
        let mut given = panel.take_late(&["cancel", "close"]);
        given.extend(panel.take());
        for action in given {
            runs.push(match action.name.as_str() {
                "cancel" | "close" => ("merge.cancel", None),
                "all_mine" => ("merge.pick", Some("all=mine".into())),
                "all_theirs" => ("merge.pick", Some("all=theirs".into())),
                "commit" if self.merge.state() == "ready" => ("merge.commit", None),
                _ => continue,
            });
        }
        let (mine, theirs) = sides(source);
        let merge = &self.merge;
        let width = ui.max_rect().width();
        panel.end(ui, Some("rows"), |panel| {
            panel.values().length("width", width);
            merge.write(panel, [mine, theirs]);
        })?;
        panel.drew(subject);
        #[cfg(test)]
        {
            self.rects.retain(|key, _| !key.starts_with("merge:"));
            for id in ["commit", "cancel", "close", "all_mine", "all_theirs"] {
                let rect = panel.rect(id).map(|r| (format!("merge:{id}"), r));
                self.rects.extend(rect);
            }
            let columns = Columns::of(panel.size("rows").x);
            let count = conflicts.map_or(0, <[_]>::len);
            for n in 0..count {
                let Some(row) = panel.row_rect("rows", n) else {
                    continue;
                };
                for (side, at) in [("mine", 1.0), ("theirs", 2.0)] {
                    let x = columns.field + columns.value * at;
                    let size = ui_shell::vec2(columns.value - GAP, row.height());
                    let place =
                        ui_shell::Rect::from_min_size(row.min + ui_shell::vec2(x, 0.0), size);
                    self.rects.insert(format!("merge:{side}:{n}"), place);
                }
            }
        }
        Ok(())
    }
}

impl MergeState {
    /// What a click on a row is about: the list, and where its values are.
    fn shape(&self, columns: &Columns) -> u64 {
        let mut key = Key::default();
        key.add(self.listed).nums([columns.field, columns.value]);
        key.finish()
    }

    fn write(&self, panel: &mut Panel, [mine, theirs]: [&str; 2]) {
        let state = self.state();
        let columns = Columns::of(panel.size("rows").x);
        let conflicts = self.prepared.as_ref().map(|p| &p.view.conflicts[..]);
        let count = conflicts.map_or(0, <[_]>::len);
        let mut v = panel.values();
        v.flag("has_error", self.error.is_some());
        v.text("error", self.error.as_deref().unwrap_or_default());
        v.flag("preparing", state == "preparing" && self.prepared.is_none());
        v.flag("listed", self.prepared.is_some());
        v.flag("unlisted", self.prepared.is_none());
        v.flag("clean", self.prepared.is_some() && count == 0);
        v.flag("some", count > 0);
        v.flag("committing", state == "committing");
        v.flag("commit_off", state != "ready");
        for ready in [&CLOSE, &CANCEL, &ALL_MINE, &ALL_THEIRS] {
            ready.blocked(&mut v, None);
        }
        let [mine_low, theirs_low] = [mine, theirs].map(str::to_lowercase);
        if let Some(p) = &self.prepared {
            v.text(
                "facts",
                format_args!(
                    "Base revision {} → current {} · {count} conflicting field(s) · {} change(s) of {mine_low} merge cleanly · {} newer change(s) kept",
                    p.base_rev, p.rev, p.view.mine_only, p.view.theirs_only
                ),
            );
        }
        v.text("mine", mine.to_uppercase());
        v.text("theirs", theirs.to_uppercase());
        v.text("all_mine", format_args!("All {mine_low}"));
        v.text("all_theirs", format_args!("All {theirs_low}"));
        v.length("field_w", columns.field);
        v.length("value_w", columns.value);
        v.length("list_h", (count as f32 * ROW).clamp(ROW, LIST_HEIGHT));
        let height = panel.height("rows");
        let mut key = Key::default();
        key.add((self.listed, &self.theirs));
        key.nums([columns.field, columns.value]);
        let mut rows = panel.rows();
        rows.height = ROW;
        rows.shape = self.shape(&columns);
        let changed = rows.fill(height, count, key.finish(), |at, row| {
            let c = &conflicts.unwrap_or_default()[at];
            let path = field_label(&c.path);
            row.id(id_of(&c.path)).tip(&c.path);
            let label = |text: String, width: f32| Text {
                text,
                color: theme::TEXT,
                size: 11.5,
                mono: true,
                width,
                cut: false,
            };
            row.add(Cell::Text(label(path, columns.field - GAP - 6.0)));
            let theirs = self.theirs.contains(&c.path);
            let clear = Color32::TRANSPARENT;
            let pick = |on: bool| match on {
                true => (theme::TEXT, theme::ACCENT_SOFT),
                false => (theme::MUTED, clear),
            };
            let mut value = |value: &Option<Value>, (ink, back): (Color32, Color32)| {
                let width = columns.value - GAP;
                let text = short(value);
                row.add(Cell::Field {
                    text,
                    ink,
                    back,
                    width,
                });
            };
            value(&c.base, (theme::MUTED, clear));
            value(&c.mine, pick(!theirs));
            value(&c.theirs, pick(theirs));
        });
        drop(rows);
        if changed {
            panel.redraw();
        }
    }
}

/// Host side of `Action::PrepareMerge`: reads the proposal and its base revision (two rows)
/// and lists the conflicts on a worker.
pub(crate) fn prepare_proposal(editor: &mut Editor, store: &Store, id: i64) -> anyhow::Result<()> {
    let (base_rev, edits, status) = store.proposal_raw(id)?;
    anyhow::ensure!(status == "pending", "proposal {id} is already {status}");
    let raw = store.revision_json(base_rev)?;
    let (theirs, rev, registry) = (editor.world.clone(), editor.rev, editor.registry.clone());
    editor.merge.source = Some(MergeSource::Proposal(id));
    editor.merge.job = Some(Job::spawn(
        "merge",
        format!("proposal {id}"),
        MERGE_TIMEOUT,
        move |_| {
            let base = registry.decode(serde_json::from_str(&raw)?)?;
            let edits = ops::stored_edits(&edits, &registry)?;
            let mine = ops::apply_edits(&base, &edits, &registry)?;
            Ok(Prepared {
                view: ops::merge_view(&base, &mine, &theirs),
                base_rev,
                rev,
                worlds: None,
                draft: None,
            })
        },
    )?);
    Ok(())
}
