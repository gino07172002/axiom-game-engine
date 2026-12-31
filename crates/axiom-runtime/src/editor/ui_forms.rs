//! What the forms of the UI Editor show of a widget and of an effect of `ui.document`: their
//! fields, by the kind of the widget or effect, and the names there are to pick from.
use super::form_view::Names;
use axiom_core::gameplay::{
    UiDocument, UiEffect, UiEffectKind, UiTrigger, Widget, MAX_UI_EFFECT_TICKS,
};
use axiom_core::settings;
use serde_json::{json, Map, Value};

fn variable() -> Value {
    json!({"type": "string", "x-ref": "key:behavior.program/variables"})
}

fn when() -> Value {
    json!({"x-kinds": "rule.condition", "description": "It is there while this holds"})
}

/// The names the fields offer. A blank one: none is set.
pub(super) fn names(doc: &UiDocument, variables: Option<&Map<String, Value>>) -> Vec<Names> {
    let keys = doc.catalogs.get(&doc.locale);
    let keys = || keys.into_iter().flat_map(|all| all.keys().cloned());
    let blank = || std::iter::once(String::new());
    let list = |id, all: Vec<String>, more| Names { id, all, more };
    let pages = || doc.pages.keys().cloned();
    let variables = variables.into_iter().flat_map(|all| all.keys().cloned());
    let sliders = doc.widgets.iter().filter_map(|w| match w {
        Widget::Slider { id, .. } => Some(id.clone()),
        _ => None,
    });
    vec![
        // A key that is not there yet is shown as missing on the canvas.
        list("keys", keys().collect(), true),
        list("label", blank().chain(keys()).collect(), true),
        list("variable", blank().chain(variables).collect(), false),
        list("images", doc.images.keys().cloned().collect(), false),
        list("pages", pages().collect(), false),
        list("open", blank().chain(pages()).collect(), false),
        list("locales", doc.catalogs.keys().cloned().collect(), false),
        list(
            "settings",
            settings::KEYS
                .iter()
                .map(|(key, _)| (*key).into())
                .collect(),
            false,
        ),
        list("sliders", sliders.collect(), false),
    ]
}

/// A widget, by its kind. Its `id` and kind stay.
pub(super) fn widget_schema(widget: &Value) -> Value {
    let always = json!({"kind": "always"});
    let number = || json!({"type": "number"});
    let (order, absent, properties) = match widget["kind"].as_str().unwrap_or_default() {
        "text" => (
            json!(["binding", "when"]),
            json!({ "when": always }),
            json!({"binding": {"x-kinds": "ui.binding", "description": "What it says"}}),
        ),
        "button" => (
            json!(["text", "command", "when"]),
            json!({ "when": always }),
            json!({"text": {"type": "string", "x-ref": "list:keys",
                    "description": "Key of the text in the catalogs"},
                "command": {"x-kinds": "ui.command", "description": "What a click does"}}),
        ),
        "image" => (
            json!(["image"]),
            json!({}),
            json!({"image": {"type": "string", "x-ref": "list:images"}}),
        ),
        "progress" => (
            json!(["variable", "max", "label", "vertical", "marks", "flash", "when"]),
            json!({"label": "", "vertical": false, "marks": [], "when": always}),
            json!({"variable": variable(), "max": number(),
                "label": {"type": "string", "x-ref": "list:label",
                    "description": "Key of the text beside it"},
                "vertical": {"type": "boolean"},
                "marks": {"type": "array", "maxItems": 16, "x-next": "fraction",
                    "items": {"type": "number", "minimum": 0.0, "maximum": 1.0, "default": 0.5},
                    "description": "Lines across it, as parts of the whole; must increase"},
                "flash": {"type": "object", "description": "It flashes below a part of the whole",
                    "x-absent": {"hz": 5.0},
                    "properties": {
                        "at": {"type": "number", "minimum": 0.0, "maximum": 1.0},
                        "hz": {"type": "number", "minimum": 0.1, "maximum": 10.0}}}}),
        ),
        "slider" => (
            json!(["text", "min", "max", "step", "variable", "value", "command", "arg", "when"]),
            json!({"step": null, "variable": "", "value": null, "arg": "", "when": always}),
            json!({"text": {"type": "string", "x-ref": "list:keys",
                    "description": "Key of the label in the catalogs"},
                "min": number(), "max": number(),
                "step": {"type": "number", "x-optional": true,
                    "description": "It snaps to steps of this size. Empty: it does not"},
                "variable": {"type": "string", "x-ref": "list:variable",
                    "description": "The number variable it shows and sets"},
                "value": {"type": "number", "x-optional": true,
                    "description": "Where it starts without a variable. Empty: at min"},
                "command": {"x-kinds": "ui.command", "description": "What a change does"},
                "arg": {"type": "string",
                    "description": "The argument of the call that is its value"}}),
        ),
        _ => (json!([]), json!({}), json!({})),
    };
    let mut schema = json!({"type": "object", "x-hidden": ["id", "kind"], "x-order": order,
        "x-absent": absent, "x-needs": {"arg": "command"}, "properties": properties});
    schema["properties"]["when"] = when();
    schema
}

