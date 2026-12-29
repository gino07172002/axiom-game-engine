use super::{
    open_window, App, PreparedRuntime, Renderer, RunOptions, RuntimeRegistry, WorldRuntime,
};
use crate::{
    jobs::{Job, Outcome},
    loading,
    ui_host::UiHost,
};
use anyhow::{anyhow, Result};
use axiom_core::{Author, Store};
use std::{
    collections::HashSet,
    panic::{catch_unwind, AssertUnwindSafe},
    sync::Arc,
    time::{Duration, Instant},
};
use winit::{
    application::ApplicationHandler,
    event::{DeviceEvent, DeviceId, ElementState, WindowEvent},
    event_loop::{ActiveEventLoop, ControlFlow, EventLoop},
    keyboard::PhysicalKey,
    window::{Window, WindowId},
};

const REDRAW_INTERVAL: Duration = Duration::from_millis(34);
// Startup had no time limit. Reserve the watchdog for a stuck build, including on slow
// disks and with cold asset caches in large packs. Closing the window has its own budget.
const STARTUP_TIMEOUT: Duration = Duration::from_secs(24 * 60 * 60);

pub(super) fn run(options: RunOptions, registry: RuntimeRegistry, store: Store) -> Result<()> {
    let event_loop = EventLoop::new()?;
    let mut boot = Boot {
        phase: Phase::Opening(Box::new(Inputs {
            options,
            registry,
            store,
        })),
        error: None,
        held: HashSet::new(),
    };
    let ran = event_loop.run_app(&mut boot);
    match boot.phase {
        Phase::Running(app) => return app.finish(ran),
        Phase::Loading(loading) => {
            loading.job.shutdown_off_thread(Duration::from_secs(1));
        }
        _ => {}
    }
    ran?;
    boot.error.map_or(Ok(()), Err)
}

struct Inputs {
    options: RunOptions,
    registry: RuntimeRegistry,
    store: Store,
}

enum Phase {
    Opening(Box<Inputs>),
    Loading(Box<Loading>),
    Running(Box<App>),
    Closed,
}

struct Boot {
    phase: Phase,
    error: Option<anyhow::Error>,
    /// Held since before the app started, which did not see them go down.
    held: HashSet<PhysicalKey>,
}

struct Loading {
    store: Store,
    window: Arc<Window>,
    renderer: Renderer,
    ui: Option<UiHost>,
    counts: (usize, usize),
    redraw_at: Instant,
    job: Job<Result<Loaded>>,
}

struct Loaded {
    options: RunOptions,
    registry: RuntimeRegistry,
    prepared: PreparedRuntime,
}

impl Loading {
    fn open(event_loop: &ActiveEventLoop, inputs: Inputs) -> Result<Self> {
        let Inputs {
            options,
            registry,
            mut store,
        } = inputs;
        store.set_author(Some(Author::Human));
        let (rev, world) = store.current()?;
        let (window, renderer) = open_window(event_loop, &options, &world.title)?;
        let mut ui = UiHost::draws_on(renderer.config.format)
            .then(|| UiHost::loading(&world.title))
            .transpose()?;
        renderer.draw_loading(&window, ui.as_mut())?;
        let redraw_at = Instant::now() + REDRAW_INTERVAL;

        loading::reset();
        let job = Job::spawn(
            "startup",
            format!("revision {rev}"),
            STARTUP_TIMEOUT,
            move |_| {
                catch_unwind(AssertUnwindSafe(|| {
                    let runtime = WorldRuntime::new(world, rev, registry.clone())?;
                    let prepared = App::prepare_startup(&options, runtime)?;
                    Ok(Loaded {
                        options,
                        registry,
                        prepared,
                    })
                }))
                .unwrap_or_else(|panic| Err(panic_error(panic.as_ref())))
            },
        )?;
        Ok(Self {
            store,
            window,
            renderer,
            ui,
            counts: (0, 0),
            redraw_at,
            job,
        })
    }

    fn redraw(&mut self) -> Result<()> {
        let now = Instant::now();
        if now < self.redraw_at {
            return Ok(());
        }
        self.redraw_at = now + REDRAW_INTERVAL;
        if let Some(ui) = &mut self.ui {
            let counts = loading::counts();
            if counts != self.counts {
                self.counts = counts;
                ui.set_loading_progress(counts);
            }
        }
        self.renderer.draw_loading(&self.window, self.ui.as_mut())
    }

    fn activate(self, loaded: Loaded) -> Result<App> {
        let build_ms = self.job.elapsed().as_secs_f64() * 1000.0;
        let Loaded {
            options,
            registry,
            prepared,
        } = loaded;
        let editor = App::make_editor(
            &options,
            &registry,
            &prepared.runtime.state.compiled.source,
            prepared.runtime.rev,
        );
        let mut app = App::from_runtime(options, registry, self.store, editor, prepared)?;
        if let Some(message) = app.ui.output.first_mut() {
            use std::fmt::Write;
            let _ = write!(message, "  {build_ms:.0} ms");
        }
        app.enable_host()?;
        app.attach_window(self.window, self.renderer)?;
        Ok(app)
    }
}

fn panic_error(panic: &(dyn std::any::Any + Send)) -> anyhow::Error {
    let message = panic
        .downcast_ref::<String>()
        .map(String::as_str)
        .or_else(|| panic.downcast_ref::<&str>().copied())
        .unwrap_or("unknown panic payload");
    anyhow!("panic: {message}")
}

enum Next<T> {
    Wait,
    Ready(T),
    Exit(Result<()>),
}

