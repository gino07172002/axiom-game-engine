//! The echo of the room the listener is in (`audio.zone`): a feedback delay network of eight
//! lines, mono in and stereo out. All memory is allocated when it is created.
use axiom_core::audio::OUTPUT_RATE;

/// Samples of one line (a power of two).
const LINE: usize = 4_096;
const LINES: usize = 8;
/// Delays in samples, 30..76 ms at 48 kHz: primes, so that the echoes do not coincide.
const DELAYS: [usize; LINES] = [1_423, 1_693, 1_949, 2_203, 2_521, 2_903, 3_301, 3_659];

/// Time in which the level goes from nothing to all, so that one can walk through a door.
const FADE_SECONDS: f32 = 0.3;

/// What the room sounds like, computed by the simulation each step (see
/// `axiom_core::audio::Reverb`); level 0 = no echo.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Room {
    pub seconds: f32,
    pub level: f32,
    pub damping: f32,
}

impl Default for Room {
    fn default() -> Self {
        Self {
            seconds: 1.0,
            level: 0.0,
            damping: 0.5,
        }
    }
}

pub(crate) struct Echo {
    lines: Box<[f32]>,
    at: usize,
    /// Low-pass state of each line.
    low: [f32; LINES],
    /// What each line keeps per round and how far its low-pass opens, as reached so far.
    gains: [f32; LINES],
    open: f32,
    /// The room it plays, its level as reached so far.
    room: Room,
    /// Frames until the echo of the last sound has died away (0 = the lines are empty).
    left: u32,
}

impl Default for Echo {
    fn default() -> Self {
        Self {
            lines: vec![0.0; LINE * LINES].into(),
            at: 0,
            low: [0.0; LINES],
            gains: [0.0; LINES],
            open: 1.0,
            room: Room::default(),
            left: 0,
        }
    }
}

impl Echo {
    /// Whether the next buffer can have an echo; the caller then sends its sounds.
    pub fn on(&self, room: &Room) -> bool {
        room.level > 0.0 || self.room.level > 0.0
    }