pub(super) fn kind_of(effect: &Value) -> UiEffectKind {
    let kind = |kind: &UiEffectKind| effect["kind"] == kind.name();
    let kind = UiEffectKind::ALL.into_iter().find(kind);
    kind.unwrap_or(UiEffectKind::FadeIn)
}

/// An effect, by its kind and what starts it.
pub(super) fn effect_schema(effect: &Value) -> Value {
    let kind = kind_of(effect);
    let starts = UiEffect::new("", "", kind).trigger().name();
    // `when` needs a condition.
    let always = |when: &Value| when.is_null() || when["kind"] == "always";
    let conditional = effect["on"] == "when" || !always(&effect["when"]);
    let on = UiTrigger::ALL.into_iter();
    let on = on.filter(|on| *on != UiTrigger::When || conditional);
    let on: Vec<_> = std::iter::once("").chain(on.map(UiTrigger::name)).collect();
    let ticks = if kind == UiEffectKind::NumberRoll {
        60
    } else {
        30
    };
    let mut absent = json!({"on": "", "when": {"kind": "always"}, "ticks": ticks, "ease": ""});
    let mut properties = json!({
        "kind": {"type": "string", "enum": UiEffectKind::ALL.map(UiEffectKind::name)},
        "on": {"type": "string", "enum": on, "description": "What starts it",
            "x-titles": {"": format!("default ({starts})")}},
        "when": {"x-kinds": "rule.condition",
            "description": "It starts only while this holds; on when: as soon as it does"},
        "ticks": {"type": "integer", "minimum": 1, "maximum": MAX_UI_EFFECT_TICKS,
            "x-unit": "steps", "description": "How long it runs: 120 steps are a second"},
        "ease": {"type": "string", "x-titles": {"": "default"},
            "enum": ["", "linear", "step", "ease_in", "ease_out", "ease_in_out"]},
    });
    if effect["on"] == "event" {
        properties["event"] = json!({"type": "string", "x-ref": "event"});
    }
    if matches!(kind, UiEffectKind::SlideIn | UiEffectKind::SlideOut) {
        absent["direction"] = json!("left");
        properties["direction"] = json!({"type": "string",
            "enum": ["left", "right", "up", "down"],
            "description": "The side it comes from or goes to"});
    }
    if let Some((amount, least, most)) = kind.amount_range() {
        // As it is written, not as an f32 is as an f64.
        let plain = |x: f32| x.to_string().parse::<f64>().unwrap_or_default();
        absent["amount"] = json!(plain(amount));
        properties["amount"] = json!({"type": "number",
            "minimum": plain(least), "maximum": plain(most)});
    }
    if kind == UiEffectKind::NumberRoll {
        absent["from"] = Value::Null;
        properties["from"] = json!({"type": "number", "x-optional": true,
            "description": "The number it starts at. Empty: the one before the change"});
    }
    json!({"type": "object", "x-hidden": ["id", "widget"],
        "x-order": ["kind", "on", "event", "when", "ticks", "ease", "direction", "amount", "from"],
        "x-absent": absent, "properties": properties})
}

/// Takes out what says nothing for what `effect` is now, and gives it the event it needs.
/// `was`: its kind before the edit. `true`: something was changed.
pub(super) fn fit_effect(effect: &mut Value, was: UiEffectKind, event: Option<&str>) -> bool {
    let (kind, on) = (kind_of(effect) != was, effect["on"] == "event");
    let Some(fields) = effect.as_object_mut() else {
        return false;
    };
    let mut any = false;
    if kind {
        // They mean other things to another kind.
        for field in ["ticks", "ease", "direction", "amount", "from"] {
            any |= fields.remove(field).is_some();
        }
    }
    let has = fields.get("event").and_then(Value::as_str);
    match (on, has.is_some_and(|event| !event.is_empty()), event) {
        (true, false, Some(event)) => {
            fields.insert("event".into(), json!(event));
            true
        }
        (false, ..) => fields.remove("event").is_some() || any,
        _ => any,
    }
}

