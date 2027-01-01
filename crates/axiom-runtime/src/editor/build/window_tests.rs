//! The Build Game dialog: input through the shell, a build it stops, and its picture.
use super::*;
use crate::editor::panel_tests::{colored, picture, Harness};
use crate::ui_shell::{pos2, Event, Key, Modifiers};

fn opened() -> Harness {
    let mut h = Harness::new();
    h.editor.set_build_pack(Some("content/editor-lab".into()));
    h.editor.run_command("file.build_game").unwrap();
    for _ in 0..3 {
        h.frame();
    }
    h
}

/// The place of a control of the dialog now: the window grows with what it says.
fn click(h: &mut Harness, id: &str) {
    h.click(h.at(&format!("build:{id}")));
    h.frame();
}

fn shown(h: &Harness, id: &str) -> bool {
    h.editor.rects.contains_key(&format!("build:{id}"))
}

fn dialog(h: &Harness) -> (&str, &str, bool) {
    let d = h.editor.build.dialog.as_ref().unwrap();
    (&d.out, &d.title, d.force)
}

/// A build that runs until it is cancelled.
fn running(h: &mut Harness) {
    let progress = Arc::new(Progress::default());
    progress.done.store(3, Relaxed);
    progress.total.store(12, Relaxed);
    let shared = progress.clone();
    let job = Job::spawn("build_game", "test", BUILD_TIMEOUT, move |_| {
        while !shared.cancel.load(Relaxed) {
            std::thread::sleep(Duration::from_millis(1));
        }
        Err(anyhow::anyhow!("stopped"))
    });
    h.editor.build.running = Some(Running {
        job: job.unwrap(),
        progress,
        out: "dist/lab".into(),
        rev: 1,
    });
}

#[test]
fn the_dialog_is_filled_with_the_mouse_and_the_keyboard() {
    let mut h = opened();
    let (out, title, force) = dialog(&h);
    assert!(out.starts_with("dist/") && !title.is_empty() && !force);
    let (out, title) = (out.to_owned(), title.to_owned());
    click(&mut h, "out");
    h.key(Key::A, Modifiers::COMMAND);
    h.run(vec![Event::Text("dist/other".into())]);
    // Tab goes on to the next field, and from it to the check box.
    h.key(Key::Tab, Modifiers::NONE);
    h.key(Key::End, Modifiers::NONE);
    h.run(vec![Event::Text(" 2".into())]);
    h.key(Key::Tab, Modifiers::NONE);
    h.key(Key::Space, Modifiers::NONE);
    h.frame();
    assert_eq!(dialog(&h), ("dist/other", &*format!("{title} 2"), true));
    click(&mut h, "force");
    assert!(!dialog(&h).2);
    // Without a folder there is nothing to build.
    click(&mut h, "out");
    h.key(Key::A, Modifiers::COMMAND);
    h.key(Key::Backspace, Modifiers::NONE);
    h.frame();
    click(&mut h, "build");
    assert!(!h.editor.build_running() && h.editor.build.last.is_none());
    assert!(!h.editor.error, "{}", h.editor.status);
    // Closed, and opened again with what a new dialog has.
    click(&mut h, "close");
    assert!(h.editor.build.dialog.is_none() && !shown(&h, "out"));
    h.editor.run_command("file.build_game").unwrap();
    h.frame();
    h.frame();
    assert_eq!(dialog(&h), (&*out, &*title, false));
    h.run(vec![Event::PointerMoved(pos2(5.0, 5.0))]);
    h.frame();
    h.editor.panels.mark_drawn();
    for _ in 0..30 {
        h.frame();
    }
    assert!(!h.editor.panels.stale("build"));
}

#[test]
fn delete_in_the_fields_is_no_shortcut() {
    for field in ["out", "title"] {
        let mut h = opened();
        h.delete_in_a_field_is_no_shortcut(&format!("build:{field}"), "stage/crate");
        let (out, title, _) = dialog(&h);
        assert_eq!(if field == "out" { out } else { title }, "xb");
    }
}

#[test]
fn a_running_build_shows_its_progress_and_is_cancelled() {
    let mut h = opened();
    assert!(shown(&h, "build") && !shown(&h, "cancel"));
    let before = dialog(&h).1.to_owned();
    running(&mut h);
    h.frame();
    h.frame();
    assert!(shown(&h, "progress") && !shown(&h, "build") && !shown(&h, "result"));
    // The build has its values: the fields take no more.
    click(&mut h, "title");
    h.run(vec![Event::Text("x".into())]);
    h.frame();
    assert_eq!(dialog(&h).1, before);
    click(&mut h, "cancel");
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    while h.editor.build_running() {
        assert!(std::time::Instant::now() < deadline);
        h.editor.poll_jobs();
        h.frame();
    }
    assert_eq!(h.editor.build.last.as_ref().unwrap()["state"], "cancelled");
    h.frame();
    h.frame();
    assert!(shown(&h, "result") && shown(&h, "build") && !shown(&h, "open"));
}

#[test]
fn the_dialog_is_drawn() {
    let mut h = opened();
    let Some((pixels, _)) = picture(&mut h, "build") else {
        return;
    };
    let place = |h: &Harness, id: &str| h.editor.rects[&format!("build:{id}")];
    let field = colored(&h, &pixels, place(&h, "out"), super::super::theme::TEXT);
    assert!(field > 20, "the folder's text: {field}");
    let mut h = opened();
    running(&mut h);
    let Some((pixels, _)) = picture(&mut h, "build-running") else {
        return;
    };
    let bar = colored(
        &h,
        &pixels,
        place(&h, "progress"),
        super::super::theme::ACCENT_SOFT,
    );
    assert!(bar > 200, "a quarter of the bar: {bar}");
}
