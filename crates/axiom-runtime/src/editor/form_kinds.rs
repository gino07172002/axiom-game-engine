//! Values that are of one of several kinds, each with fields of its own (`{"kind": "near", ..}`):
//! what a state machine and the rules of `behavior.program` are made of. A schema node names
//! its kinds as `"x-kinds"`; one kind can hold values of the same kinds again.
use super::form::Spec;
use axiom_animation::controller::{MAX_POINTS, MAX_POINTS_2D};
use serde_json::{json, Value};
use std::sync::LazyLock;

pub(super) struct Variant {
    pub name: &'static str,
    /// What the menu calls it.
    pub title: String,
    /// What a value starts with when this kind is picked.
    pub template: Value,
    pub spec: Spec,
}

type List = LazyLock<Vec<Variant>>;

/// The kinds a value can be of.
#[derive(Clone, Copy)]
pub(super) struct Tag(&'static List);

impl PartialEq for Tag {
    fn eq(&self, other: &Self) -> bool {
        std::ptr::eq(self.0, other.0)
    }
}

impl std::fmt::Debug for Tag {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.debug_list()
            .entries(self.0.iter().map(|v| v.name))
            .finish()
    }
}

static FSM_ACTIONS: List = LazyLock::new(|| list(crate::fsm::editor_kinds(false)));
static FSM_CONDITIONS: List = LazyLock::new(|| list(crate::fsm::editor_kinds(true)));
static CONDITIONS: List = LazyLock::new(|| list(conditions()));
static ACTIONS: List = LazyLock::new(|| list(actions()));
static OPERANDS: List = LazyLock::new(|| list(operands()));
static MOTIONS: List = LazyLock::new(|| list(motions()));
static PARAMETERS: List = LazyLock::new(|| list(parameters()));
static BINDINGS: List = LazyLock::new(|| list(bindings()));
static COMMANDS: List = LazyLock::new(|| list(commands()));

impl Tag {
    pub(super) fn named(name: &str) -> Option<Self> {
        Some(Self(match name {
            "fsm.action" => &FSM_ACTIONS,
            "fsm.condition" => &FSM_CONDITIONS,
            "rule.condition" => &CONDITIONS,
            "rule.action" => &ACTIONS,
            "operand" => &OPERANDS,
            "anim.motion" => &MOTIONS,
            "anim.parameter" => &PARAMETERS,
            "ui.binding" => &BINDINGS,
            "ui.command" => &COMMANDS,
            _ => return None,
        }))
    }

    pub(super) fn all(self) -> &'static [Variant] {
        self.0
    }

    pub(super) fn first(self) -> Value {
        self.0[0].template.clone()
    }

    /// The kind `value` is of.
    pub(super) fn of(self, value: &Value) -> Option<&'static Variant> {
        let kind = value.get("kind")?;
        self.all().iter().find(|v| kind == v.name)
    }
}

/// What a new item of a list is made of.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Next {
    /// The points of a 1D blend, whose `at` increase.
    After,
    /// Those of a 2D blend, one to a direction.
    Compass,
    /// Things with a `name` of their own.
    Name,
    /// Numbers between 0 and 1, which increase.
    Fraction,
}

impl Next {
    pub(super) fn named(name: &str) -> Option<Self> {
        match name {
            "after" => Some(Self::After),
            "compass" => Some(Self::Compass),
            "name" => Some(Self::Name),
            "fraction" => Some(Self::Fraction),
            _ => None,
        }
    }

    /// The item to put before `at` of `items`, which are some.
    pub(super) fn item(self, items: &[Value], at: usize) -> Value {
        let at = at.min(items.len());
        if self == Self::Fraction {
            let side = |at: Option<usize>, none: f64| {
                let item = at.and_then(|at| items.get(at));
                item.and_then(Value::as_f64).unwrap_or(none)
            };
            let half = (side(at.checked_sub(1), 0.0) + side(Some(at), 1.0)) / 2.0;
            return json!(half);
        }
        let mut item = items[at.min(items.len() - 1)].clone();
        let place = |at: usize| items[at]["at"].as_f64().unwrap_or(0.0);
        let place = match self {
            Self::Name => {
                item["name"] = json!(free_name(items, item["name"].as_str().unwrap_or_default()));
                return item;
            }
            Self::Fraction => unreachable!("made above"),
            Self::Compass => json!(next_direction(items)),
            Self::After if at == items.len() => json!(place(at - 1) + 1.0),
            Self::After if at == 0 => json!(place(0) - 1.0),
            Self::After => json!((place(at - 1) + place(at)) / 2.0),
        };
        item["at"] = place;
        item
    }
}

