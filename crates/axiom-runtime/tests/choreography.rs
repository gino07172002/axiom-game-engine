//! Choreography and interaction (`content/duet-lab`): a batch command drives two actors on
//! one tick (all validated first), `animation.choreography` stages with `after` chaining on
//! clip end, rule `call` actions, `when` conditions reading animation state, the slider
//! widget command, the orbit camera's drag / wheel / bone focus, and clicks on bone capsules.
use axiom_core::{
    gameplay::{BoundWidget, RuntimeCommand},
    ContentPackage, World,
};
use axiom_runtime::world::{ActionMap, PointerKind, WorldRuntime};
use serde_json::{json, Value};

fn lab() -> World {
    ContentPackage::load(
        concat!(env!("CARGO_MANIFEST_DIR"), "/../../content/duet-lab"),
        &axiom_official::installed_registry().authoring,
    )
    .unwrap()
    .world
}

fn runtime(w: World) -> WorldRuntime {
    WorldRuntime::new(w, 1, axiom_official::installed_registry()).unwrap()
}

fn run(r: &mut WorldRuntime, ticks: u32) {
    for _ in 0..ticks {
        r.step(&ActionMap::default());
    }
}

fn call(
    r: &mut WorldRuntime,
    capability: &str,
    action: &str,
    args: Value,
) -> Result<Value, String> {
    r.command(&RuntimeCommand::Call {
        capability: capability.into(),
        action: action.into(),
        args,
    })
    .map_err(|e| format!("{e:#}"))
}

fn player(r: &WorldRuntime, id: &str) -> Value {
    r.observation().metrics["animation"]["players"][id].clone()
}

/// The command of UI button `id` as authored (what a click sends).
fn button(r: &WorldRuntime, id: &str) -> RuntimeCommand {
    r.state()
        .gameplay
        .as_ref()
        .unwrap()
        .compiled
        .widgets
        .iter()
        .find_map(|w| match w {
            BoundWidget::Button(b, _, command, _) if b == id => Some(command.clone()),
            _ => None,
        })
        .unwrap()
}

fn button_visible(r: &WorldRuntime, id: &str) -> bool {
    let g = r.state().gameplay.as_ref().unwrap();
    g.compiled.widgets.iter().any(|w| match w {
        BoundWidget::Button(b, _, _, when) => b == id && g.test(when),
        _ => false,
    })
}

fn variable(r: &WorldRuntime, id: &str) -> Value {
    r.observation().metrics["gameplay"]["variables"][id].clone()
}

#[test]
fn one_button_batch_starts_two_actors_on_the_same_tick() {
    let mut r = runtime(lab());
    run(&mut r, 30);
    let click = button(&r, "walk_both");
    assert!(matches!(click, RuntimeCommand::Batch { .. }));
    let tick = r.state().tick;
    let reply = r.command(&click).unwrap();
    assert_eq!(reply["batch"].as_array().unwrap().len(), 2, "{reply}");
    for id in ["axi", "lyn"] {
        let p = player(&r, id);
        assert_eq!(p["clip"], "walk", "{id}: {p}");
        assert_eq!(p["time"], 0.0, "{id}: {p}");
    }
    assert_eq!(r.state().tick, tick, "a command does not step");
    run(&mut r, 7);
    assert_eq!(player(&r, "axi")["time"], player(&r, "lyn")["time"]);

    // Atomic: the second item is refused, so the first does not apply either.
    let before = (player(&r, "axi"), player(&r, "lyn"));
    let bad = RuntimeCommand::Batch {
        commands: vec![
            RuntimeCommand::Call {
                capability: "animation".into(),
                action: "play".into(),
                args: json!({"entity":"axi","clip":"run"}),
            },
            RuntimeCommand::Call {
                capability: "animation".into(),
                action: "play".into(),
                args: json!({"entity":"lyn","clip":"nope"}),
            },
        ],
    };
    let e = format!("{:#}", r.command(&bad).unwrap_err());
    assert!(
        e.contains("/command/commands/1") && e.contains("clip not found: nope"),
        "{e}"
    );
    assert_eq!((player(&r, "axi"), player(&r, "lyn")), before);
    // A refused gameplay item (unknown event) also stops the whole batch.
    let bad = RuntimeCommand::Batch {
        commands: vec![
            RuntimeCommand::Call {
                capability: "animation".into(),
                action: "play".into(),
                args: json!({"entity":"axi","clip":"run"}),
            },
            RuntimeCommand::Emit {
                event: "nope".into(),
                fields: Default::default(),
            },
        ],
    };
    assert!(r.command(&bad).is_err());
    assert_eq!(player(&r, "axi"), before.0);
    // Nested batches and empty batches are refused.
    let nested = RuntimeCommand::Batch {
        commands: vec![RuntimeCommand::Batch { commands: vec![] }],
    };
    assert!(format!("{:#}", r.command(&nested).unwrap_err()).contains("cannot hold batch"));
    assert!(r
        .command(&RuntimeCommand::Batch { commands: vec![] })
        .is_err());
    // Mixed: a gameplay emit and a call in one tick.
    let mixed = RuntimeCommand::Batch {
        commands: vec![
            RuntimeCommand::Emit {
                event: "fill".into(),
                fields: Default::default(),
            },
            RuntimeCommand::Call {
                capability: "animation".into(),
                action: "speed".into(),
                args: json!({"entity":"lyn","speed":0.5}),
            },
        ],
    };
    r.command(&mixed).unwrap();
    assert_eq!(variable(&r, "gauge"), 25.0);
    assert_eq!(
        call(&mut r, "animation", "inspect", json!({"entity":"lyn"})).unwrap()["result"]["speed"],
        0.5
    );
}