/// A setting that was picked for a command gets a value of its kind. `true`: it had none.
pub(super) fn fit_widget(widget: &mut Value) -> bool {
    let slider = widget["kind"] == "slider";
    let Some(command) = widget.get_mut("command") else {
        return false;
    };
    if slider && command["kind"] == "setting" {
        // It sends its own value.
        let command = command.as_object_mut();
        return command.is_some_and(|command| command.remove("value").is_some());
    }
    fit_command(command)
}

fn fit_command(command: &mut Value) -> bool {
    if let Some(all) = command.get_mut("commands").and_then(Value::as_array_mut) {
        return all
            .iter_mut()
            .fold(false, |any, one| fit_command(one) | any);
    }
    if command["kind"] != "setting" {
        return false;
    }
    let first = first_setting(command["key"].as_str().unwrap_or_default());
    let (Some(first), Some(now)) = (first, command.get_mut("value")) else {
        return false;
    };
    let fits = match first {
        Value::Number(_) => now.is_number(),
        Value::Bool(_) => now.is_boolean(),
        _ => now.is_string(),
    };
    if !fits {
        *now = first;
    }
    !fits
}

/// The first value the setting `key` can have.
fn first_setting(key: &str) -> Option<Value> {
    if let Some((_, most)) = settings::range(key) {
        return Some(json!(most));
    }
    let (_, says) = settings::KEYS.iter().find(|(name, _)| *name == key)?;
    Some(match *says {
        "bool" => json!(true),
        options => json!(options.split('|').next().unwrap_or_default()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_says_nothing_for_an_effect_is_taken_out() {
        let slide = json!({"id": "e", "widget": "w", "kind": "slide_in", "ticks": 9, "amount": 4.0,
            "direction": "up", "ease": "linear", "on": "event", "event": "a"});
        let fit = |edit: &dyn Fn(&mut Value), event| {
            let mut now = slide.clone();
            edit(&mut now);
            (fit_effect(&mut now, kind_of(&slide), event), now)
        };
        assert_eq!(fit(&|_| {}, Some("b")), (false, slide.clone()));
        let (any, now) = fit(&|e| e["kind"] = json!("pulse"), Some("b"));
        let want = json!({"id": "e", "widget": "w", "kind": "pulse", "on": "event", "event": "a"});
        assert_eq!((any, now), (true, want));
        let (any, now) = fit(&|e| e["on"] = json!("show"), Some("b"));
        assert!(any && now.get("event").is_none() && now["ticks"] == 9);
        let (any, now) = fit(&|e| e["event"] = json!(""), Some("b"));
        assert!(any && now["event"] == "b");
        assert!(!fit(&|e| e["event"] = json!(""), None).0);
    }

    #[test]
    fn a_setting_gets_a_value_it_can_have() {
        let button = |command: Value| json!({"kind": "button", "command": command});
        let of = |key: &str, value: Value| json!({"kind": "setting", "key": key, "value": value});
        for (key, was, want) in [
            ("audio.music", json!(true), json!(1.0)),
            ("audio.music", json!(0.5), json!(0.5)),
            ("display.vsync", json!(1.0), json!(true)),
            ("quality.shadows", json!(true), json!("low")),
        ] {
            for batch in [false, true] {
                let wrap = |c: Value| match batch {
                    true => button(json!({"kind": "batch", "commands": [{"kind": "close"}, c]})),
                    false => button(c),
                };
                let mut now = wrap(of(key, was.clone()));
                assert_eq!(fit_widget(&mut now), was != want, "{key}");
                assert_eq!(now, wrap(of(key, want.clone())));
            }
        }
        let mut slider = json!({"kind": "slider", "command": of("audio.music", json!(true))});
        assert!(fit_widget(&mut slider));
        let want = json!({"kind": "setting", "key": "audio.music"});
        assert_eq!(slider["command"], want);
        assert!(!fit_widget(&mut slider));
    }
}