/// `name` with the first number that makes it another one than the items have.
fn free_name(items: &[Value], name: &str) -> String {
    let name = name.trim_end_matches(|c: char| c.is_ascii_digit());
    let name = name.trim_end_matches('_');
    let free = |new: &String| items.iter().all(|item| item["name"] != **new);
    let mut names = (2..).map(|n| format!("{name}_{n}"));
    names
        .find(free)
        .expect("there are fewer items than numbers")
}

/// Where a new 2D blend point goes: the first free compass direction (N, E, S, W, then the
/// diagonals, unit length), then the center.
pub(crate) fn next_direction(points: &[Value]) -> [f64; 2] {
    let s = std::f64::consts::FRAC_1_SQRT_2;
    let compass = [
        [0.0, 1.0],
        [1.0, 0.0],
        [0.0, -1.0],
        [-1.0, 0.0],
        [s, s],
        [s, -s],
        [-s, -s],
        [-s, s],
        [0.0, 0.0],
    ];
    let taken = |c: &[f64; 2]| {
        points.iter().any(|p| {
            let at = |k: usize| p["at"][k].as_f64().unwrap_or(f64::NAN);
            (at(0) - c[0]).abs() < 1e-3 && (at(1) - c[1]).abs() < 1e-3
        })
    };
    compass
        .iter()
        .find(|c| !taken(c))
        .copied()
        .unwrap_or([0.0, 0.0])
}

fn list(kinds: Vec<(&'static str, Value, Value)>) -> Vec<Variant> {
    let variant = |(name, template, schema): (_, _, Value)| {
        let mut spec = Spec::compile(&schema);
        spec.hidden = vec!["kind".into()];
        let title = schema["x-title"].as_str().unwrap_or(name);
        Variant {
            name,
            title: title.to_owned(),
            template,
            spec,
        }
    };
    kinds.into_iter().map(variant).collect()
}

fn object(order: &[&str], properties: Value) -> Value {
    json!({"type": "object", "x-order": order, "properties": properties})
}

/// The kinds of motion a state of an `animation.controllers` graph has. None: the rest pose.
fn motions() -> Vec<(&'static str, Value, Value)> {
    let clip = || json!({"type": "string", "x-ref": "list:clips"});
    let float = |description: &str| {
        json!({"type": "string", "x-ref": "list:floats",
            "description": description})
    };
    let at = json!({"type": "number", "minimum": -1000.0, "maximum": 1000.0});
    let points = |next: &str, most: usize, at: Value, description: &str| {
        json!({"type": "array", "minItems": 1, "maxItems": most, "x-next": next, "x-open": true,
            "description": description,
            "items": object(&["at"], json!({"at": at, "clip": clip()}))})
    };
    let motion = |title: &str, order: &[&str], mut properties: Value| {
        properties["speed"] = json!({"type": "number", "minimum": 0.0, "maximum": 8.0,
            "description": "How fast it is played"});
        properties["looping"] = json!({"type": "boolean",
            "description": "Whether it starts over at its end"});
        let mut schema = object(order, properties);
        schema["x-title"] = json!(title);
        schema["x-absent"] = json!({"speed": 1.0, "looping": true});
        schema
    };
    vec![
        (
            "rest",
            json!({"kind": "rest"}),
            json!({"type": "object", "x-title": "Rest pose"}),
        ),
        (
            "clip",
            json!({"kind": "clip", "clip": ""}),
            motion("Clip", &["clip", "speed"], json!({"clip": clip()})),
        ),
        (
            "blend1d",
            json!({"kind": "blend1d", "parameter": "", "points": [{"at": 0.0, "clip": ""}]}),
            motion(
                "1D blend tree",
                &["parameter", "points", "speed"],
                json!({
                    "parameter": float("The float parameter that says where between the points it is"),
                    "points": points("after", MAX_POINTS, at,
                        "Must increase; the clips stay in step by normalized time")
                }),
            ),
        ),
        (
            "blend2d",
            json!({"kind": "blend2d", "parameters": ["", ""],
                "points": [{"at": [0.0, 0.0], "clip": ""}]}),
            motion(
                "2D blend tree",
                &["parameters", "points", "speed"],
                json!({
                    "parameters": {"type": "array", "minItems": 2, "maxItems": 2, "x-open": true,
                        "description": "The float parameters that are x and y of the points",
                        "items": float("0: x, 1: y")},
                    "points": points("compass", MAX_POINTS_2D, json!({"type": "array"}),
                        "One point per direction around [0, 0] (3 or more, less than 180° apart), \
                         and one at [0, 0] if wanted")
                }),
            ),
        ),
    ]
}

fn parameters() -> Vec<(&'static str, Value, Value)> {
    vec![
        (
            "float",
            json!({"kind": "float"}),
            json!({"type": "object", "x-absent": {"default": 0.0, "source": ""}, "properties": {
                "default": {"type": "number", "minimum": -1000.0, "maximum": 1000.0},
                "source": {"type": "string", "enum": ["", "speed"],
                    "x-titles": {"": "(none)", "speed": "Planar speed"},
                    "description": "Planar speed: read every step from how fast the entity moves (m/s)"}}}),
        ),
        (
            "bool",
            json!({"kind": "bool"}),
            json!({"type": "object", "x-absent": {"default": false},
                "properties": {"default": {"type": "boolean"}}}),
        ),
        (
            "trigger",
            json!({"kind": "trigger"}),
            json!({"type": "object"}),
        ),
    ]
}

fn text(description: &str) -> Value {
    json!({"type": "string", "description": description})
}

/// What a text of a `ui.document` shows.
fn bindings() -> Vec<(&'static str, Value, Value)> {
    let variable = || json!({"type": "string", "x-ref": "key:behavior.program/variables"});
    let of = |id: Value| object(&[], json!({ "id": id }));
    let bare = |kind: &'static str, title: &str| {
        let schema = json!({"type": "object", "x-title": title});
        (kind, json!({ "kind": kind }), schema)
    };
    vec![
        (
            "key",
            json!({"kind": "key", "id": ""}),
            of(json!({"type": "string", "x-ref": "list:keys",
                "description": "Key of the text in the catalogs"})),
        ),
        (
            "variable",
            json!({"kind": "variable", "id": ""}),
            of(variable()),
        ),
        (
            "localized_variable",
            json!({"kind": "localized_variable", "id": ""}),
            of(
                json!({"type": "string", "x-ref": "key:behavior.program/variables",
                "description": "A text variable that holds a key of the catalogs"}),
            ),
        ),
        bare("speaker", "Speaker of the story"),
        bare("line", "Line of the story"),
        bare("ending", "Ending reached"),
        bare("prompt", "Interaction prompt"),
    ]
}