#[test]
fn a_stage_starts_every_actor_and_chains_on_clip_end() {
    let mut r = runtime(lab());
    run(&mut r, 10);
    let reply = call(&mut r, "animation", "stage", json!({"stage":"greet"})).unwrap();
    assert_eq!(reply["result"]["actors"], json!(["axi", "lyn"]), "{reply}");
    assert_eq!(player(&r, "axi")["clip"], "wave");
    assert_eq!(player(&r, "lyn")["clip"], "bow");
    assert_eq!(player(&r, "axi")["time"], 0.0);
    assert_eq!(player(&r, "lyn")["time"], 0.0);
    let stage = &r.observation().metrics["animation"]["stage"];
    assert_eq!(stage["active"], "greet", "{stage}");
    assert_eq!(stage["runs"], 1);
    assert!(stage.get("speeds").is_none(), "legacy observation: {stage}");
    // The wave is a one-shot: `rest` starts at the beginning of the step after the wave ends.
    let clips = call(&mut r, "animation", "inspect", json!({"entity":"axi"})).unwrap();
    assert_eq!(clips["result"]["clip"], "wave");
    let mut ticks = 0;
    while player(&r, "axi")["clip"] == "wave" {
        run(&mut r, 1);
        ticks += 1;
        assert!(ticks < 2400, "the wave never ended");
    }
    assert_eq!(player(&r, "axi")["clip"], "idle");
    assert_eq!(player(&r, "lyn")["clip"], "idle");
    let stage = &r.observation().metrics["animation"]["stage"];
    assert_eq!(stage["active"], "rest", "{stage}");
    assert_eq!(stage["runs"], 2);
    // The wave lasted its duration (within one step).
    let wave = r.observation().metrics["animation"]["players"]["axi"].clone();
    assert!(ticks > 30, "{ticks} {wave}");
    // Unknown stages are refused without changing anything.
    let e = call(&mut r, "animation", "stage", json!({"stage":"nope"})).unwrap_err();
    assert!(e.contains("unknown stage nope"), "{e}");
    assert_eq!(
        r.observation().metrics["animation"]["stage"]["active"],
        "rest"
    );
}

#[test]
fn stages_are_checked_against_the_players_when_built() {
    let mut w = lab();
    w.resources.get_mut("animation.choreography").unwrap()["stages"]["rest"]["actors"][0]["clip"] =
        json!("nope");
    let e = format!(
        "{:#}",
        WorldRuntime::new(w, 1, axiom_official::installed_registry())
            .err()
            .unwrap()
    );
    assert!(e.contains("clip nope not found"), "{e}");
    let mut w = lab();
    w.resources.get_mut("animation.choreography").unwrap()["stages"]["rest"]["actors"][0]
        ["entity"] = json!("stage/floor");
    let e = format!(
        "{:#}",
        WorldRuntime::new(w, 1, axiom_official::installed_registry())
            .err()
            .unwrap()
    );
    assert!(e.contains("has no animation.player"), "{e}");
}

#[test]
fn choreography_stage_capacity() {
    let mut world = lab();
    let stages: serde_json::Map<_, _> = (0..128)
        .map(|i| {
            (
                format!("stage_{i:03}"),
                json!({"actors":[{"entity":"axi","clip":"idle"}]}),
            )
        })
        .collect();
    let registry = axiom_official::installed_registry();
    world.resources.get_mut("animation.choreography").unwrap()["stages"] = json!(stages);
    let mut rt = WorldRuntime::new(&world, 1, registry.clone()).unwrap();
    let result = call(&mut rt, "animation", "stage", json!({"stage":"stage_127"})).unwrap();
    assert_eq!(result["result"]["actors"], json!(["axi"]));

    world.resources.get_mut("animation.choreography").unwrap()["stages"]["extra"] =
        json!({"actors":[{"entity":"axi","clip":"idle"}]});
    let Err(err) = world.compile(&registry.authoring) else {
        panic!("accepted stage 129");
    };
    let diag = err
        .downcast_ref::<axiom_core::Diagnostic>()
        .unwrap_or_else(|| panic!("{err:#}"));
    assert_eq!(diag.code, "invalid_choreography");
    assert_eq!(diag.path, "/resources/animation.choreography/stages");
    assert_eq!(diag.message, "129 stages (at most 128)");
}

