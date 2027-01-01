use axiom_core::{gameplay::RuntimeCommand, World};
use axiom_official::installed_registry;
use axiom_runtime::{ActionMap, WorldRuntime};
use serde_json::{json, Value};

mod hud;

fn world() -> World {
    let mut w = World::empty("bound-ui");
    for capability in ["behavior", "ui", "save"] {
        w.capabilities.insert(capability.into(), 1);
    }
    w.systems = vec!["behavior.execute".into(), "ui.effects".into()];
    w.resources.insert("behavior.program".into(), json!({
        "variables": {"visible": false, "level": 140, "cover": 0.0, "caption": ""},
        "events": {"show": {}, "hide": {}, "cover": {}, "clear": {}, "caption": {}},
        "rules": [
            {"id":"show", "event":"show", "actions":[
                {"kind":"set","variable":"visible","value":{"kind":"literal","value":true}}
            ]},
            {"id":"hide", "event":"hide", "actions":[
                {"kind":"set","variable":"visible","value":{"kind":"literal","value":false}},
                {"kind":"set","variable":"level","value":{"kind":"literal","value":-1}}
            ]},
            {"id":"cover", "event":"cover", "actions":[
                {"kind":"set","variable":"cover","value":{"kind":"literal","value":1.0}}
            ]},
            {"id":"clear", "event":"clear", "actions":[
                {"kind":"set","variable":"cover","value":{"kind":"literal","value":0.0}}
            ]},
            {"id":"caption", "event":"caption", "actions":[
                {"kind":"set","variable":"caption","value":{"kind":"literal","value":"alternate"}}
            ]}
        ]
    }));
    w.resources.insert("ui.document".into(), json!({
        "locale": "en",
        "catalogs": {
            "en": {"label":"Level", "transition":"Transition", "alternate":"Ready"},
            "fr": {"label":"Niveau", "transition":"Fondu", "alternate":"Pret"}
        },
        "widgets": [
            {"kind":"progress", "id":"level", "variable":"level", "max":100, "vertical":true,
             "marks":[0.25,0.75], "label":"label", "when":{"kind":"eq",
                "left":{"kind":"variable","id":"visible"}, "right":{"kind":"literal","value":true}}}
        ],
        "theme":{"progress":{"meter":{"fill":[0,190,120,255],"height":24,"length":120}}},
        "classes":{"level":"meter"},
        "regions":{"level":"left"},
        "effects":[
            {"id":"enter","widget":"level","kind":"fade_in","on":"show","ticks":4,"ease":"linear"},
            {"id":"exit","widget":"level","kind":"fade_out","on":"hide","ticks":4,"ease":"linear"}
        ],
        "fade": {"variable":"cover","ticks":4,"color":[0,0,0,255],
                 "caption":"transition","caption_variable":"caption"}
    }));
    w
}

fn runtime(w: World) -> WorldRuntime {
    WorldRuntime::new(w, 1, installed_registry()).unwrap()
}

fn fire(r: &mut WorldRuntime, event: &str) {
    r.command(&RuntimeCommand::Emit {
        event: event.into(),
        fields: Default::default(),
    })
    .unwrap();
}

fn frame(r: &WorldRuntime) -> hud::Hud {
    hud::Hud::new(r, [960, 540], false)
}

fn fade(r: &WorldRuntime) -> Value {
    r.observation().metrics["gameplay"]["screen_fade"].clone()
}

#[test]
fn condition_controls_normalized_observe_and_exit_effect_keeps_the_gauge_drawn() {
    let mut r = runtime(world());
    let binding =
        |r: &WorldRuntime| r.observation().metrics["gameplay"]["bindings"]["level"].clone();
    let step = ActionMap::default();
    assert!(binding(&r).is_null());
    assert!(!frame(&r).says("Level"));

    fire(&mut r, "show");
    r.step(&step);
    assert_eq!(binding(&r), 1.0);
    assert_eq!(
        r.observation().metrics["ui_effects"]["active"][0]["id"],
        "enter"
    );
    for _ in 0..4 {
        r.step(&step);
    }
    assert!(frame(&r).says("Level"));

    fire(&mut r, "hide");
    r.step(&step);
    r.step(&step);
    assert!(binding(&r).is_null());
    assert_eq!(
        r.observation().metrics["ui_effects"]["active"][0]["id"],
        "exit"
    );
    assert!(frame(&r).says("Level"));
    for _ in 0..4 {
        r.step(&step);
    }
    assert!(!frame(&r).says("Level"));
    fire(&mut r, "show");
    assert_eq!(binding(&r), 0.0);
}

#[test]
fn screen_fade_is_fixed_step_localized_and_resumes_from_checkpoint() {
    let mut r = runtime(world());
    let step = ActionMap::default();
    assert_eq!(fade(&r), json!({"amount":0.0,"caption":"Transition"}));
    fire(&mut r, "cover");
    assert_eq!(fade(&r)["amount"], 0.0);
    r.step(&step);
    assert_eq!(fade(&r)["amount"], 0.25);
    r.step(&step);
    assert_eq!(fade(&r)["amount"], 0.5);
    r.command(&RuntimeCommand::Locale {
        locale: "fr".into(),
    })
    .unwrap();
    assert_eq!(fade(&r)["caption"], "Fondu");
    let hud = frame(&r);
    assert!(hud.says("Fondu"));
    let covers = |(at, c): &(hud::Rect, axiom_ui::Color)| {
        hud::holds(*at, [0.0, 0.0, 960.0, 540.0])
            && [c.r, c.g, c.b] == [0; 3]
            && c.a.abs_diff(128) <= 1
    };
    assert!(hud.boxes().iter().any(covers), "half covered");
    fire(&mut r, "caption");
    assert!(frame(&r).says("Pret"));
    assert_eq!(
        fade(&r)["amount"],
        0.5,
        "drawing and locale never advance the fade"
    );

    let saved = r.checkpoint().unwrap();
    let mut restored = runtime(world());
    restored.restore_checkpoint(&saved).unwrap();
    assert_eq!(fade(&restored), fade(&r));
    for amount in [0.75, 1.0, 1.0] {
        r.step(&step);
        restored.step(&step);
        assert_eq!(fade(&r)["amount"], amount);
        assert_eq!(fade(&restored), fade(&r));
    }
    fire(&mut r, "clear");
    for amount in [0.75, 0.5, 0.25, 0.0] {
        r.step(&step);
        assert_eq!(fade(&r)["amount"], amount);
    }
    assert!(!frame(&r).says("Pret"));
}

#[test]
fn from_color_reverses_the_binding_and_can_retarget_mid_fade() {
    let mut w = world();
    w.resources.get_mut("ui.document").unwrap()["fade"]["direction"] = json!("from_color");
    let mut r = runtime(w);
    let step = ActionMap::default();
    assert_eq!(fade(&r)["amount"], 1.0);
    fire(&mut r, "cover");
    r.step(&step);
    r.step(&step);
    assert_eq!(fade(&r)["amount"], 0.5);
    fire(&mut r, "clear");
    for amount in [0.625, 0.75, 0.875, 1.0] {
        r.step(&step);
        assert_eq!(fade(&r)["amount"], amount);
    }
}