/// What a button of a `ui.document` does.
fn commands() -> Vec<(&'static str, Value, Value)> {
    vec![
        (
            "emit",
            json!({"kind": "emit", "event": "", "fields": {}}),
            object(
                &["event"],
                json!({"event": {"type": "string", "x-ref": "event"},
                    "fields": {"type": "object", "x-keyed": true,
                        "additionalProperties": {"default": 0},
                        "description": "A value for each field the event has"}}),
            ),
        ),
        (
            "open",
            json!({"kind": "open", "page": ""}),
            object(
                &[],
                json!({"page": {"type": "string", "x-ref": "list:pages"}}),
            ),
        ),
        (
            "close",
            json!({"kind": "close"}),
            json!({"type": "object", "x-absent": {"page": ""}, "properties": {
                "page": {"type": "string", "x-ref": "list:open",
                    "x-titles": {"": "(the top one)"}}}}),
        ),
        (
            "locale",
            json!({"kind": "locale", "locale": ""}),
            object(
                &[],
                json!({"locale": {"type": "string", "x-ref": "list:locales"}}),
            ),
        ),
        (
            "setting",
            json!({"kind": "setting", "key": "", "value": true}),
            object(
                &["key"],
                json!({"key": {"type": "string", "x-ref": "list:settings"},
                    "value": {"description": "What the setting is set to"}}),
            ),
        ),
        (
            "choose",
            json!({"kind": "choose", "node": "", "choice": ""}),
            object(
                &["node"],
                json!({"node": text("narrative.graph node"), "choice": text("a choice of it")}),
            ),
        ),
        (
            "slide",
            json!({"kind": "slide", "widget": "", "value": 0.0}),
            object(
                &["widget"],
                json!({"widget": {"type": "string", "x-ref": "list:sliders"},
                    "value": {"type": "number"}}),
            ),
        ),
        (
            "call",
            json!({"kind": "call", "capability": "", "action": "", "args": {}}),
            object(
                &["capability", "action"],
                json!({"capability": text("capability (e.g. animation)"),
                    "action": text("action (e.g. stage, play, param)"),
                    "args": {"type": "object", "description": "action arguments"}}),
            ),
        ),
        (
            "batch",
            json!({"kind": "batch", "commands": []}),
            object(
                &[],
                json!({"commands": {"type": "array", "maxItems": 16, "x-open": true,
                    "items": {"x-kinds": "ui.command"},
                    "description": "Done in order in the same step"}}),
            ),
        ),
    ]
}