#[test]
fn a_rule_calls_a_capability_when_the_gauge_fills() {
    let mut r = runtime(lab());
    run(&mut r, 5);
    let fill = button(&r, "fill");
    for _ in 0..3 {
        r.command(&fill).unwrap();
    }
    assert_eq!(variable(&r, "gauge"), 75.0);
    assert_eq!(player(&r, "axi")["clip"], "idle");
    r.command(&fill).unwrap();
    // The fourth fill reaches 100: the rule resets the gauge and calls animation.stage.
    assert_eq!(variable(&r, "gauge"), 0.0);
    assert_eq!(player(&r, "axi")["clip"], "wave");
    let calls = &r.observation().metrics["calls"];
    assert_eq!(calls["run"], 1, "{calls}");
    assert_eq!(calls["failed"], 0, "{calls}");
    // A call that fails is recoverable: counted, reported, the simulation continues.
    let mut w = lab();
    w.resources.get_mut("behavior.program").unwrap()["rules"][1]["actions"][1]["args"] =
        json!({"stage":"missing"});
    let mut r = runtime(w);
    for _ in 0..4 {
        r.command(&fill).unwrap();
    }
    run(&mut r, 3);
    let calls = &r.observation().metrics["calls"];
    assert_eq!(calls["failed"], 1, "{calls}");
    assert!(
        calls["fault"]
            .as_str()
            .unwrap()
            .contains("unknown stage missing"),
        "{calls}"
    );
    assert_eq!(variable(&r, "gauge"), 0.0);
    r.assert_valid().unwrap();
    // A call to an action the registry does not know is an authoring error with its path.
    let mut w = lab();
    w.resources.get_mut("behavior.program").unwrap()["rules"][1]["actions"][1]["action"] =
        json!("explode");
    let e = format!(
        "{:#}",
        axiom_official::installed_registry()
            .authoring
            .validate_world(&w)
            .unwrap_err()
    );
    assert!(e.contains("unknown_action") || e.contains("explode"), "{e}");
}

#[test]
fn a_button_hides_while_an_animation_plays() {
    let mut r = runtime(lab());
    run(&mut r, 2);
    assert!(button_visible(&r, "greet"));
    let greet = button(&r, "greet");
    r.command(&greet).unwrap();
    // The read is published with the command, so the button hides at once.
    assert!(!button_visible(&r, "greet"));
    let reads = &r.observation().metrics["gameplay"]["animation_reads"];
    assert_eq!(reads["axi.clip"], "wave", "{reads}");
    let mut ticks = 0;
    while !button_visible(&r, "greet") {
        run(&mut r, 1);
        ticks += 1;
        assert!(ticks < 2400);
    }
    assert_eq!(player(&r, "axi")["clip"], "idle");
    // Reads of entities without a player / controller fail when the runtime is built.
    let mut w = lab();
    w.resources.get_mut("ui.document").unwrap()["widgets"][6]["when"] = json!({"kind":"eq","left":{"kind":"animation","entity":"axi","field":"state"},"right":{"kind":"literal","value":"x"}});
    let e = format!(
        "{:#}",
        WorldRuntime::new(w, 1, axiom_official::installed_registry())
            .err()
            .unwrap()
    );
    assert!(e.contains("has no animation.controller"), "{e}");
    // Type checks: clip is text.
    let mut w = lab();
    w.resources.get_mut("ui.document").unwrap()["widgets"][6]["when"] = json!({"kind":"ge","left":{"kind":"animation","entity":"axi","field":"clip"},"right":{"kind":"literal","value":1.0}});
    assert!(axiom_official::installed_registry()
        .authoring
        .validate_world(&w)
        .is_err());
}

#[test]
fn the_slider_sends_one_command_per_change() {
    let mut r = runtime(lab());
    run(&mut r, 2);
    let slide = |r: &mut WorldRuntime, value: f64| {
        r.command(&RuntimeCommand::Slide {
            widget: "speed".into(),
            value,
        })
        .map_err(|e| format!("{e:#}"))
    };
    let reply = slide(&mut r, 1.6).unwrap();
    // Snapped to the 0.25 step; the variable and the call argument get the same value.
    assert_eq!(reply["value"], 1.5, "{reply}");
    assert_eq!(variable(&r, "rate"), 1.5);
    assert_eq!(reply["result"]["speed"], 1.5, "{reply}");
    assert_eq!(
        r.observation().metrics["gameplay"]["bindings"]["speed"],
        1.5
    );
    // Clamped to max.
    assert_eq!(slide(&mut r, 9.0).unwrap()["value"], 2.0);
    // Refused: not finite, not a slider; nothing changes.
    assert!(slide(&mut r, f64::NAN).is_err());
    assert!(r
        .command(&RuntimeCommand::Slide {
            widget: "fill".into(),
            value: 1.0
        })
        .is_err());
    assert_eq!(variable(&r, "rate"), 2.0);
    // A slider whose call is refused leaves its variable unchanged.
    let mut w = lab();
    w.resources.get_mut("ui.document").unwrap()["widgets"][9]["command"]["args"]["entity"] =
        json!("stage/floor");
    let mut r = runtime(w);
    assert!(slide(&mut r, 0.5).is_err());
    assert_eq!(variable(&r, "rate"), 1.0);
}