    /// Adds the echo of `send` in `room` to the stereo frames of `out`. Everything ramps across
    /// the buffer; a room without an echo lets the one before fade with it.
    pub fn render(&mut self, room: &Room, send: &[f32], out: &mut [f32]) {
        let from = self.room.level;
        if room.level > 0.0 {
            self.room = *room;
        }
        let n = send.len().max(1) as f32;
        let most = n / (FADE_SECONDS * OUTPUT_RATE as f32);
        self.room.level = from + (room.level - from).clamp(-most, most);
        if send.iter().any(|x| x.abs() > 1e-6) {
            // Twice the 60 dB time: -120 dB.
            self.left = (self.room.seconds * 2.0 * OUTPUT_RATE as f32) as u32 + LINE as u32;
        }
        if self.left == 0 {
            return;
        }
        let gains = DELAYS.map(|d| {
            10f32.powf(-3.0 * d as f32 / (OUTPUT_RATE as f32 * self.room.seconds.max(0.01)))
        });
        // What comes out of a line has g^2 / (1 - g^2) times the energy put in; four of them make
        // each side.
        let kept = gains.iter().map(|g| g * g).sum::<f32>() / LINES as f32;
        let input = ((1.0 - kept) / (4.0 * kept)).sqrt();
        let open = 1.0 - 0.9 * self.room.damping.clamp(0.0, 1.0);
        let step = (self.room.level - from) / n;
        let mut level = from;
        let opens = (open - self.open) / n;
        let mut keeps = gains;
        for (k, g) in keeps.iter_mut().enumerate() {
            *g = (*g - self.gains[k]) / n;
        }
        for (x, out) in send.iter().zip(out.as_chunks_mut::<2>().0) {
            level += step;
            self.open += opens;
            let mut y = [0.0; LINES];
            for (k, y) in y.iter_mut().enumerate() {
                let old = self.lines[k * LINE + (self.at + LINE - DELAYS[k]) % LINE];
                self.gains[k] += keeps[k];
                self.low[k] += self.open * (old - self.low[k]);
                *y = self.low[k] * self.gains[k];
            }
            let shared = y.iter().sum::<f32>() * (2.0 / LINES as f32);
            let mut sides = [0.0; 2];
            for (k, y) in y.iter().enumerate() {
                // The sign alternates by pairs, so the sides differ and single taps cancel.
                let sign = if k & 2 == 0 { 1.0 } else { -1.0 };
                sides[k & 1] += y * sign;
                // A trace of a signal keeps silence off the slow denormal numbers.
                self.lines[k * LINE + self.at] = x * input + y - shared + 1e-20;
            }
            out[0] += sides[0] * level;
            out[1] += sides[1] * level;
            self.at = (self.at + 1) % LINE;
        }
        (self.gains, self.open) = (gains, open);
        self.left = self.left.saturating_sub(send.len() as u32);
        if self.left == 0 || self.room.level == 0.0 {
            self.left = 0;
            self.low = [0.0; LINES];
            self.lines.fill(0.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The echo of a click: stereo frames for `seconds`.
    fn click(room: Room, seconds: f32) -> Vec<[f32; 2]> {
        let mut echo = Echo::default();
        let mut all = vec![];
        let mut send = vec![0.0; 1_024];
        send[0] = 1.0;
        // The level is reached first.
        echo.render(&room, &[0.0; 16_384], &mut [0.0; 32_768]);
        while (all.len() as f32) < seconds * OUTPUT_RATE as f32 {
            let mut out = vec![0.0; 2_048];
            echo.render(&room, &send, &mut out);
            send[0] = 0.0;
            all.extend(out.as_chunks::<2>().0);
        }
        all
    }
    /// Energy of both sides between two times.
    fn energy(echo: &[[f32; 2]], from: f32, to: f32) -> f32 {
        let at = |s: f32| (s * OUTPUT_RATE as f32) as usize;
        echo[at(from)..at(to)].iter().flatten().map(|x| x * x).sum()
    }

    #[test]
    fn the_echo_fades_by_sixty_decibels_in_its_time() {
        for seconds in [0.5, 1.5, 4.0] {
            let room = Room {
                seconds,
                level: 1.0,
                damping: 0.0,
            };
            let echo = click(room, seconds * 1.2);
            let early = energy(&echo, 0.1, 0.1 + seconds * 0.1);
            let late = energy(&echo, 0.1 + seconds * 0.5, 0.1 + seconds * 0.6);
            let db = 10.0 * (early / late).log10();
            assert!(
                (db - 30.0).abs() < 4.0,
                "{seconds}: {db} dB in half the time"
            );
        }
    }

    #[test]
    fn damping_takes_the_high_tones_first_and_the_sides_differ() {
        let echo = |damping| {
            click(
                Room {
                    seconds: 2.0,
                    level: 1.0,
                    damping,
                },
                1.0,
            )
        };
        // High tones: the difference of neighbouring samples.
        let bright = |e: &[[f32; 2]]| {
            let high: f32 = e.windows(2).map(|w| (w[1][0] - w[0][0]).powi(2)).sum();
            high / e.iter().map(|f| f[0] * f[0]).sum::<f32>()
        };
        let (hard, soft) = (echo(0.0), echo(1.0));
        assert!(bright(&hard[12_000..]) > 4.0 * bright(&soft[12_000..]));
        assert!(hard.iter().any(|f| (f[0] - f[1]).abs() > 0.01));
    }

    /// A steady noise gives about as loud an echo as the noise itself at level 1, whatever the
    /// length of the echo, and a proportional one at another level.
    #[test]
    fn the_level_is_the_loudness_next_to_the_sound() {
        let loud = |seconds: f32, level: f32| {
            let room = Room {
                seconds,
                level,
                damping: 0.0,
            };
            let (mut echo, mut seed, mut sum) = (Echo::default(), 1u32, [0.0f32; 2]);
            let buffers = (seconds * 2.0 * 47.0) as usize + 50;
            for k in 0..buffers {
                let send: Vec<f32> = (0..1_024)
                    .map(|_| {
                        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                        seed as i32 as f32 / 2.0f32.powi(31)
                    })
                    .collect();
                let mut out = vec![0.0; 2_048];
                echo.render(&room, &send, &mut out);
                if k >= buffers - 50 {
                    sum[0] += send.iter().map(|x| x * x).sum::<f32>();
                    sum[1] += out.iter().map(|x| x * x).sum::<f32>() / 2.0;
                }
            }
            (sum[1] / sum[0]).sqrt()
        };
        for seconds in [0.3, 1.0, 5.0] {
            let l = loud(seconds, 1.0);
            assert!((0.7..1.4).contains(&l), "{seconds} s: {l}");
        }
        assert!((loud(1.0, 0.25) / loud(1.0, 1.0) - 0.25).abs() < 0.01);
    }

    #[test]
    fn leaving_the_room_ends_the_echo_and_forgets_it() {
        let room = Room {
            seconds: 5.0,
            level: 1.0,
            damping: 0.0,
        };
        let mut echo = Echo::default();
        let play = |echo: &mut Echo, room: &Room, x: f32| {
            let mut out = vec![0.0f32; 8_192];
            echo.render(room, &[x; 4_096], &mut out);
            out
        };
        for _ in 0..5 {
            play(&mut echo, &room, 0.5);
        }
        let none = Room::default();
        assert!(echo.on(&none), "it fades first");
        let mut last = f32::MAX;
        for _ in 0..3 {
            let fading = play(&mut echo, &none, 0.0);
            let loud = fading.iter().map(|x| x * x).sum::<f32>();
            assert!(echo.on(&none) && loud > 0.0 && loud < last, "{loud} {last}");
            last = loud;
        }
        play(&mut echo, &none, 0.0);
        assert!(!echo.on(&none));
        // Entering again does not bring the old echo back, also not with the next sound.
        assert!(play(&mut echo, &room, 0.0).iter().all(|x| *x == 0.0));
        for _ in 0..4 {
            let next = play(&mut echo, &room, 1e-4);
            assert!(next.iter().all(|x| x.abs() < 0.01));
        }
    }

    /// A very low hum does not build up in the room: the lines of a side cancel it.
    #[test]
    fn the_lowest_tones_do_not_boom() {
        let room = Room {
            seconds: 1.0,
            level: 1.0,
            damping: 0.0,
        };
        let (mut echo, mut out) = (Echo::default(), vec![]);
        for _ in 0..24 {
            out = vec![0.0; 8_192];
            echo.render(&room, &[1.0; 4_096], &mut out);
        }
        assert!(out.iter().all(|x| x.abs() < 0.3), "{} {}", out[0], out[1]);
    }
}