fn conditions() -> Vec<(&'static str, Value, Value)> {
    let nested = || json!({"x-kinds": "rule.condition"});
    let sides = || json!({"left": {"x-kinds": "operand"}, "right": {"x-kinds": "operand"}});
    vec![
        ("always", json!({"kind": "always"}), object(&[], json!({}))),
        (
            "eq",
            json!({"kind": "eq", "left": {"kind": "event", "field": "agent"},
                "right": {"kind": "literal", "value": ""}}),
            object(&[], sides()),
        ),
        (
            "ge",
            json!({"kind": "ge", "left": {"kind": "variable", "id": ""},
                "right": {"kind": "literal", "value": 0}}),
            object(&[], sides()),
        ),
        (
            "all",
            json!({"kind": "all", "conditions": []}),
            object(
                &[],
                json!({"conditions": {"type": "array", "maxItems": 32, "items": nested(),
                    "description": "every condition must pass"}}),
            ),
        ),
        (
            "not",
            json!({"kind": "not", "condition": {"kind": "always"}}),
            object(&[], json!({"condition": nested()})),
        ),
    ]
}

fn actions() -> Vec<(&'static str, Value, Value)> {
    let variable = || json!({"type": "string", "x-ref": "key:behavior.program/variables"});
    let event = || json!({"type": "string", "x-ref": "event"});
    let operand = || json!({"x-kinds": "operand"});
    let fields = || {
        json!({"type": "object", "x-keyed": true, "x-open": true, "additionalProperties": operand(),
            "description": "event field -> operand"})
    };
    let change = || {
        object(
            &["variable"],
            json!({"variable": variable(), "value": operand()}),
        )
    };
    vec![
        (
            "set",
            json!({"kind": "set", "variable": "", "value": {"kind": "literal", "value": true}}),
            change(),
        ),
        (
            "add",
            json!({"kind": "add", "variable": "", "value": {"kind": "literal", "value": 1}}),
            change(),
        ),
        (
            "emit",
            json!({"kind": "emit", "event": "", "fields": {}}),
            object(&[], json!({"event": event(), "fields": fields()})),
        ),
        (
            "delay",
            json!({"kind": "delay", "ticks": 120, "event": "", "fields": {}}),
            object(
                &["ticks"],
                json!({"ticks": {"type": "integer", "minimum": 1, "maximum": 1000000,
                    "x-unit": "ticks"}, "event": event(), "fields": fields()}),
            ),
        ),
        (
            "go_to",
            json!({"kind": "go_to", "node": ""}),
            object(&[], json!({"node": text("narrative.graph node")})),
        ),
        (
            "scene",
            json!({"kind": "scene", "scene": ""}),
            object(&[], json!({"scene": text("scene ID")})),
        ),
        (
            "end",
            json!({"kind": "end", "ending": ""}),
            object(&[], json!({"ending": text("ending ID")})),
        ),
        (
            "call",
            json!({"kind": "call", "capability": "", "action": "", "args": {}}),
            object(
                &["capability", "action"],
                json!({"capability": text("capability (e.g. animation)"),
                    "action": text("action (e.g. stage, play, param)"),
                    "args": {"type": "object", "description": "action arguments"}}),
            ),
        ),
    ]
}

fn operands() -> Vec<(&'static str, Value, Value)> {
    vec![
        (
            "literal",
            json!({"kind": "literal", "value": 0}),
            object(
                &[],
                json!({"value": {"description": "bool, integer, number or text"}}),
            ),
        ),
        (
            "variable",
            json!({"kind": "variable", "id": ""}),
            object(
                &[],
                json!({"id": {"type": "string", "x-ref": "key:behavior.program/variables"}}),
            ),
        ),
        (
            "event",
            json!({"kind": "event", "field": ""}),
            object(&[], json!({"field": text("field of the triggering event")})),
        ),
        (
            "animation",
            json!({"kind": "animation", "entity": "", "field": "clip"}),
            object(
                &[],
                json!({
                    "entity": {"type": "string", "x-ref": "entity", "x-has": "animation.player"},
                    "field": {"type": "string", "enum": ["clip", "time", "normalized", "speed",
                        "playing", "finished", "state", "param"]},
                    "param": text("controller parameter (field param only)")
                }),
            ),
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_item_is_another_one() {
        let points = json!([{"at": 1.0}, {"at": 4.0}]);
        let at = |i| Next::After.item(points.as_array().unwrap(), i)["at"].clone();
        assert_eq!([0, 1, 2, usize::MAX].map(at), [0.0, 2.5, 5.0, 5.0]);
        let named = json!([{"name": "arm_2", "clip": "a"}, {"name": "arm_3", "clip": "b"}]);
        let new = Next::Name.item(named.as_array().unwrap(), usize::MAX);
        assert_eq!(new, json!({"name": "arm_4", "clip": "b"}));
        let round = json!([{"at": [0.0, 0.0]}, {"at": [0.0, 1.0]}]);
        let new = Next::Compass.item(round.as_array().unwrap(), 1);
        assert_eq!(new["at"], json!([1.0, 0.0]));
        let marks = [json!(0.25), json!(0.5)];
        let mark = |at| Next::Fraction.item(&marks, at);
        assert_eq!([0, 1, 2, usize::MAX].map(mark), [0.125, 0.375, 0.75, 0.75]);
    }
}