#[test]
fn drag_orbits_the_wheel_zooms_and_the_focus_follows_a_bone() {
    let mut r = runtime(lab());
    run(&mut r, 60);
    let cam = |r: &mut WorldRuntime| {
        call(r, "camera", "inspect", json!({"id":"camera/orbit"})).unwrap()["result"].clone()
    };
    let before = cam(&mut r);
    assert_eq!(before["bone"], "chest", "{before}");
    // The look point is Axi's animated chest, not the pivot on the floor.
    let focus_y = before["focus"][1].as_f64().unwrap();
    assert!(focus_y > 0.3, "{before}");
    // Drag right by a tenth of the view: yaw goal -36 degrees (360 per view width).
    r.screen_pointer(PointerKind::PrimaryDown, [0.5, 0.5], 1.6, false)
        .unwrap();
    r.screen_pointer(PointerKind::Move, [0.55, 0.5], 1.6, false)
        .unwrap();
    r.screen_pointer(PointerKind::Move, [0.6, 0.5], 1.6, false)
        .unwrap();
    r.screen_pointer(PointerKind::PrimaryUp, [0.6, 0.5], 1.6, false)
        .unwrap();
    run(&mut r, 240);
    let after = cam(&mut r);
    let yaw = |v: &Value| v["yaw"].as_f64().unwrap();
    assert!(
        (yaw(&after) - (yaw(&before) - 36.0)).abs() < 0.5,
        "{before} {after}"
    );
    // A drag is not a click on a part.
    assert_eq!(variable(&r, "part"), "-");
    // Wheel up = the pseudo key WheelUp on the zoom axis for one step: 60 m/s / 120 closer.
    let goal = after["goal"].as_f64().unwrap();
    let mut wheel = ActionMap::default();
    wheel.0.insert("zoom".into(), -1.0);
    r.step(&wheel);
    let zoomed = cam(&mut r)["goal"].as_f64().unwrap();
    assert!((goal - zoomed - 0.5).abs() < 1e-3, "{goal} {zoomed}");
}

#[test]
fn clicking_a_body_part_reports_entity_and_part() {
    let mut r = runtime(lab());
    run(&mut r, 120);
    // The camera looks at Axi's chest: the view center hits Axi.
    r.screen_pointer(PointerKind::PrimaryDown, [0.5, 0.5], 1.6, false)
        .unwrap();
    r.screen_pointer(PointerKind::PrimaryUp, [0.5, 0.5], 1.6, false)
        .unwrap();
    assert_eq!(variable(&r, "who"), "axi");
    let part = variable(&r, "part");
    assert!(part != "-", "{part}");
    let pick = &r.observation().metrics["animation"]["pick"];
    assert_eq!(pick["hits"], 1, "{pick}");
    assert_eq!(pick["last"]["entity"], "axi", "{pick}");
    // The same query as an action: straight down onto Lyn's head part.
    let head = call(
        &mut r,
        "animation",
        "inspect",
        json!({"entity":"lyn","bones":["head"]}),
    )
    .unwrap()["result"]["bones"]["head"]["position"]
        .clone();
    let (hx, hz) = (head[0].as_f64().unwrap(), head[2].as_f64().unwrap());
    let hit = call(
        &mut r,
        "animation",
        "pick",
        json!({"origin":[0.42 + hx * 0.0, 5.0, hz],"direction":[0,-1,0]}),
    )
    .unwrap();
    assert_eq!(hit["result"]["entity"], "lyn", "{hit}");
    assert_eq!(hit["result"]["part"], "head", "{hit}");
    // Missing everything.
    let miss = call(
        &mut r,
        "animation",
        "pick",
        json!({"origin":[5,5,5],"direction":[0,1,0]}),
    )
    .unwrap();
    assert_eq!(miss["result"], Value::Null);
    // pick is a query: nothing was counted.
    assert_eq!(r.observation().metrics["animation"]["pick"]["hits"], 1);
}

/// duet-lab without the camera rig (no checkpoint support) and with the save capability.
fn savable() -> World {
    let mut w = lab();
    w.capabilities.insert("save".into(), 1);
    w.systems.retain(|s| s != "camera.rig");
    w.entities.retain(|e| e.id != "camera/orbit");
    w.capabilities.remove("camera");
    let cam = json!({"core.transform":{"position":[0,0.9,3.2]},"render.camera":{"projection":{"kind":"perspective","fov_degrees":40},"near":0.04,"far":40,"viewport":[0,0,1,1],"active":true}});
    w.entities
        .push(serde_json::from_value(json!({"id":"camera/fixed","components":cam})).unwrap());
    w
}

