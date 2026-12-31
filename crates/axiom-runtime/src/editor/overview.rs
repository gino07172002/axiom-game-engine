//! The overview of the Graphs tab: the machines, the story and the rules of the world as lines,
//! under headings that fold.
use super::Line;
use crate::editor::theme::{MUTED, TEXT};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

/// The headings that are not as they are at first (all open but that of the rules).
pub(super) type Folds = BTreeSet<String>;

const RULES: &str = "behavior.program rules";
pub(super) const EMPTY: &str =
    "No fsm.machines, narrative.graph or behavior.program in this world.";

fn text_of<'a>(value: &'a Value, name: &str, or: &'a str) -> &'a str {
    value[name].as_str().unwrap_or(or)
}

fn items<'a>(value: &'a Value, name: &str) -> impl Iterator<Item = &'a Value> {
    value[name].as_array().into_iter().flatten()
}

pub(super) fn lines(resources: &BTreeMap<String, Value>, folds: &Folds, out: &mut Vec<Line>) {
    let empty = Value::Null;
    let resource = |name: &str| resources.get(name).unwrap_or(&empty);
    let machines = resource("fsm.machines")["machines"].as_object();
    for (id, machine) in machines.into_iter().flatten() {
        section(out, folds, &format!("fsm · {id}"), |add| {
            machine_lines(machine, add);
        });
    }
    if let Some(story) = resources.get("narrative.graph") {
        section(out, folds, "narrative.graph", |add| story_lines(story, add));
    }
    let program = resource("behavior.program");
    if program["rules"].is_array() {
        section(out, folds, RULES, |add| {
            for rule in items(program, "rules") {
                let (id, on) = (text_of(rule, "id", "?"), text_of(rule, "event", "tick"));
                add(format!("{id}  on {on}"), true);
            }
        });
    }
}

/// A heading, and what `fill` adds below it when it is open (`true`: not only a detail).
fn section(
    out: &mut Vec<Line>,
    folds: &Folds,
    title: &str,
    fill: impl FnOnce(&mut dyn FnMut(String, bool)),
) {
    let open = (title != RULES) != folds.contains(title);
    out.push(Line::heading(title, open));
    let mut at = 0;
    let mut add = |says: String, main: bool| {
        at += 1;
        let color = if main { TEXT } else { MUTED };
        let line = Line::new((title, at)).text(format!("  {says}"), color, 11.5, true);
        out.push(line.wide(None).tip(says.trim_start()));
    };
    if open {
        fill(&mut add);
    }
}

fn mark(first: bool) -> &'static str {
    if first {
        "▶ "
    } else {
        "  "
    }
}

fn machine_lines(machine: &Value, add: &mut dyn FnMut(String, bool)) {
    for (state, def) in machine["states"].as_object().into_iter().flatten() {
        let first = mark(machine["initial"] == state.as_str());
        let action = text_of(&def["action"], "kind", "stop");
        add(format!("{first}{state}  [{action}]"), true);
        for t in items(machine, "transitions") {
            let any = t["from"] == "*" && t["to"] != state.as_str();
            if any || t["from"] == state.as_str() {
                let (when, to) = (compact_condition(&t["when"]), text_of(t, "to", "?"));
                add(format!("      ──{when}──▶ {to}"), false);
            }
        }
    }
}

fn story_lines(story: &Value, add: &mut dyn FnMut(String, bool)) {
    let start = text_of(story, "start", "");
    for node in items(story, "nodes") {
        let id = text_of(node, "id", "?");
        let says: String = text_of(node, "text", "").chars().take(48).collect();
        let ending = node["ending"].as_str().map(|e| format!("  end: {e}"));
        let (first, speaker) = (mark(id == start), text_of(node, "speaker", ""));
        let ending = ending.unwrap_or_default();
        add(format!("{first}{id}  {speaker}: {says}{ending}"), true);
        for choice in items(node, "choices") {
            let (id, next) = (text_of(choice, "id", "?"), text_of(choice, "next", "?"));
            add(format!("      ── {id} ──▶ {next}"), false);
        }
    }
}

fn compact_condition(when: &Value) -> String {
    let kind = when["kind"].as_str().unwrap_or("?");
    match kind {
        "near" => format!(
            "near({})<={}",
            when["tag"].as_str().unwrap_or("?"),
            when["within"]
        ),
        "far" => format!(
            "far({})>{}",
            when["tag"].as_str().unwrap_or("?"),
            when["beyond"]
        ),
        "health_below" => format!("health<{}", when["value"]),
        "in_state_ticks" => format!("ticks>={}", when["ticks"]),
        "chance" => format!("chance {}", when["per_tick"]),
        other => other.to_owned(),
    }
}
