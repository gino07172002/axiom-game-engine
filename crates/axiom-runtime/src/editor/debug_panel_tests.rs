//! The Event Trace as an Axiom UI panel (plan M9): input through egui, the rows and the picture.
use super::panel_tests::{colored, picture, Harness};
use crate::world::ActionMap;
use egui::{pos2, Event, Key, Modifiers};

/// Entries of the trace whose row is on screen.
fn traced(h: &Harness) -> Vec<u64> {
    let seq = |key: &String| key.strip_prefix("trace:row:")?.parse().ok();
    let mut shown: Vec<u64> = h.editor.rects.keys().filter_map(seq).collect();
    shown.sort();
    shown
}

fn emit(h: &mut Harness, count: usize) {
    for _ in 0..count {
        let event = axiom_core::gameplay::RuntimeCommand::Emit {
            event: "thanks".into(),
            fields: Default::default(),
        };
        h.runtime.command(&event).unwrap();
        h.runtime.step(&ActionMap::default());
        h.editor.debug.collect(&h.runtime, true);
    }
}

#[test]
fn the_trace_is_filtered_paused_and_picked_from_its_panel() {
    use super::debug::TraceKind;
    let mut h = Harness::played("window.trace");
    let entry = |h: &Harness, kind| {
        let trace = &h.editor.debug.trace;
        let mut entries = (1..=trace.len() as u64).filter_map(|seq| trace.get(seq));
        entries.rfind(|e| e.kind == kind).unwrap().seq
    };
    let (state, event) = (entry(&h, TraceKind::State), entry(&h, TraceKind::Event));
    let place = |seq| format!("trace:row:{seq}");
    assert!(traced(&h).contains(&state) && traced(&h).contains(&event));
    // Only a row about an object is a link, and only for a whole click on it.
    let tick = h.editor.debug.trace.get(state).unwrap().tick;
    h.click(h.at(&format!("trace:tick:{tick}")));
    h.click(h.at(&place(event)));
    h.press(h.at(&place(state)), true);
    h.press(h.at(&place(event)), false);
    h.frame();
    assert_eq!(h.editor.selected, None);
    assert!(!h.editor.error, "{}", h.editor.status);
    h.click(h.at(&place(state)));
    assert_eq!(h.editor.selected.as_deref(), Some("npc/lumi"));
    // Typing filters; a filter set by a command shows in the field and is typed on from.
    h.click(h.at("trace:text"));
    h.run(vec![Event::Text("GRE".into()), Event::Text("et".into())]);
    assert_eq!(h.editor.debug.trace.text, "GREet");
    h.frame();
    assert_eq!(traced(&h), [state]);
    (h.editor.run_command_with("trace.filter", Some("text=near"))).unwrap();
    h.frame();
    h.key(Key::End, Modifiers::NONE);
    h.run(vec![Event::Text("_l".into())]);
    assert_eq!(h.editor.debug.trace.text, "near_l");
    h.frame();
    assert_eq!(traced(&h), [event]);
    h.key(Key::Escape, Modifiers::NONE);
    h.frame();
    assert!(!h.keyboard);
    // Pause: what the button does next is what its tooltip says.
    let pause = h.at("trace:pause");
    let tip = |h: &mut Harness| {
        h.run(vec![Event::PointerMoved(pos2(5.0, 5.0))]);
        h.run(vec![Event::PointerMoved(pause)]);
        for _ in 0..60 {
            h.frame();
        }
        h.editor.panels.tooltip("trace")
    };
    assert_eq!(tip(&mut h).as_deref(), Some("Pause (trace.pause)"));
    h.click(pause);
    assert!(h.editor.debug.trace.paused);
    assert_eq!(tip(&mut h).as_deref(), Some("Resume (trace.pause)"));
    h.click(h.at("trace:clear"));
    assert_eq!((h.editor.debug.trace.len(), traced(&h)), (0, vec![]));
}

#[test]
fn the_trace_follows_its_end_and_is_idle_without_events() {
    let mut h = Harness::played("window.trace");
    emit(&mut h, 60);
    h.frame();
    let last = h.editor.debug.trace.len() as u64;
    assert_eq!(traced(&h).last(), Some(&last));
    let at = h.at(&format!("trace:row:{last}"));
    h.wheel(at, 5.0);
    h.frame();
    let before = traced(&h);
    assert!(!before.contains(&last), "scrolled up");
    emit(&mut h, 5);
    h.frame();
    assert_eq!(traced(&h), before, "new events do not move what is read");
    h.wheel(at, -1000.0);
    emit(&mut h, 1);
    h.frame();
    assert_eq!(
        traced(&h).last(),
        Some(&(h.editor.debug.trace.len() as u64))
    );
    h.run(vec![Event::PointerMoved(pos2(5.0, 5.0))]);
    h.frame();
    h.editor.panels.mark_drawn();
    let fills = h.editor.panels.fills("trace");
    for _ in 0..30 {
        h.editor.debug.collect(&h.runtime, true);
        h.frame();
    }
    assert!(!h.editor.panels.stale("trace"));
    assert_eq!(h.editor.panels.fills("trace"), fills);
    emit(&mut h, 1);
    h.frame();
    assert!(h.editor.panels.stale("trace"));
}

#[test]
fn the_trace_is_drawn_in_its_colours() {
    let mut h = Harness::played("window.trace");
    h.editor.run_command("trace.pause").unwrap();
    let Some((pixels, draws)) = picture(&mut h, "trace") else {
        return;
    };
    assert_eq!(draws[3], 0, "nothing new: {draws:?}");
    for (key, color) in [
        ("trace:kind:rule", super::theme::PREFAB),
        ("trace:kind:package", super::theme::SUCCESS),
        ("trace:pause", super::theme::ACCENT_SOFT),
    ] {
        let count = colored(&h, &pixels, h.editor.rects[key], color);
        assert!(count > 8, "{key}: {count}");
    }
    let state = traced(&h).pop().unwrap();
    let row = h.editor.rects[&format!("trace:row:{state}")];
    assert!(
        colored(&h, &pixels, row, super::theme::ACCENT) > 8,
        "its object"
    );
}
