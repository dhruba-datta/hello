//! Finds the moments when the microphone only hears the call coming out of the
//! speakers. The call's loudness, moment by moment, shows up again in the microphone
//! a few tens of milliseconds later; the user's own speech doesn't follow it. Where
//! the two match closely the microphone is silenced, so the call isn't credited to
//! the user. With headphones nothing matches and nothing is silenced.

/// One loudness reading per 20 ms.
pub const FRAME_MS: u64 = 20;
/// Loudness patterns are compared over 1.5 s.
const WINDOW: usize = 75;
const STEP: usize = WINDOW / 3;
/// How far the microphone may trail (positive) or lead the call, in frames.
const LAG_RANGE: std::ops::RangeInclusive<i32> = -15..=40;
/// Frames quieter than this (dB) are silence.
const QUIET_DB: f32 = -60.0;
/// A window whose loudness follows the call at least this closely is the call.
/// Measured on real meetings: echo scores about 0.8–0.97, the user's speech below 0.55.
const ECHO: f32 = 0.7;

/// Loudness in dB for each 20 ms of `samples`.
pub fn envelope(samples: &[f32], rate: u32) -> Vec<f32> {
    samples.chunks_exact(hop(rate)).map(loudness).collect()
}

fn hop(rate: u32) -> usize {
    (u64::from(rate) * FRAME_MS / 1_000).max(1) as usize
}

fn loudness(samples: &[f32]) -> f32 {
    let power = samples.iter().map(|sample| sample * sample).sum::<f32>() / samples.len() as f32;
    10.0 * (power + 1e-10).log10()
}

fn correlation(left: &[f32], right: &[f32]) -> Option<f32> {
    let count = left.len().min(right.len());
    if count < 10 {
        return None;
    }
    let (left, right) = (&left[..count], &right[..count]);
    let mean = |values: &[f32]| values.iter().sum::<f32>() / count as f32;
    let (left_mean, right_mean) = (mean(left), mean(right));
    let (mut both, mut left_spread, mut right_spread) = (0.0, 0.0, 0.0);
    for (left, right) in left.iter().zip(right) {
        let (left, right) = (left - left_mean, right - right_mean);
        both += left * right;
        left_spread += left * left;
        right_spread += right * right;
    }
    (left_spread > 1e-3 && right_spread > 1e-3).then(|| both / (left_spread * right_spread).sqrt())
}

/// The call frames heard in microphone frames `start..start + length`, when `lag`
/// says microphone frame `t` hears call frame `t - lag`.
fn paired<'a>(
    microphone: &'a [f32],
    call: &'a [f32],
    start: usize,
    length: usize,
    lag: i32,
) -> Option<(&'a [f32], &'a [f32])> {
    let call_start = start as i64 - i64::from(lag);
    let call_end = call_start + length as i64;
    (call_start >= 0 && call_end <= call.len() as i64 && start + length <= microphone.len()).then(
        || {
            (
                &microphone[start..start + length],
                &call[call_start as usize..call_end as usize],
            )
        },
    )
}

/// The delay between the call and its echo in the microphone, found over the
/// whole stretch given. None when the call is silent throughout.
pub fn find_lag(microphone: &[f32], call: &[f32], center: i32) -> Option<i32> {
    let mut best: Option<(i32, f32)> = None;
    for lag in LAG_RANGE {
        let lag = lag + center;
        let (mut heard, mut said) = (Vec::new(), Vec::new());
        for (index, &microphone_db) in microphone.iter().enumerate() {
            let call_index = index as i64 - i64::from(lag);
            if call_index < 0 || call_index >= call.len() as i64 {
                continue;
            }
            let call_db = call[call_index as usize];
            if call_db > QUIET_DB {
                heard.push(microphone_db);
                said.push(call_db);
            }
        }
        if heard.len() < WINDOW {
            continue;
        }
        if let Some(score) = correlation(&heard, &said)
            && best.is_none_or(|(_, best)| score > best)
        {
            best = Some((lag, score));
        }
    }
    best.map(|(lag, _)| lag)
}

