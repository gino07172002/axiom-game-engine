//! The Event Trace and the Profiler as Axiom UI panels (plan M9): input through the shell, the rows
//! and the pictures.
use super::panel_tests::{colored, picture, Harness};
use crate::ui_shell;
use crate::ui_shell::{pos2, Event, Key, Modifiers};
use crate::world::ActionMap;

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
fn delete_in_the_trace_filter_is_no_shortcut() {
    let mut h = Harness::new();
    h.editor.run_command("window.trace").unwrap();
    h.frame();
    h.frame();
    h.delete_in_a_field_is_no_shortcut("trace:text", "stage/crate");
    assert_eq!(h.editor.debug.trace.text, "xb");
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

fn measured(h: &mut Harness) {
    use crate::gpu_timing::{GpuFrame, Section};
    h.runtime.set_system_profiling(true);
    h.runtime.step(&ActionMap::default());
    let profiler = &mut h.editor.debug.profiler;
    profiler.take_systems(&mut h.runtime);
    profiler.gpu_timing = Some(Ok(()));
    profiler.gpu_dropped = 3;
    for i in 0..150 {
        let slow = if i % 40 == 0 { 15.0 } else { 0.0 };
        let phases = [
            ("simulate", 1.5),
            ("extract", 2.0),
            ("render_present", 6.0 + slow),
            ("render_present_acquire_wait", 3.0),
        ];
        profiler.push_frame(&phases, 9.5 + slow + f64::from(i % 7) * 0.3, 2);
        let mut frame = GpuFrame::default();
        for s in Section::ALL {
            frame.ms[s as usize] = 0.2 + s as usize as f32 * 0.3;
            frame.total += frame.ms[s as usize];
        }
        profiler.push_gpu(&frame);
    }
}

/// The values of the panel's body are drawn: the text of its commands is not reachable from
/// here, their colours are.
#[test]
fn the_profiler_draws_its_graph_and_tables() {
    use super::theme::{ACCENT, ERROR, SUCCESS};
    for (tab, alone) in [("profiler", false), ("profiler-tall", true)] {
        let mut h = Harness::played("window.profiler");
        measured(&mut h);
        if alone {
            h.alone("profiler");
        }
        let Some((pixels, draws)) = picture(&mut h, tab) else {
            return;
        };
        assert_eq!(draws[3], 0, "nothing measured since: {draws:?}");
        let graph = h.editor.rects["profiler:graph"];
        // The bars are 80% of the colour over the field.
        let over = |c: ui_shell::Color32| {
            let f = super::theme::FIELD;
            let mix = |c: u8, f: u8| ((u32::from(c) * 8 + u32::from(f) * 2) / 10) as u8;
            ui_shell::Color32::from_rgb(mix(c.r(), f.r()), mix(c.g(), f.g()), mix(c.b(), f.b()))
        };
        let (slow, fine) = (
            colored(&h, &pixels, graph, over(ERROR)),
            colored(&h, &pixels, graph, over(SUCCESS)),
        );
        assert!(slow > 40 && fine > slow, "{tab}: {slow} slow, {fine} fine");
        let total = h.editor.rects["profiler:gpu:frame"];
        assert!(colored(&h, &pixels, total, ACCENT) > 8, "{tab}");
    }
}

#[test]
fn the_profiler_runs_its_commands_and_is_drawn_only_for_new_numbers() {
    let mut h = Harness::played("window.profiler");
    measured(&mut h);
    h.frame();
    let tip = |h: &mut Harness, at| {
        h.run(vec![Event::PointerMoved(pos2(5.0, 5.0))]);
        h.run(vec![Event::PointerMoved(at)]);
        for _ in 0..60 {
            h.frame();
        }
        h.editor.panels.tooltip("profiler").unwrap_or_default()
    };
    // What each part means.
    for (key, start) in [
        ("profiler:pause", "Pause (profiler.pause)"),
        ("profiler:reset", "Reset (profiler.reset)"),
        ("profiler:frames", "Main-thread wall time"),
        ("profiler:build", "Debug builds are several times slower"),
        ("profiler:graph", "CPU ms per frame, last 240 frames"),
        (
            "profiler:gpu",
            "Timestamp queries: 150 frames measured, 3 not",
        ),
    ] {
        let at = h.at(key);
        let shown = tip(&mut h, at);
        assert!(shown.starts_with(start), "{key}: {shown}");
    }
    h.run(vec![Event::PointerMoved(pos2(5.0, 5.0))]);
    h.frame();
    h.editor.panels.mark_drawn();
    for _ in 0..30 {
        h.frame();
    }
    assert!(!h.editor.panels.stale("profiler"));
    h.editor
        .debug
        .profiler
        .push_frame(&[("simulate", 1.0)], 2.0, 1);
    h.frame();
    assert!(h.editor.panels.stale("profiler"));
    h.click(h.at("profiler:pause"));
    assert!(h.editor.debug.profiler.paused);
    let at = h.at("profiler:pause");
    assert_eq!(tip(&mut h, at), "Resume (profiler.pause)");
    h.click(h.at("profiler:reset"));
    assert_eq!(
        (h.editor.debug.profiler.len, h.editor.debug.profiler.gpu_len),
        (0, 0)
    );
    // Without a GPU table there is none to point at.
    h.editor.debug.profiler.gpu_timing = None;
    h.frame();
    assert!(!h.editor.rects.contains_key("profiler:gpu"));
}

/// The body is longer than a short dock: the wheel scrolls it.
#[test]
fn the_profiler_body_scrolls() {
    let mut h = Harness::played("window.profiler");
    measured(&mut h);
    h.frame();
    h.frame();
    let body = h.editor.rects["profiler:body"];
    let end = |h: &mut Harness| {
        let sheet = h.editor.panels.rect("profiler", "sheet").unwrap();
        (sheet.height(), h.editor.panels.scrolled("profiler", "body"))
    };
    let (height, at) = end(&mut h);
    assert!(height > body.height() && at == 0.0, "{height} {at}");
    h.wheel(body.center(), -1000.0);
    h.frame();
    let (_, at) = end(&mut h);
    assert!((at - (height - body.height())).abs() < 2.0, "{at}");
}
