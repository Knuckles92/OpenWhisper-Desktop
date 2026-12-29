//! Real-time 100-sample voice loudness ribbon backing every overlay look and mic meter.
//! Mirrors `ui/src/overlays/loudness.ts`: a 2.2-second sliding peak ribbon with fast attack
//! and smooth release, plus a synthetic voice generator for Settings previews and snapshots.

pub const SAMPLES: usize = 100;
const SLOT_S: f32 = 0.022;
const RELEASE_S: f32 = 0.12;

#[derive(Clone, Debug)]
pub struct Voice {
    pub history: [f32; SAMPLES],
    pub shown: f32,
    pub hue: f32,
    pub phase: f32,
    pub amplitude: f32,
    pub ripples: Vec<f32>,
    pub time: f32,
    last_level: f32,
    slot_peak: f32,
    carry: f32,
}

impl Default for Voice {
    fn default() -> Self {
        Self::new()
    }
}

impl Voice {
    #[must_use]
    pub fn new() -> Self {
        Self {
            history: [0.0; SAMPLES],
            shown: 0.0,
            hue: 130.0,
            phase: 0.0,
            amplitude: 0.0,
            ripples: Vec::new(),
            time: 0.0,
            last_level: 0.0,
            slot_peak: 0.0,
            carry: 0.0,
        }
    }

    /// Synthetic speech waveform used for Settings look previews and headless snapshots.
    #[must_use]
    pub fn sample() -> Self {
        let mut v = Self::new();
        for i in 0..220 {
            v.advance(1.0 / 60.0, sample_level(0.4 + i as f32 / 60.0));
        }
        v
    }

    /// Advance the meter by `dt` seconds given the latest microphone level (`0.0..=1.0`).
    pub fn advance(&mut self, dt: f32, heard: f32) {
        let dt = dt.clamp(0.0, 0.1);
        let heard = heard.clamp(0.0, 1.0);
        self.time += dt;
        if heard >= self.shown {
            self.shown += (heard - self.shown) * (1.0 - (-dt / 0.018).exp());
        } else {
            self.shown += (heard - self.shown) * (1.0 - (-dt / RELEASE_S).exp());
        }
        self.slot_peak = self.slot_peak.max(self.shown);
        self.carry += dt;
        while self.carry >= SLOT_S {
            self.carry -= SLOT_S;
            self.history.rotate_left(1);
            self.history[SAMPLES - 1] = self.slot_peak;
            self.slot_peak = self.shown;
        }
        self.hue = 130.0 + self.time * 18.0;
        self.amplitude += (self.shown - self.amplitude) * (1.0 - (-dt / 0.05).exp());
        self.phase += dt * (2.0 + 7.0 * self.shown);
        let last = self.ripples.last().copied().unwrap_or(-1.0);
        if self.shown > 0.5 && self.shown - self.last_level > 0.06 && self.time - last > 0.16 {
            self.ripples.push(self.time);
        }
        self.last_level = self.shown;
        let now = self.time;
        self.ripples.retain(|r| now - r < 0.8);
    }

    /// Continue animating during transcription/processing without pushing new audio peaks.
    pub fn work(&mut self, dt: f32) {
        let dt = dt.clamp(0.0, 0.1);
        self.time += dt;
        self.phase += dt * 6.0;
        let now = self.time;
        self.ripples.retain(|r| now - r < 0.8);
    }

    /// Interpolated loudness (`0.0..=1.0`) at horizontal fraction `f`.
    #[must_use]
    pub fn at(&self, f: f32) -> f32 {
        let pos = f.clamp(0.0, 1.0) * (SAMPLES - 1) as f32;
        let i = pos as usize;
        let j = (i + 1).min(SAMPLES - 1);
        self.history[i] + (self.history[j] - self.history[i]) * (pos - i as f32)
    }
}

/// `(start, length, peak)` for synthetic preview speech looped every 4.9 seconds.
const WORDS: [(f32, f32, f32); 12] = [
    (0.50, 0.183, 0.70),
    (0.746, 0.249, 0.76),
    (1.031, 0.142, 0.88),
    (1.226, 0.182, 0.97),
    (1.481, 0.291, 0.66),
    (1.859, 0.167, 0.77),
    (2.90, 0.234, 0.84),
    (3.225, 0.152, 0.85),
    (3.459, 0.194, 0.40),
    (3.761, 0.225, 0.83),
    (4.096, 0.269, 0.93),
    (4.430, 0.284, 0.64),
];

/// Synthetic loudness curve (`0.0..=1.0`) at `t` seconds for Settings previews and snapshots.
#[must_use]
pub fn sample_level(t: f32) -> f32 {
    let t = t.rem_euclid(4.9);
    let mut out: f32 = 0.05 + 0.025 * (t * 37.0).sin();
    for (start, len, peak) in WORDS {
        if (start..=start + len).contains(&t) {
            let shape = (std::f32::consts::PI * (t - start) / len).sin().max(0.0);
            out = out.max(peak * shape.powf(0.7));
        }
    }
    out
}