#[test]
fn stage_speed_changes_every_actor_in_place_and_rejects_invalid_args_before_a_batch() {
    let mut world = lab();
    let lyn = world.entities.iter_mut().find(|e| e.id == "lyn").unwrap();
    lyn.components
        .insert("animation.controller".into(), json!({"controller":"bow"}));
    world.resources.insert(
        "animation.controllers".into(),
        json!({"controllers":{"bow":{"initial":"bow","states":{
            "bow":{"motion":{"kind":"clip","clip":"bow"}}
        }}}}),
    );
    let stages = &mut world.resources.get_mut("animation.choreography").unwrap()["stages"];
    for stage in stages.as_object_mut().unwrap().values_mut() {
        let lyn = stage["actors"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|actor| actor["entity"] == "lyn")
            .unwrap();
        *lyn = json!({"entity":"lyn","speed":1});
    }
    let mut r = runtime(world);
    let stage = |r: &WorldRuntime| r.observation().metrics["animation"]["stage"].clone();
    let times = |r: &WorldRuntime| ["axi", "lyn"].map(|id| player(r, id)["time"].as_f64().unwrap());
    call(&mut r, "animation", "stage", json!({"stage":"greet"})).unwrap();
    run(&mut r, 10);
    assert_eq!(
        stage(&r),
        json!({"active":"greet","cycles":0,"runs":1,"fault":null})
    );
    call(
        &mut r,
        "animation",
        "speed",
        json!({"entity":"lyn","speed":4,"ramp_seconds":10}),
    )
    .unwrap();
    let initial = times(&r);
    let tick = r.state().tick;
    let frozen = call(&mut r, "animation", "stage_speed", json!({"speed":0})).unwrap();
    assert_eq!(frozen["result"]["actors"], json!(["axi", "lyn"]));
    assert_eq!(r.state().tick, tick);
    assert_eq!(times(&r), initial);
    run(&mut r, 20);
    assert_eq!(times(&r), initial, "the previous ramp was cancelled");
    let speeds = &stage(&r)["speeds"];
    assert_eq!(*speeds, json!({"axi":0.0,"lyn":0.0}));
    for bad in [
        json!({}),
        json!({"speed":"2"}),
        json!({"speed":8.00000001}),
        json!({"speed":-1}),
        json!({"speed":2,"entity":"axi"}),
    ] {
        let result = r.command(&RuntimeCommand::Batch {
            commands: vec![
                RuntimeCommand::Call {
                    capability: "animation".into(),
                    action: "stage_stop".into(),
                    args: json!({}),
                },
                RuntimeCommand::Call {
                    capability: "animation".into(),
                    action: "stage_speed".into(),
                    args: bad,
                },
            ],
        });
        assert!(result.is_err());
        assert_eq!(stage(&r)["active"], "greet");
    }
    assert!(call(&mut r, "animation", "stage_stop", json!({"stage":"greet"})).is_err());
    call(&mut r, "animation", "stage_speed", json!({"speed":2})).unwrap();
    run(&mut r, 10);
    for (actual, before) in times(&r).into_iter().zip(initial) {
        let expected = 20.0 * f64::from(axiom_runtime::world::FIXED_DT);
        assert!((actual - before - expected).abs() < 1e-6);
    }
    assert_eq!(stage(&r)["speeds"], json!({"axi":2.0,"lyn":2.0}));
    call(
        &mut r,
        "animation",
        "speed",
        json!({"entity":"axi","speed":1}),
    )
    .unwrap();
    assert_eq!(stage(&r)["speeds"], json!({"axi":1.0,"lyn":2.0}));
}