/// True when the microphone window only repeats the call: the call is talking, the
/// microphone hears something, and its loudness follows the call's closely.
fn window_is_echo(microphone: &[f32], call: &[f32]) -> bool {
    let peak = call.iter().copied().fold(f32::MIN, f32::max);
    let call_active = call
        .iter()
        .filter(|&&value| value > QUIET_DB && value > peak - 30.0)
        .count();
    let microphone_active = microphone.iter().filter(|&&value| value > QUIET_DB).count();
    call_active * 10 >= call.len() * 3
        && microphone_active * 5 >= microphone.len()
        && correlation(microphone, call).is_some_and(|score| score >= ECHO)
}

fn window_at_is_echo(microphone: &[f32], call: &[f32], start: usize, lag: i32) -> bool {
    (-2..=2).any(|nudge| {
        paired(microphone, call, start, WINDOW, lag + nudge)
            .is_some_and(|(heard, said)| window_is_echo(heard, said))
    })
}

/// Which microphone frames only hear the call.
pub fn echo_frames(microphone: &[f32], call: &[f32], lag: i32) -> Vec<bool> {
    let mut echo = vec![false; microphone.len()];
    let mut start = 0;
    while start + WINDOW <= microphone.len() {
        if window_at_is_echo(microphone, call, start, lag) {
            // Each window decides its middle third; the first and last also cover the ends.
            let from = if start == 0 { 0 } else { start + STEP };
            let last = start + STEP + WINDOW > microphone.len();
            let to = if last {
                microphone.len()
            } else {
                start + 2 * STEP
            };
            echo[from..to].iter_mut().for_each(|frame| *frame = true);
        }
        start += STEP;
    }
    echo
}

/// Silences the parts of a recorded microphone track that only hear the call.
/// `microphone_offset_ms` is how much later the microphone track started than the call
/// track. Returns how many milliseconds were silenced.
pub fn silence_echo(
    microphone: &mut [f32],
    microphone_rate: u32,
    call: &[f32],
    call_rate: u32,
    microphone_offset_ms: i64,
) -> u64 {
    let heard = envelope(microphone, microphone_rate);
    let said = envelope(call, call_rate);
    // Microphone frame `t` plays at call frame `t + offset`.
    let offset = (microphone_offset_ms / FRAME_MS as i64) as i32;
    let Some(lag) = find_lag(&heard, &said, -offset) else {
        return 0;
    };
    let echo = echo_frames(&heard, &said, lag);
    let hop = hop(microphone_rate);
    let mut silenced = 0;
    for (frame, _) in echo.iter().enumerate().filter(|(_, echo)| **echo) {
        let end = ((frame + 1) * hop).min(microphone.len());
        microphone[frame * hop..end].fill(0.0);
        silenced += FRAME_MS;
    }
    silenced
}

/// The same check while a meeting records. Both tracks are added on one timeline
/// (microseconds since the meeting's first sound); microphone audio is held back a
/// little so the call's matching moment has arrived before it is judged.
#[derive(Default)]
pub struct LiveEchoGate {
    call: Timeline,
    microphone: Timeline,
    lag: Option<i32>,
    lag_checked_at: usize,
}

/// Loudness frames on the meeting's timeline. Packets can be shorter than a frame (the
/// microphone sends about 12 ms at a time), so samples wait until a whole frame is in.
#[derive(Default)]
struct Timeline {
    frames: Vec<f32>,
    pending: Vec<f32>,
    pending_start_us: u64,
}

