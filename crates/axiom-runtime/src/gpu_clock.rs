//! The clock the GPU ran at while its time was measured. A laptop GPU that saves power or is hot can
//! take three times as long for the same picture, which the pass times alone do not show.
//!
//! Only `nvidia-smi` is asked, on a thread of its own, about once a second: wgpu has no such
//! number. One question can take over a second, so nothing waits for it but the end of the run,
//! and that only for the first answer.
use serde_json::{json, Value};
use std::process::{Command, Stdio};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::time::Duration;

const EVERY: Duration = Duration::from_secs(1);
/// How long the end of a run waits when there was no answer yet.
const LAST_CHANCE: Duration = Duration::from_secs(4);
/// The slowest clock seen, as a part of the fastest, from which on the times are of one speed.
const STEADY: f32 = 0.9;

#[derive(Clone, Debug, PartialEq)]
struct Sample {
    name: String,
    mhz: f32,
    max_mhz: f32,
    state: String,
    /// Bits of `clocks_throttle_reasons.active`.
    held_back: u64,
}

/// What holds the clock down, but for having nothing to do.
const REASONS: [(u64, &str); 6] = [
    (0x4, "software power cap"),
    (0x8, "hardware slowdown"),
    (0x20, "software thermal slowdown"),
    (0x40, "hardware thermal slowdown"),
    (0x80, "hardware power brake"),
    (0x2, "fixed application clock"),
];

/// One line of `nvidia-smi --format=csv,noheader,nounits`.
fn parse(line: &str) -> Option<Sample> {
    let mut fields = line.split(',').map(str::trim);
    let mut next = || fields.next();
    Some(Sample {
        name: next()?.into(),
        mhz: next()?.parse().ok()?,
        max_mhz: next()?.parse().ok()?,
        state: next()?.into(),
        // Not every GPU tells.
        held_back: next()
            .and_then(|bits| u64::from_str_radix(bits.trim_start_matches("0x"), 16).ok())
            .unwrap_or(0),
    })
}

/// The one of these GPUs that `adapter` names, else the first.
fn choose(lines: &str, adapter: &str) -> Option<Sample> {
    let mut all: Vec<Sample> = lines.lines().filter_map(parse).collect();
    let named = all.iter().position(|s| adapter.contains(&s.name));
    (!all.is_empty()).then(|| all.swap_remove(named.unwrap_or(0)))
}

fn ask(adapter: &str) -> Result<Sample, String> {
    let mut command = Command::new("nvidia-smi");
    command
        .args([
            "--query-gpu=name,clocks.gr,clocks.max.gr,pstate,clocks_throttle_reasons.active",
            "--format=csv,noheader,nounits",
        ])
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // No console window.
        command.creation_flags(0x0800_0000);
    }
    let out = command
        .output()
        .map_err(|e| format!("nvidia-smi cannot be asked: {e}"))?;
    choose(&String::from_utf8_lossy(&out.stdout), adapter)
        .ok_or_else(|| "nvidia-smi says nothing of a clock".into())
}

fn report(samples: &[Sample]) -> Value {
    let Some(last) = samples.last() else {
        return json!({"unavailable": "no answer within the run"});
    };
    let slowest = samples.iter().map(|s| s.mhz).fold(f32::INFINITY, f32::min);
    let fastest = samples.iter().map(|s| s.mhz).fold(0.0, f32::max);
    let bits = samples.iter().fold(0, |bits, s| bits | s.held_back);
    let reasons = REASONS.iter().filter(|(bit, _)| bits & bit != 0);
    json!({
        "gpu": last.name,
        "samples": samples.len(),
        "mhz": {"min": slowest, "max": fastest},
        "max_mhz": last.max_mhz,
        "state": last.state,
        "held_back_by": reasons.map(|(_, name)| *name).collect::<Vec<_>>(),
        // Times taken at different clocks cannot be compared.
        "steady": slowest >= fastest * STEADY,
    })
}

/// Asks while it lives.
pub(crate) struct Watch {
    answers: Receiver<Result<Sample, String>>,
    /// Dropping it ends the thread after the question it is at.
    _asking: Sender<()>,
}

impl Watch {
    pub(crate) fn start(adapter: String) -> Self {
        let (answer, answers) = channel();
        let (asking, stopped) = channel::<()>();
        std::thread::spawn(move || loop {
            let sample = ask(&adapter);
            let failed = sample.is_err();
            if answer.send(sample).is_err()
                || failed
                || stopped.recv_timeout(EVERY) != Err(RecvTimeoutError::Timeout)
            {
                return;
            }
        });
        Self {
            answers,
            _asking: asking,
        }
    }

    /// What it was told so far.
    pub(crate) fn report(&self) -> Value {
        let mut answers: Vec<_> = self.answers.try_iter().collect();
        if answers.is_empty() {
            answers.extend(self.answers.recv_timeout(LAST_CHANCE));
        }
        let mut samples = vec![];
        for answer in answers {
            match answer {
                Ok(sample) => samples.push(sample),
                Err(e) if samples.is_empty() => return json!({ "unavailable": e }),
                Err(_) => {}
            }
        }
        report(&samples)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_is_read_and_the_gpu_that_draws_is_chosen() {
        let two = "Tesla T4, 300, 1590, P8, 0x0000000000000001\nNVIDIA GeForce MX150, 1480, 1911, P0, 0x0000000000000024\n";
        let s = choose(two, "NVIDIA GeForce MX150 (Vulkan)").unwrap();
        assert_eq!((s.mhz, s.max_mhz, s.state.as_str()), (1480.0, 1911.0, "P0"));
        assert_eq!(s.held_back, 0x24);
        assert_eq!(choose(two, "something else").unwrap().name, "Tesla T4");
        let quiet = parse("X, 139, 1911, P8, [N/A]").unwrap();
        assert_eq!((quiet.mhz, quiet.held_back), (139.0, 0));
        assert!(choose("", "X").is_none() && parse("X, [N/A], 1, P0, 0x0").is_none());
    }

    #[test]
    fn a_clock_that_fell_is_not_steady() {
        let at = |mhz, held_back| Sample {
            name: "X".into(),
            mhz,
            max_mhz: 1911.0,
            state: "P0".into(),
            held_back,
        };
        let steady = report(&[at(1480.0, 0), at(1400.0, 1)]);
        assert_eq!(steady["steady"], true);
        assert_eq!(steady["held_back_by"], json!([]), "idle is no reason");
        let fell = report(&[at(1480.0, 0), at(139.0, 0x20), at(1480.0, 0x4)]);
        assert_eq!(fell["steady"], false);
        assert_eq!(fell["mhz"], json!({"min": 139.0, "max": 1480.0}));
        assert_eq!(
            fell["held_back_by"],
            json!(["software power cap", "software thermal slowdown"])
        );
        assert!(report(&[])["unavailable"].is_string());
    }
}