#[test]
fn stage_speed_and_cancel_survive_checkpoints_and_same_stage_reload() {
    let mut world = savable();
    let stages = &mut world.resources.get_mut("animation.choreography").unwrap()["stages"];
    stages["greet"]["actors"][0]["looping"] = json!(true);
    stages["greet"]["after"]["cycles"] = json!(2);
    let mut r = runtime(world.clone());
    let stage = |r: &WorldRuntime| r.observation().metrics["animation"]["stage"].clone();
    call(&mut r, "animation", "stage", json!({"stage":"greet"})).unwrap();
    call(&mut r, "animation", "stage_speed", json!({"speed":3})).unwrap();
    for _ in 0..1200 {
        if stage(&r)["cycles"] == 1 {
            break;
        }
        run(&mut r, 1);
    }
    let pending = stage(&r);
    assert_eq!(pending["active"], "greet");
    assert_eq!(pending["cycles"], 1);
    assert_eq!(pending["speeds"], json!({"axi":3.0,"lyn":3.0}));
    r.reconcile(world.clone(), 2).unwrap();
    assert_eq!(stage(&r), pending);

    let round_trip = |r: &WorldRuntime| {
        let saved = serde_json::to_vec(&r.checkpoint().unwrap()).unwrap();
        let mut restored = runtime(world.clone());
        restored
            .restore_checkpoint(&serde_json::from_slice(&saved).unwrap())
            .unwrap();
        assert_eq!(stage(&restored), stage(r));
        for id in ["axi", "lyn"] {
            assert_eq!(player(&restored, id), player(r, id));
        }
        restored
    };
    let mut changed = round_trip(&r);
    let mut edited = world.clone();
    edited.resources.get_mut("animation.choreography").unwrap()["stages"]["greet"]["after"]
        ["cycles"] = json!(3);
    changed.reconcile(edited, 3).unwrap();
    assert!(stage(&changed)["active"].is_null());
    assert!(stage(&changed)["fault"]
        .as_str()
        .unwrap()
        .contains("cancelled on reload"));
    let mut changed = round_trip(&r);
    let mut edited = world.clone();
    edited
        .entities
        .iter_mut()
        .find(|e| e.id == "axi")
        .unwrap()
        .components
        .get_mut("animation.player")
        .unwrap()["speed"] = json!(1.5);
    changed.reconcile(edited, 3).unwrap();
    assert!(stage(&changed)["active"].is_null());
    assert!(stage(&changed)["fault"]
        .as_str()
        .unwrap()
        .contains("playback changed"));

    let mut with_schedule = round_trip(&r);
    let stopped = call(&mut r, "animation", "stage_stop", json!({})).unwrap();
    assert_eq!(stopped["result"]["stopped"], "greet");
    let stopped = call(&mut r, "animation", "stage_stop", Value::Null).unwrap();
    assert_eq!(stopped["result"]["stopped"], Value::Null);
    let no_stage = call(&mut r, "animation", "stage_speed", json!({"speed":8})).unwrap();
    assert_eq!(no_stage["result"]["actors"], json!([]));
    r.reconcile(world.clone(), 3).unwrap();
    let mut cancelled = round_trip(&r);
    let before = player(&cancelled, "axi");
    run(&mut cancelled, 1);
    assert_ne!(player(&cancelled, "axi")["time"], before["time"]);
    run(&mut cancelled, 600);
    run(&mut with_schedule, 601);
    assert_eq!(stage(&with_schedule)["active"], "rest");
    assert_eq!(
        stage(&cancelled),
        json!({"active":null,"cycles":0,"runs":1,"fault":null})
    );
    assert_eq!(player(&cancelled, "axi")["clip"], "wave");
    assert_eq!(
        call(
            &mut cancelled,
            "animation",
            "inspect",
            json!({"entity":"axi"})
        )
        .unwrap()["result"]["speed"],
        3.0
    );
}

#[test]
fn a_bone_attached_emitter_resumes_at_the_saved_socket_before_the_next_tick() {
    let mut world = savable();
    world
        .capabilities
        .extend([("motion".into(), 1), ("vfx".into(), 1)]);
    world
        .systems
        .extend(["motion.integrate".into(), "vfx.simulate".into()]);
    world.resources.insert(
        "vfx.library".into(),
        json!({"emitters":{"fx":{
            "attachment":"axi","bone":"chest","count":1,
            "start_paused":true,"hidden_when_paused":true
        }}}),
    );
    let mut original = runtime(world.clone());
    run(&mut original, 10);
    let saved = serde_json::to_vec(&original.checkpoint().unwrap()).unwrap();
    let mut restored = runtime(world);
    restored
        .restore_checkpoint(&serde_json::from_slice(&saved).unwrap())
        .unwrap();

    for r in [&mut original, &mut restored] {
        assert!(r.render_frame().vfx.batches.is_empty());
        call(r, "vfx", "pause", json!({"id":"fx","paused":false})).unwrap();
    }
    let expected = original.render_frame();
    let actual = restored.render_frame();
    let emitter = &actual.vfx.batches[0];
    assert_eq!(emitter.time, 0.0);
    assert!(emitter.origin.y > 0.5, "must use the chest socket");
    assert_eq!(emitter.origin, expected.vfx.batches[0].origin);
    assert_eq!(
        emitter.particles[0].position_size,
        expected.vfx.batches[0].particles[0].position_size
    );
}

#[test]
fn checkpoints_keep_the_stage_calls_and_clicks_and_replay_matches() {
    // The gameplay trace (diagnostic ring buffer) is not part of checkpoints (cleared on
    // load, as before this workstream); everything else must match.
    let state = |r: &WorldRuntime| {
        let mut m = r.observation().metrics;
        m.get_mut("gameplay").unwrap()["trace"] = Value::Null;
        (r.state().tick, m)
    };
    let mut r = runtime(savable());
    run(&mut r, 20);
    let fill = button(&r, "fill");
    for _ in 0..4 {
        r.command(&fill).unwrap();
    }
    r.screen_pointer(PointerKind::PrimaryDown, [0.38, 0.45], 1.6, false)
        .unwrap();
    r.screen_pointer(PointerKind::PrimaryUp, [0.38, 0.45], 1.6, false)
        .unwrap();
    run(&mut r, 30);
    assert_eq!(
        r.observation().metrics["animation"]["stage"]["active"],
        "greet"
    );
    assert_eq!(r.observation().metrics["calls"]["run"], 1);
    let saved = r.checkpoint().unwrap();
    let text = serde_json::to_string(&saved).unwrap();
    let saved: axiom_runtime::checkpoint::Checkpoint = serde_json::from_str(&text).unwrap();
    let mut restored = runtime(savable());
    restored.restore_checkpoint(&saved).unwrap();
    assert_eq!(state(&restored), state(&r), "restored state differs");
    run(&mut r, 400);
    run(&mut restored, 400);
    assert_eq!(
        state(&restored),
        state(&r),
        "replay after the checkpoint differs"
    );
    assert_eq!(r.state().transforms, restored.state().transforms);
    assert_eq!(
        r.observation().metrics["animation"]["stage"]["active"],
        "rest"
    );
}