impl Timeline {
    fn add(&mut self, start_us: u64, samples: &[f32], rate: u32) {
        let pending_end_us =
            self.pending_start_us + self.pending.len() as u64 * 1_000_000 / u64::from(rate.max(1));
        // A gap or a jump back starts a fresh frame at the packet's own time.
        if self.pending.is_empty() || start_us.abs_diff(pending_end_us) > 100_000 {
            self.pending.clear();
            self.pending_start_us = start_us;
        }
        self.pending.extend_from_slice(samples);
        let hop = hop(rate);
        while self.pending.len() >= hop {
            let at = frame(self.pending_start_us);
            if self.frames.len() <= at {
                self.frames.resize(at + 1, QUIET_DB - 40.0);
            }
            self.frames[at] = loudness(&self.pending[..hop]);
            self.pending.drain(..hop);
            self.pending_start_us += FRAME_MS * 1_000;
        }
    }
}

impl LiveEchoGate {
    /// The lag is looked for again every 5 s, over the last 30 s.
    const LAG_EVERY: usize = 250;
    const LAG_FIRST_EVERY: usize = 50;
    const LAG_SPAN: usize = 1_500;
    /// The call must be this far (300 ms) past the end of the window judged.
    const LEAD: usize = 15;

    pub fn add_call(&mut self, start_us: u64, samples: &[f32], rate: u32) {
        self.call.add(start_us, samples, rate);
    }

    pub fn add_microphone(&mut self, start_us: u64, samples: &[f32], rate: u32) {
        self.microphone.add(start_us, samples, rate);
    }

    /// Whether the call has arrived far enough to judge microphone audio ending at `end_us`.
    pub fn can_judge(&self, end_us: u64) -> bool {
        let end = frame(end_us);
        self.microphone.frames.len() >= end + WINDOW / 2
            && self.call.frames.len() >= end + WINDOW / 2 + Self::LEAD
    }

    /// True when the microphone audio ending at `end_us` only hears the call.
    pub fn is_echo(&mut self, end_us: u64) -> bool {
        let end = frame(end_us).min(self.microphone.frames.len());
        // Until the delay is known, look every second; then every 5 s.
        let every = if self.lag.is_some() {
            Self::LAG_EVERY
        } else {
            Self::LAG_FIRST_EVERY
        };
        if end >= self.lag_checked_at + every && end >= 2 * WINDOW {
            let from = end.saturating_sub(Self::LAG_SPAN);
            let call_from = from.saturating_sub(*LAG_RANGE.end() as usize);
            let call_to =
                (end + LAG_RANGE.start().unsigned_abs() as usize).min(self.call.frames.len());
            // Slice frame `t` is microphone frame `from + t` and call frame `call_from + t`.
            let shift = from as i32 - call_from as i32;
            if call_from < call_to
                && let Some(lag) = find_lag(
                    &self.microphone.frames[from..end],
                    &self.call.frames[call_from..call_to],
                    -shift,
                )
            {
                self.lag = Some(lag + shift);
            }
            self.lag_checked_at = end;
        }
        let Some(lag) = self.lag else {
            return false;
        };
        // Judged on the 1.5 s before it and the 1.5 s around it, so the first moment of
        // each sentence from the call is caught too.
        [end.checked_sub(WINDOW), end.checked_sub(WINDOW / 2)]
            .into_iter()
            .flatten()
            .any(|start| window_at_is_echo(&self.microphone.frames, &self.call.frames, start, lag))
    }
}

fn frame(time_us: u64) -> usize {
    (time_us / (FRAME_MS * 1_000)) as usize
}

#[cfg(test)]
use tests_support::{echo_of, speech};

