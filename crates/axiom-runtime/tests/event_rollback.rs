//! Cross-plugin event delivery is one transaction (engine separation COM-03): when one native
//! consumer of a pending batch fails, what the consumers before it wrote (here: into a runtime
//! extension) is discarded, the batch stays pending, and the retry after the consumer is
//! repaired applies it exactly once.
use axiom_core::{gameplay::Scalar, NativeEvent, SystemDescriptor, World};
use axiom_runtime::{
    events::Envelope,
    extension::{ExtensionCheckpoint, ExtensionSpec, ExtensionState},
    world::{ActionMap, RuntimeRegistry, RuntimeState, RuntimeSystem, WorldRuntime},
};
use serde_json::json;
use std::{any::Any, collections::BTreeMap};

const KEY: &str = "test.pings";

/// What each consumer has applied, shared through an extension (state, so it is staged).
#[derive(Clone, Default)]
struct Pings {
    a: Vec<i64>,
    b: Vec<i64>,
}
fn pings(state: &RuntimeState) -> &Pings {
    state.extension::<Pings>(KEY).unwrap()
}

/// Publishes `ping.sent {n: tick}` on ticks 1 and 2 (the tick advances before systems step).
struct Sender;
impl RuntimeSystem for Sender {
    fn checkpoint_supported(&self) -> bool {
        true
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn step(&mut self, state: &mut RuntimeState, _: &ActionMap) {
        let tick = state.tick;
        if tick < 3 {
            state.events.publish(
                "ping.send",
                "ping.sent",
                tick,
                [("n".into(), Scalar::Int(tick as i64))].into(),
            );
        }
    }
}
/// Records every delivered `n`; consumer `ping.b` fails while the world title is `broken`.
struct Listener(&'static str);
impl RuntimeSystem for Listener {
    fn checkpoint_supported(&self) -> bool {
        true
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn step(&mut self, _: &mut RuntimeState, _: &ActionMap) {}
    fn receive_events(&self, state: &mut RuntimeState, events: &[Envelope]) -> anyhow::Result<()> {
        if self.0 == "ping.b" && state.compiled.source.title == "panicky" {
            // A structural batch whose hook panics, caught here: the consumer reports success.
            let template = state.compiled.entities[0].clone();
            let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                state.spawn(&template, "copy".into(), [0.0; 3])
            }));
            assert!(caught.is_err());
            return Ok(());
        }
        anyhow::ensure!(
            !(self.0 == "ping.b" && state.compiled.source.title == "broken"),
            "ping.b is broken"
        );
        let values = events
            .iter()
            .map(|e| match e.fields["n"] {
                Scalar::Int(n) => n,
                _ => unreachable!(),
            })
            .collect::<Vec<_>>();
        let pings = state.extension_mut::<Pings>(KEY).unwrap();
        match self.0 {
            "ping.a" => pings.a.extend(values),
            _ => pings.b.extend(values),
        }
        Ok(())
    }
}

fn registry() -> RuntimeRegistry {
    let mut r = axiom_runtime::base_registry();
    r.authoring.capabilities.insert("ping".into(), 1);
    r.extension(
        KEY,
        ExtensionSpec::new(
            |_| Ok(Some(Box::new(Pings::default()) as Box<dyn ExtensionState>)),
            ExtensionCheckpoint::Refused,
        ),
    );
    for (id, phase) in [("ping.send", 10), ("ping.a", 20), ("ping.b", 30)] {
        r.authoring.systems.insert(
            id.into(),
            SystemDescriptor {
                id: id.into(),
                capability: "ping".into(),
                phase,
                reads: vec![],
                writes: vec![],
                after: vec![],
            },
        );
    }
    r.factories
        .insert("ping.send".into(), |_| Ok(Box::new(Sender)));
    r.factories
        .insert("ping.a".into(), |_| Ok(Box::new(Listener("ping.a"))));
    r.factories
        .insert("ping.b".into(), |_| Ok(Box::new(Listener("ping.b"))));
    r.authoring.event_consumers.insert("ping.a".into());
    r.authoring.event_consumers.insert("ping.b".into());
    r.authoring.native_events.insert(
        "ping.sent".into(),
        NativeEvent {
            version: 1,
            publisher: "ping.send".into(),
            fields: BTreeMap::from([("n".into(), axiom_core::gameplay::ScalarType::Int)]),
        },
    );
    r
}