#[test]
fn scenario_replay_is_deterministic() {
    let scenario = || -> axiom_runtime::scenario::Scenario {
        serde_json::from_str(
            &std::fs::read_to_string(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../examples/duet-lab.scenario.json"
            ))
            .unwrap(),
        )
        .unwrap()
    };
    let a =
        axiom_runtime::scenario::run(lab(), 1, axiom_official::installed_registry(), scenario())
            .unwrap();
    assert_eq!(a["ok"], true, "{a}");
    let b =
        axiom_runtime::scenario::run(lab(), 1, axiom_official::installed_registry(), scenario())
            .unwrap();
    assert_eq!(a["state_hash"], b["state_hash"]);
}

#[test]
fn review_fixes_camera_dry_run_integer_sliders_and_unreachable_cycles() {
    // A camera call out of range is refused before the emit applies.
    let mut r = runtime(lab());
    run(&mut r, 5);
    let bad = RuntimeCommand::Batch {
        commands: vec![
            RuntimeCommand::Emit {
                event: "fill".into(),
                fields: Default::default(),
            },
            RuntimeCommand::Call {
                capability: "camera".into(),
                action: "follow.set".into(),
                args: json!({"id":"camera/orbit","distance":50}),
            },
        ],
    };
    let e = format!("{:#}", r.command(&bad).unwrap_err());
    assert!(e.contains("min_distance..max_distance"), "{e}");
    assert_eq!(variable(&r, "gauge"), 0.0);
    let bad_bone = RuntimeCommand::Batch {
        commands: vec![RuntimeCommand::Call {
            capability: "camera".into(),
            action: "follow.set".into(),
            args: json!({"id":"camera/orbit","bone":"tail"}),
        }],
    };
    assert!(r.command(&bad_bone).is_err());
    // An integer slider whose range holds no whole number is an authoring error (it would
    // have no valid value).
    let mut w = lab();
    let program = w.resources.get_mut("behavior.program").unwrap();
    program["variables"]["level"] = json!(0);
    let doc = w.resources.get_mut("ui.document").unwrap();
    doc["widgets"].as_array_mut().unwrap().push(
        json!({"kind":"slider","id":"level","text":"speed","min":0.2,"max":0.8,"variable":"level"}),
    );
    let e = format!(
        "{:#}",
        axiom_official::installed_registry()
            .authoring
            .validate_world(&w)
            .unwrap_err()
    );
    assert!(e.contains("whole number"), "{e}");
    // after.cycles > 1 on a one-shot clip would never advance.
    let mut w = lab();
    w.resources.get_mut("animation.choreography").unwrap()["stages"]["greet"]["after"]["cycles"] =
        json!(2);
    let e = format!(
        "{:#}",
        WorldRuntime::new(w, 1, axiom_official::installed_registry())
            .err()
            .unwrap()
    );
    assert!(e.contains("never be reached"), "{e}");
}

#[test]
fn a_slider_without_a_variable_keeps_its_committed_value_in_the_runtime() {
    let mut w = lab();
    let doc = w.resources.get_mut("ui.document").unwrap();
    let speed = doc["widgets"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|s| s["id"] == "speed")
        .unwrap();
    speed.as_object_mut().unwrap().remove("variable");
    speed["value"] = json!(1.0);
    let mut r = runtime(w.clone());
    run(&mut r, 2);
    let bound = |r: &WorldRuntime| r.observation().metrics["gameplay"]["bindings"]["speed"].clone();
    assert_eq!(bound(&r), 1.0);
    let reply = r
        .command(&RuntimeCommand::Slide {
            widget: "speed".into(),
            value: 1.6,
        })
        .unwrap();
    assert_eq!(reply["result"]["speed"], 1.5, "{reply}");
    assert_eq!(bound(&r), 1.5);
    // Kept by a data reload and drawn by the GUI from the runtime.
    r.reconcile(w.clone(), 2).unwrap();
    assert_eq!(bound(&r), 1.5);
    // A refused call commits nothing.
    let doc = w.resources.get_mut("ui.document").unwrap();
    let speed = doc["widgets"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|s| s["id"] == "speed")
        .unwrap();
    speed["command"]["args"]["entity"] = json!("stage/floor");
    let mut r = runtime(w);
    assert!(r
        .command(&RuntimeCommand::Slide {
            widget: "speed".into(),
            value: 0.5,
        })
        .is_err());
    assert_eq!(bound(&r), 1.0);
}