#[cfg(test)]
mod tests_support {
    /// Speech-like audio: bursts of noise with pauses, different for each seed.
    pub fn speech(seconds: f32, rate: u32, seed: u64) -> Vec<f32> {
        let mut state = (seed ^ 0x9e37_79b9_7f4a_7c15)
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1);
        let mut random = move || {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            ((state >> 40) as f32 / (1_u64 << 24) as f32) * 2.0 - 1.0
        };
        let total = (seconds * rate as f32) as usize;
        let syllable = rate as usize / 6;
        let mut samples = Vec::with_capacity(total);
        while samples.len() < total {
            let level = if random() > -0.2 {
                0.02 + 0.2 * random().abs()
            } else {
                0.0005
            };
            for _ in 0..syllable {
                samples.push(random() * level);
            }
        }
        samples.truncate(total);
        samples
    }

    /// The call as a microphone hears it from the speakers: quieter, 60 ms late,
    /// resampled to the microphone's rate.
    pub fn echo_of(call: &[f32], call_rate: u32, microphone_rate: u32) -> Vec<f32> {
        let delay = call_rate as usize * 60 / 1_000;
        let ratio = microphone_rate as f32 / call_rate as f32;
        let length = (call.len() as f32 * ratio) as usize;
        (0..length)
            .map(|index| {
                let source = (index as f32 / ratio) as usize;
                source
                    .checked_sub(delay)
                    .map_or(0.0, |source| call[source] * 0.3)
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn silences_a_microphone_that_only_hears_the_call() {
        let call = speech(20.0, 16_000, 1);
        let mut microphone = echo_of(&call, 16_000, 44_100);
        let silenced = silence_echo(&mut microphone, 44_100, &call, 16_000, 0);
        assert!(silenced >= 15_000, "silenced {silenced} ms");
    }

    #[test]
    fn keeps_the_users_own_speech() {
        let call = speech(20.0, 16_000, 1);
        let mut microphone = speech(20.0, 44_100, 2);
        let before = microphone.clone();
        let silenced = silence_echo(&mut microphone, 44_100, &call, 16_000, 0);
        assert!(silenced <= 1_000, "silenced {silenced} ms");
        assert_eq!(microphone.len(), before.len());
    }

    #[test]
    fn keeps_speech_over_the_call() {
        let call = speech(20.0, 16_000, 1);
        let echo = echo_of(&call, 16_000, 44_100);
        let own = speech(20.0, 44_100, 3);
        let mut microphone: Vec<f32> = echo
            .iter()
            .zip(&own)
            .map(|(echo, own)| echo + own * 1.5)
            .collect();
        assert!(silence_echo(&mut microphone, 44_100, &call, 16_000, 0) <= 3_000);
    }

    #[test]
    fn live_gate_spots_echo_once_it_knows_the_delay() {
        let call = speech(20.0, 16_000, 1);
        let echo = echo_of(&call, 16_000, 48_000);
        let mut gate = LiveEchoGate::default();
        let mut judged = 0;
        let mut echoes = 0;
        for (index, (said, heard)) in call.chunks(1_600).zip(echo.chunks(4_800)).enumerate() {
            let start_us = index as u64 * 100_000;
            gate.add_call(start_us, said, 16_000);
            // The microphone arrives in pieces shorter than a frame, as it does for real.
            for (piece, samples) in heard.chunks(512).enumerate() {
                gate.add_microphone(
                    start_us + piece as u64 * 512 * 1_000_000 / 48_000,
                    samples,
                    48_000,
                );
            }
            // Audio is judged with the call's next 0.75 s in, so about 1.2 s behind.
            let Some(end_us) = (start_us + 100_000).checked_sub(1_200_000) else {
                continue;
            };
            if gate.can_judge(end_us) {
                judged += 1;
                echoes += usize::from(gate.is_echo(end_us));
            }
        }
        assert!(judged > 100);
        assert!(echoes * 10 >= judged * 6, "{echoes} of {judged}");
    }
}

#[cfg(test)]
mod recorded {
    /// Reads a 32-bit float WAV even while it is still being written.
    fn read(path: &std::path::Path) -> Vec<f32> {
        let data = std::fs::read(path).unwrap();
        let start = data.windows(4).position(|tag| tag == b"data").unwrap() + 8;
        data[start..]
            .chunks_exact(4)
            .map(|bytes| f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
            .collect()
    }

    /// HELLO_ECHO_MEETING=<meeting folder> [HELLO_ECHO_OFFSET_MS=<ms>]: how much of the
    /// microphone track would be silenced.
    #[test]
    #[ignore]
    fn reports_echo_in_a_recorded_meeting() {
        let directory = std::path::PathBuf::from(std::env::var("HELLO_ECHO_MEETING").unwrap());
        let offset = std::env::var("HELLO_ECHO_OFFSET_MS")
            .ok()
            .and_then(|value| value.parse().ok())
            .unwrap_or(0);
        let mut microphone = read(&directory.join("microphone.wav"));
        let call = read(&directory.join("system.wav"));
        let heard = super::envelope(&microphone, 44_100);
        let speech_ms = heard.iter().filter(|value| **value > -60.0).count() as u64 * 20;
        let said = super::envelope(&call, 16_000);
        let lag = super::find_lag(&heard, &said, -(offset as i32 / 20));
        if let Some(lag) = lag {
            let echo = super::echo_frames(&heard, &said, lag);
            let seconds: Vec<String> = echo
                .chunks(50)
                .enumerate()
                .map(|(second, frames)| {
                    let sound = heard[second * 50..second * 50 + frames.len()]
                        .iter()
                        .filter(|value| **value > -60.0)
                        .count();
                    format!(
                        "{second}:{}{}",
                        frames.iter().filter(|echo| **echo).count() * 2,
                        if sound > 10 { "*" } else { "" }
                    )
                })
                .collect();
            eprintln!(
                "lag {lag} percent echo per second (* = microphone sound): {}",
                seconds.join(" ")
            );
        }
        let started = std::time::Instant::now();
        let silenced = super::silence_echo(&mut microphone, 44_100, &call, 16_000, offset);
        eprintln!(
            "microphone {} s, sound {speech_ms} ms, silenced {silenced} ms, took {:?}",
            heard.len() / 50,
            started.elapsed()
        );
    }
}

#[cfg(test)]
mod recorded_live {
    /// HELLO_ECHO_MEETING=<meeting folder>: replays up to two minutes through the live
    /// check in real packet sizes and prints, per second, how much it silenced.
    #[test]
    #[ignore]
    fn replays_a_recorded_meeting_live() {
        let directory = std::path::PathBuf::from(std::env::var("HELLO_ECHO_MEETING").unwrap());
        let read = |name: &str| {
            let data = std::fs::read(directory.join(name)).unwrap();
            let start = data.windows(4).position(|tag| tag == b"data").unwrap() + 8;
            data[start..]
                .chunks_exact(4)
                .map(|bytes| f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
                .collect::<Vec<f32>>()
        };
        let call = read("system.wav");
        let microphone = read("microphone.wav");
        let steps = (call.len() / 1_600)
            .min(microphone.len() / 4_410)
            .min(1_200) as u64;
        let mut gate = super::LiveEchoGate::default();
        let mut pending: std::collections::VecDeque<u64> = Default::default();
        let mut per_second = vec![(0_u32, 0_u32); steps as usize / 10 + 2];
        for step in 0..steps {
            let start_us = step * 100_000;
            let call_from = (start_us * 16 / 1_000) as usize;
            gate.add_call(start_us, &call[call_from..call_from + 1_600], 16_000);
            let microphone_from = (start_us * 441 / 10_000) as usize;
            let microphone_to = ((start_us + 100_000) * 441 / 10_000) as usize;
            for (piece, samples) in microphone[microphone_from..microphone_to]
                .chunks(512)
                .enumerate()
            {
                gate.add_microphone(
                    start_us + piece as u64 * 512 * 1_000_000 / 44_100,
                    samples,
                    44_100,
                );
            }
            pending.push_back(start_us + 100_000);
            while let Some(&end_us) = pending.front() {
                if !gate.can_judge(end_us) {
                    break;
                }
                pending.pop_front();
                let second = (end_us / 1_000_000) as usize;
                per_second[second].0 += 1;
                per_second[second].1 += u32::from(gate.is_echo(end_us));
            }
        }
        let line: Vec<String> = per_second
            .iter()
            .enumerate()
            .filter(|(_, (judged, _))| *judged > 0)
            .map(|(second, (judged, echo))| format!("{second}:{}", echo * 100 / judged))
            .collect();
        eprintln!("live percent silenced per second: {}", line.join(" "));
    }
}