fn next<T>(closed: bool, outcome: Option<Outcome<Result<T>>>) -> Next<T> {
    if closed {
        return Next::Exit(Ok(()));
    }
    match outcome {
        None => Next::Wait,
        Some(Outcome::Done {
            value: Ok(runtime), ..
        }) => Next::Ready(runtime),
        Some(Outcome::Done {
            value: Err(error), ..
        }) => Next::Exit(Err(error)),
        Some(Outcome::Abandoned { stop }) => {
            Next::Exit(Err(anyhow!("initial runtime build {}", stop.name())))
        }
    }
}

impl Boot {
    fn exit(&mut self, event_loop: &ActiveEventLoop, result: Result<()>) {
        self.error = result.err();
        event_loop.exit();
    }

    fn advance(&mut self, event_loop: &ActiveEventLoop, closed: bool) {
        let Phase::Loading(loading) = &mut self.phase else {
            return;
        };
        let outcome = if closed { None } else { loading.job.poll() };
        match next(closed, outcome) {
            Next::Wait => {}
            Next::Exit(result) => self.exit(event_loop, result),
            Next::Ready(runtime) => {
                let Phase::Loading(loading) = std::mem::replace(&mut self.phase, Phase::Closed)
                else {
                    unreachable!()
                };
                match loading.activate(runtime) {
                    Ok(app) => self.phase = Phase::Running(Box::new(app)),
                    Err(error) => self.exit(event_loop, Err(error)),
                }
            }
        }
    }
}

impl ApplicationHandler for Boot {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if matches!(self.phase, Phase::Opening(_)) {
            let Phase::Opening(inputs) = std::mem::replace(&mut self.phase, Phase::Closed) else {
                unreachable!()
            };
            match Loading::open(event_loop, *inputs) {
                Ok(loading) => self.phase = Phase::Loading(Box::new(loading)),
                Err(error) => self.exit(event_loop, Err(error)),
            }
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        if event_loop.exiting() {
            return;
        }
        match &mut self.phase {
            Phase::Loading(loading) if id == loading.window.id() => match event {
                WindowEvent::CloseRequested => self.advance(event_loop, true),
                WindowEvent::Resized(size) => loading.renderer.resize(size),
                WindowEvent::KeyboardInput { event, .. } => {
                    if event.state == ElementState::Pressed {
                        self.held.insert(event.physical_key);
                    } else {
                        self.held.remove(&event.physical_key);
                    }
                }
                WindowEvent::RedrawRequested => {
                    if let Err(error) = loading.redraw() {
                        self.exit(event_loop, Err(error));
                    }
                }
                _ => {}
            },
            Phase::Running(app) => {
                if let WindowEvent::KeyboardInput {
                    event,
                    is_synthetic,
                    ..
                } = &event
                {
                    // Until such a key goes up or down again, its repeats are not for the app.
                    let again = event.repeat || *is_synthetic;
                    if event.state == ElementState::Pressed && again {
                        if self.held.contains(&event.physical_key) {
                            return;
                        }
                    } else {
                        self.held.remove(&event.physical_key);
                    }
                }
                app.window_event(event_loop, id, event);
            }
            _ => {}
        }
    }

    fn device_event(&mut self, event_loop: &ActiveEventLoop, id: DeviceId, event: DeviceEvent) {
        if let Phase::Running(app) = &mut self.phase {
            app.device_event(event_loop, id, event);
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        if event_loop.exiting() {
            return;
        }
        self.advance(event_loop, false);
        if event_loop.exiting() {
            return;
        }
        match &mut self.phase {
            Phase::Loading(loading) => {
                let now = Instant::now();
                let wake = if now >= loading.redraw_at {
                    loading.window.request_redraw();
                    now + REDRAW_INTERVAL
                } else {
                    loading.redraw_at
                };
                event_loop.set_control_flow(ControlFlow::WaitUntil(wake));
            }
            Phase::Running(app) => app.about_to_wait(event_loop),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::Context;

    #[test]
    fn waits_for_the_runtime_and_then_activates_it() {
        assert!(matches!(next::<u32>(false, None), Next::Wait));
        let done = Outcome::Done {
            value: Ok(42),
            stop: None,
        };
        assert!(matches!(next(false, Some(done)), Next::Ready(42)));
    }

    #[test]
    fn closing_exits_successfully_even_with_a_result_waiting() {
        assert!(matches!(next::<u32>(true, None), Next::Exit(Ok(()))));
        let done: Outcome<Result<u32>> = Outcome::Done {
            value: Err(anyhow!("build failed")),
            stop: None,
        };
        assert!(matches!(next(true, Some(done)), Next::Exit(Ok(()))));
    }

    #[test]
    fn a_failed_build_keeps_its_error_chain() {
        let failure = Err::<u32, _>(anyhow!("decode model")).context("build world");
        let done = Outcome::Done {
            value: failure,
            stop: None,
        };
        let Next::Exit(Err(error)) = next(false, Some(done)) else {
            panic!("expected a boot error")
        };
        assert_eq!(format!("{error:#}"), "build world: decode model");
    }

    #[test]
    fn a_panicked_build_reports_the_payload() {
        let done: Outcome<Result<u32>> = Outcome::Done {
            value: Err(panic_error(&"load panic")),
            stop: None,
        };
        let Next::Exit(Err(error)) = next(false, Some(done)) else {
            panic!("expected a boot error")
        };
        assert_eq!(error.to_string(), "panic: load panic");
    }
}