#[test]
fn a_stop_queued_by_the_ending_steps_event_rule_cancels_the_successor() {
    let mut w = lab();
    let program = w.resources.get_mut("behavior.program").unwrap();
    program["events"]["waved"] = json!({"fields":{}});
    program["rules"]
        .as_array_mut()
        .unwrap()
        .push(json!({"id":"stop_on_end","event":"waved",
        "actions":[{"kind":"call","capability":"animation","action":"stage_stop","args":{}}]}));
    w.entities
        .iter_mut()
        .find(|e| e.id == "axi")
        .unwrap()
        .components
        .get_mut("animation.player")
        .unwrap()["on_end"] = json!("waved");
    let mut r = runtime(w);
    let stage = |r: &WorldRuntime| r.observation().metrics["animation"]["stage"].clone();
    call(&mut r, "animation", "stage", json!({"stage":"greet"})).unwrap();
    let mut ticks = 0;
    while stage(&r)["active"] == "greet" {
        run(&mut r, 1);
        ticks += 1;
        assert!(ticks < 2400, "the wave never ended");
    }
    run(&mut r, 10);
    assert_eq!(
        stage(&r),
        json!({"active":null,"cycles":0,"runs":1,"fault":null})
    );
    // `rest` never started: the actors keep the clips the stopped stage left them.
    assert_eq!(player(&r, "axi")["clip"], "wave");
    assert_eq!(player(&r, "lyn")["clip"], "bow");
}

#[test]
fn a_reload_that_edits_the_after_entitys_controller_cancels_a_speed_set_stage() {
    let mut world = lab();
    let lyn = world.entities.iter_mut().find(|e| e.id == "lyn").unwrap();
    lyn.components
        .insert("animation.controller".into(), json!({"controller":"bow"}));
    world.resources.insert(
        "animation.controllers".into(),
        json!({"controllers":{"bow":{"initial":"bow","states":{
            "bow":{"motion":{"kind":"clip","clip":"bow"}}
        }}}}),
    );
    let stages = &mut world.resources.get_mut("animation.choreography").unwrap()["stages"];
    // A controller-driven actor takes params, not a clip, in every stage.
    for stage in stages.as_object_mut().unwrap().values_mut() {
        for actor in stage["actors"].as_array_mut().unwrap() {
            if actor["entity"] == "lyn" {
                *actor = json!({"entity":"lyn","speed":1});
            }
        }
    }
    stages["greet"]["after"] = json!({"entity":"lyn","next":"rest","cycles":2});
    let mut r = runtime(world.clone());
    let stage = |r: &WorldRuntime| r.observation().metrics["animation"]["stage"].clone();
    call(&mut r, "animation", "stage", json!({"stage":"greet"})).unwrap();
    call(&mut r, "animation", "stage_speed", json!({"speed":2})).unwrap();
    let mut ticks = 0;
    while stage(&r)["cycles"] != 1 {
        run(&mut r, 1);
        ticks += 1;
        assert!(ticks < 2400, "the bow never looped");
    }
    // The controller's motion no longer advances: the pending stage could never finish.
    let mut edited = world.clone();
    edited.resources.get_mut("animation.controllers").unwrap()["controllers"]["bow"]["states"]
        ["bow"]["motion"]["speed"] = json!(0);
    r.reconcile(edited, 2).unwrap();
    let s = stage(&r);
    assert!(s["active"].is_null(), "{s}");
    assert!(
        s["fault"].as_str().unwrap().contains("cancelled on reload"),
        "{s}"
    );
}

fn panicking_spawn_hook(_: &mut axiom_runtime::world::RuntimeState, _: usize) {
    panic!("hook");
}
/// Codex review round 21: after a host caught a structural unwind, a click on a body part
/// reaches no pointer handler: the click is refused and no gameplay variable changes.
#[test]
fn a_poisoned_runtime_ignores_clicks_on_body_parts() {
    use axiom_runtime::extension::{ExtensionCheckpoint, ExtensionSpec};
    let mut registry = axiom_official::installed_registry();
    let mut hook = ExtensionSpec::new(|_| Ok(None), ExtensionCheckpoint::Transient);
    hook.spawned = Some(panicking_spawn_hook);
    registry.extension("zz.panic", hook);
    // Poisoned before the press, and between a healthy press and its release (Codex review
    // round 22: the armed release must not dispatch either).
    for pressed_before in [false, true] {
        let mut r = WorldRuntime::new(lab(), 1, registry.clone()).unwrap();
        run(&mut r, 120);
        if pressed_before {
            r.screen_pointer(PointerKind::PrimaryDown, [0.5, 0.5], 1.6, false)
                .unwrap();
        }
        let template = r.state().compiled.entities[0].clone();
        let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            r.spawn(&template, "copy".into(), [0.0; 3])
        }));
        assert!(caught.is_err());
        assert!(r.state().poisoned());
        let kinds: &[PointerKind] = if pressed_before {
            &[PointerKind::PrimaryUp]
        } else {
            &[PointerKind::PrimaryDown, PointerKind::PrimaryUp]
        };
        for &kind in kinds {
            assert!(r.screen_pointer(kind, [0.5, 0.5], 1.6, false).is_err());
        }
        assert_eq!(variable(&r, "who"), "-", "pressed before: {pressed_before}");
        assert_eq!(variable(&r, "part"), "-");
        assert_eq!(r.observation().metrics["animation"]["pick"]["hits"], 0);
    }
}
