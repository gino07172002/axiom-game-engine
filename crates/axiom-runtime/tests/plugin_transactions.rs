//! Authoring transactions on plugin-owned content (engine separation M5, AI-03): preview,
//! compare-and-swap, undo and durable request receipts behave for a component an optional
//! plugin registers (`core.health`, `axiom.stats`) exactly as for engine components, and the
//! live runtime follows the committed revisions.
use axiom_core::{local::Target, CoreEdit, Edit, Entity, Request, Store, World};
use axiom_runtime::world::WorldRuntime;
use serde_json::{json, Value};

fn world() -> World {
    let mut w = World::empty("tx");
    let mut hero = Entity::new("hero");
    hero.set("core.transform", json!({"position":[0.0,0.0,0.0]}))
        .unwrap();
    hero.set("core.health", json!({"value":100.0,"max":100.0}))
        .unwrap();
    w.entities.push(hero);
    w
}
fn store() -> Store {
    Store::memory_with(axiom_official::installed_registry().authoring, world()).unwrap()
}
fn set_hp(value: f32) -> Vec<Edit> {
    vec![Edit::Core(CoreEdit::SetField {
        target: Target::Entity { id: "hero".into() },
        field: "/components/core.health/value".into(),
        value: json!(value),
    })]
}
fn hp(store: &Store) -> Value {
    store
        .current()
        .unwrap()
        .1
        .entity("hero")
        .unwrap()
        .components["core.health"]["value"]
        .clone()
}
fn once(id: &str, request: Request) -> Request {
    Request::Execute {
        request_id: id.into(),
        runtime_session: None,
        request: Box::new(request),
    }
}

#[test]
fn preview_cas_and_undo_on_a_plugin_owned_component() {
    let mut s = store();
    // Preview validates without writing.
    let preview = s
        .execute(Request::Preview {
            expected_rev: Some(1),
            edits: set_hp(40.0),
        })
        .unwrap();
    assert_eq!(s.revision().unwrap(), 1, "{preview}");
    assert_eq!(hp(&s), json!(100.0));
    // An invalid value (above max) is refused by preview and apply alike, writing nothing.
    for request in [
        Request::Preview {
            expected_rev: Some(1),
            edits: set_hp(500.0),
        },
        Request::Apply {
            expected_rev: Some(1),
            edits: set_hp(500.0),
        },
    ] {
        assert!(s.execute(request).is_err());
        assert_eq!(s.revision().unwrap(), 1);
    }
    // Compare-and-swap: a stale expected revision is refused.
    s.execute(Request::Apply {
        expected_rev: Some(1),
        edits: set_hp(40.0),
    })
    .unwrap();
    assert_eq!(s.revision().unwrap(), 2);
    let stale = s.execute(Request::Apply {
        expected_rev: Some(1),
        edits: set_hp(10.0),
    });
    assert!(stale.is_err());
    assert_eq!(hp(&s), json!(40.0));
    // Undo (restore the world of revision 1) appends a revision; history is never rewritten,
    // and it is CAS-checked.
    assert!(s
        .execute(Request::Undo {
            rev: 1,
            expected_rev: Some(1),
        })
        .is_err());
    s.execute(Request::Undo {
        rev: 1,
        expected_rev: Some(2),
    })
    .unwrap();
    assert_eq!(s.revision().unwrap(), 3);
    assert_eq!(hp(&s), json!(100.0));
    // The live runtime follows each committed revision through the plugin's hot reload.
    let mut r = WorldRuntime::new(
        s.current().unwrap().1,
        3,
        axiom_official::installed_registry(),
    )
    .unwrap();
    s.execute(Request::Apply {
        expected_rev: Some(3),
        edits: set_hp(55.0),
    })
    .unwrap();
    r.reconcile(s.current().unwrap().1, 4).unwrap();
    let column = r
        .state()
        .extension::<axiom_core::health::HealthColumn>(axiom_core::health::KEY)
        .unwrap();
    assert_eq!(column.get(0).map(|h| h.value), Some(55.0));
}

#[test]
fn durable_receipts_replay_plugin_edits_once() {
    let mut s = store();
    let request = once(
        "hp-40",
        Request::Apply {
            expected_rev: Some(1),
            edits: set_hp(40.0),
        },
    );
    let first = s.execute(request.clone()).unwrap();
    // The retry returns the original receipt and writes nothing more.
    assert_eq!(s.execute(request).unwrap(), first);
    assert_eq!(s.revision().unwrap(), 2);
    // The same request id with another payload is a conflict, not a second write.
    let other = once(
        "hp-40",
        Request::Apply {
            expected_rev: Some(2),
            edits: set_hp(10.0),
        },
    );
    assert!(s.execute(other).is_err());
    assert_eq!(s.revision().unwrap(), 2);
    assert_eq!(hp(&s), json!(40.0));
    // A failed request under a receipt id does not burn the id: the corrected retry applies.
    let bad = once(
        "hp-fix",
        Request::Apply {
            expected_rev: Some(9),
            edits: set_hp(30.0),
        },
    );
    assert!(s.execute(bad).is_err());
    let good = once(
        "hp-fix",
        Request::Apply {
            expected_rev: Some(2),
            edits: set_hp(30.0),
        },
    );
    s.execute(good.clone()).unwrap();
    s.execute(good).unwrap();
    assert_eq!(s.revision().unwrap(), 3);
    assert_eq!(hp(&s), json!(30.0));
}