/// Package `t.src` exports `ping.sent`; the root imports it for `ping.a`, `t.b` for `ping.b`.
fn world(title: &str) -> World {
    let import = |consumer: &str| json!({"events":{"ping.sent":{"version":1,"consumer":consumer,"fields":{"n":"int"},"package":"t.src"}}});
    let package = |deps: serde_json::Value,
                   exports: serde_json::Value,
                   imports: serde_json::Value| {
        json!({"content_version":1,"fingerprint":"0123456789abcdef","dependencies":deps,"exports":exports,"imports":imports})
    };
    let mut w: World = serde_json::from_value(json!({
        "schema_version": 2,
        "id": "pings",
        "title": title,
        "capabilities": {"core": 1, "ping": 1},
        "systems": ["ping.send", "ping.a", "ping.b"],
        "packages": {"root": "t.root", "packages": {
            "t.src": package(json!({}), json!({"events":{"ping.sent":{"version":1,"fields":{"n":"int"},"publisher":"ping.send"}}}), json!({})),
            "t.b": package(json!({"t.src":1}), json!({}), import("ping.b")),
            "t.root": package(json!({"t.src":1,"t.b":1}), json!({}), import("ping.a")),
        }}
    }))
    .unwrap();
    w.title = title.into();
    w
}

#[test]
fn a_failing_consumer_discards_the_whole_batch_and_the_retry_applies_it_once() {
    let mut r = WorldRuntime::new(world("broken"), 1, registry()).unwrap();
    r.step(&ActionMap::default());
    // ping.a ran first and succeeded, ping.b failed: nothing of the batch is applied.
    let fault = r.state().events.fault.clone().expect("delivery fault");
    assert!(fault.to_string().contains("ping.b is broken"), "{fault}");
    assert!(pings(r.state()).a.is_empty());
    assert!(pings(r.state()).b.is_empty());
    assert_eq!(r.state().events.pending.len(), 1);
    // A faulted runtime does not advance (no new events, no partial retries).
    let stopped = r.state().tick;
    r.step(&ActionMap::default());
    assert_eq!(r.state().tick, stopped);
    assert!(pings(r.state()).a.is_empty());

    // Repairing the consumer (a content edit) retries the pending batch: each consumer
    // applies it once, then later ticks deliver normally.
    r.reconcile(world("fixed"), 2).unwrap();
    assert_eq!(
        r.state().events.pending.len(),
        1,
        "the held batch moves with the reload"
    );
    r.step(&ActionMap::default());
    assert!(
        r.state().events.fault.is_none(),
        "{:?}",
        r.state().events.fault
    );
    // The held n=1 and this tick's n=2, each applied once by each consumer.
    assert_eq!(pings(r.state()).a, [1, 2]);
    assert_eq!(pings(r.state()).b, [1, 2]);
    for _ in 0..4 {
        r.step(&ActionMap::default());
    }
    assert_eq!(pings(r.state()).a, [1, 2]);
    assert_eq!(pings(r.state()).b, [1, 2]);
    assert!(r.state().events.pending.is_empty());
}

fn panicking_spawn_hook(_: &mut RuntimeState, _: usize) {
    panic!("hook");
}
/// Codex review round 17: a consumer that catches a panic from a structural batch and returns
/// `Ok` hands back a half-applied staging copy; delivery discards it like a failure.
#[test]
fn a_consumer_that_caught_a_batch_panic_does_not_commit_the_batch() {
    let mut registry = registry();
    let mut hook = ExtensionSpec::new(|_| Ok(None), ExtensionCheckpoint::Transient);
    hook.spawned = Some(panicking_spawn_hook);
    registry.extension("zz.panic", hook);
    let mut w = world("panicky");
    w.entities.push(axiom_core::Entity::new("e"));
    let mut r = WorldRuntime::new(w, 1, registry).unwrap();
    r.step(&ActionMap::default());
    let fault = r.state().events.fault.clone().expect("delivery fault");
    assert!(fault.to_string().contains("half-applied"), "{fault}");
    assert!(!r.state().poisoned());
    assert!(!r.state().compiled.indices.contains_key("copy"));
    assert!(pings(r.state()).a.is_empty());
    assert_eq!(r.state().events.pending.len(), 1);
}
