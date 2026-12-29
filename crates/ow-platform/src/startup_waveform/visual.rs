//! Short-lived Windows drawing while WebView2 loads. The meter and clock
//! belong to the recording, so the browser can resume the same history.
//! Coordinates, rates and palette follow ui/src/overlays.
mod finish;
pub(super) use finish::smooth;
mod sea;
mod surface;

use ow_core::settings::RecordingOverlayLook as Look;
use std::f64::consts::{PI, TAU};
use surface::Surface;

pub(super) struct Visual {
    pub buffer: Surface,
    pub(super) look: Look,
    hue_shift: f64,
    last: f64,
    amplitude: f64,
    phase: f64,
    ripples: Vec<f64>,
    particles: Vec<Particle>,
    carry: f64,
    rng: Rng,
    ocean: Option<Box<sea::School>>,
    glasses: Option<Glasses>,
}

// Same seeded mulberry32 sequence as the desktop canvas.
struct Rng(u32);
impl Rng {
    fn next(&mut self) -> f64 {
        self.0 = self.0.wrapping_add(0x6d2b79f5);
        let mut t = (self.0 ^ (self.0 >> 15)).wrapping_mul(1 | self.0);
        t ^= t.wrapping_add((t ^ (t >> 7)).wrapping_mul(61 | t));
        f64::from(t ^ (t >> 14)) / 4294967296.
    }
    fn range(&mut self, a: f64, b: f64) -> f64 {
        a + (b - a) * self.next()
    }
}

impl Visual {
    pub(super) fn new(scale: f64, light: bool, look: Look, accent: &str) -> Self {
        let hue_shift = match accent {
            "indigo" => 31.,
            "violet" => 70.,
            "emerald" => -63.,
            "amber" => -174.,
            "rose" => 138.,
            _ => 0.,
        };
        Self {
            buffer: Surface::new(scale, light),
            look,
            hue_shift,
            last: 0.,
            amplitude: 0.,
            phase: 0.,
            ripples: vec![],
            particles: vec![],
            carry: 0.,
            rng: Rng(11),
            ocean: matches!(look, Look::Baitball | Look::Fish | Look::Glow)
                .then(|| Box::new(sea::School::new(look))),
            glasses: (look == Look::Fizz).then(Glasses::default),
        }
    }

    // Send just simulation state once on navigation. Neither the bitmap
    // nor any audio samples are part of the transfer.
    pub(super) fn snapshot(&self) -> serde_json::Value {
        serde_json::json!({
            "phase":self.phase, "amplitude":self.amplitude,
            "ripples":self.ripples, "particles":self.particles,
            "glasses":self.glasses, "rng":self.rng.0,
            "school":self.ocean.as_ref().map(|v|v.snapshot()),
        })
    }

    pub(super) fn draw(&mut self, time: f64, level: f64, history: &[f64], compact: bool) {
        let dt = (time - self.last).clamp(0., 0.1);
        self.last = time;
        let hue = self.hue_shift + time * 50.;
        let canvas = &mut self.buffer;
        canvas.clear();
        match self.look {
            Look::Bars => {
                for i in 0..54 {
                    let slot = history.len() - 1 - (53 - i) * history.len() / 54;
                    let h = history[slot];
                    let x = 15.5 + 5. * i as f64;
                    let ink = canvas.color(
                        hue + i as f64 * 60. / 54.,
                        (0.47 + 0.53 * h) * (i as f64 / 13.6).min(1.),
                    );
                    canvas.line((x, 29. - 18. * h), (x, 29. + 18. * h), 3., ink);
                }
            }
            Look::Ribbon | Look::Wave | Look::Legacy => {
                // A compact trace omits the sparks, but keep them moving
                // so returning to the full band doesn't reset the motion.
                self.sparks(
                    dt,
                    level,
                    hue,
                    history,
                    !compact || self.look == Look::Legacy,
                );
                if self.look != Look::Legacy {
                    ribbon(&mut self.buffer, history, hue, self.look == Look::Wave);
                }
            }
            Look::Aurora => {
                self.amplitude += (level - self.amplitude) * (1. - (-dt / 0.05).exp());
                self.phase += dt * (2. + 7. * level);
                aurora(canvas, self.amplitude, self.phase, hue, 0.);
            }
            Look::Dots => {
                for i in 0..5 {
                    let h = history[history.len().saturating_sub(21 - 5 * i)];
                    let p = (110. + 20. * i as f64, 29. - 9. * h);
                    let r = 3.5 + 3.5 * h;
                    let ink = canvas.color(hue + 18. * i as f64, 1.);
                    canvas.dot(p, r + 4., ink.opacity(0.275 * h));
                    canvas.dot(p, r, ink);
                }
            }
            Look::Pulse => {
                if level > 0.5
                    && level - self.amplitude > 0.12
                    && self.ripples.last().is_none_or(|t| time - t > 0.16)
                {
                    self.ripples.push(time);
                }
                self.amplitude = level;
                self.ripples.retain(|t| time - t < 0.8);
                let r = 11. + 8. * level;
                let center = (150., 28.);
                for start in &self.ripples {
                    let left = 1. - (time - start) / 0.8;
                    canvas.ring(
                        center,
                        r + 22. * (1. - left.powi(3)),
                        1.6 * left + 0.5,
                        canvas.color(hue, 0.78 * left * left),
                    );
                }
                canvas.dot(center, r, canvas.color(hue, 0.24));
                canvas.ring(center, r, 2., canvas.color(hue + 30., 0.9));
                canvas.dot(center, 6. + 3. * level, canvas.color(hue + 60., 1.));
            }
            Look::Baitball | Look::Fish | Look::Glow => {
                if let Some(ocean) = &mut self.ocean {
                    ocean.draw(canvas, dt, level, self.hue_shift);
                }
            }
            Look::Fizz => {
                if let Some(glasses) = &mut self.glasses {
                    glasses.draw(canvas, &mut self.rng, dt, level, hue, time);
                }
            }
        }
    }

    fn sparks(&mut self, dt: f64, level: f64, hue: f64, history: &[f64], paint: bool) {
        self.carry += dt * 30. * (1. + 1.5 * level);
        while self.carry >= 1. {
            self.carry -= 1.;
            if self.particles.len() >= 150 {
                continue;
            }
            let x = self.rng.range(20., 280.);
            let sample = height(history, (x - 14.) / 272.);
            let y = match self.look {
                Look::Ribbon => 50. - 22. * sample,
                Look::Wave => 29. - 18. * sample,
                _ => 50.,
            };
            self.particles.push(Particle {
                x,
                y,
                vx: self.rng.range(-30., 30.) * (1. + level),
                vy: self.rng.range(-80., -40.) * (1. + 0.5 * level),
                r: self.rng.range(1.5, 4.),
                hue: hue - self.hue_shift + self.rng.range(0., 60.),
                life: 1.,
            });
        }
        let canvas = &mut self.buffer;
        let damping = 0.98_f64.powf(dt * 30.);
        self.particles.retain_mut(|p| {
            p.x += p.vx * dt;
            p.y += p.vy * dt;
            p.vy += 20. * dt;
            p.vx *= damping;
            p.vy *= damping;
            p.life -= 0.5 * dt;
            if p.life <= 0. || p.y < 1. {
                return false;
            }
            if !paint {
                return true;
            }
            let ink = canvas.color(p.hue + self.hue_shift, p.life);
            let radius = (p.r * (0.45 + 0.55 * p.life)).max(0.5);
            if p.life > 0.35 {
                canvas.dot((p.x, p.y), radius + 2., ink.opacity(0.28));
            }
            canvas.dot((p.x, p.y), radius, ink);
            true
        });
    }
}

#[derive(serde::Serialize)]
struct Particle {
    x: f64,
    y: f64,
    vx: f64,
    vy: f64,
    r: f64,
    hue: f64,
    life: f64,
}

fn height(history: &[f64], f: f64) -> f64 {
    let pos = f.clamp(0., 1.) * (history.len() - 1) as f64;
    let l = pos as usize;
    let r = (l + 1).min(history.len() - 1);
    history[l] + (history[r] - history[l]) * pos.fract()
}

fn aurora(canvas: &mut Surface, level: f64, phase: f64, hue: f64, m: f64) {
    for (i, (frequency, shift, width)) in [(2.2, 0., 2.2), (3.1, 1.9, 1.6), (1.6, 3.7, 1.2)]
        .into_iter()
        .enumerate()
    {
        let k = i as f64;
        let live_amp = 1.5 + 19. * level * (1. - 0.22 * k);
        let amp = live_amp + (9. - live_amp) * m;
        let phase = phase * (1. + 0.3 * k * (1. - m)) + shift + (k * TAU / 3. - shift) * m;
        let frequency = frequency + (2. - frequency) * m;
        let color = canvas.color(hue + k * 45., 0.88);
        let mut last = (14., 29.);
        for j in 1..=100 {
            let f = j as f64 / 100.;
            let next = (
                14. + 272. * f,
                29. + amp * (PI * f).sin().max(0.).powf(1.4) * (TAU * f * frequency + phase).sin(),
            );
            canvas.line(last, next, width + 4., color.opacity(0.25));
            canvas.line(last, next, width, color);
            last = next;
        }
    }
}

fn ribbon(canvas: &mut Surface, history: &[f64], hue: f64, mirror: bool) {
    let edges = |x: f64| {
        let h = height(history, (x - 14.) / 272.);
        if mirror {
            (28. - 18. * h, 30. + 18. * h)
        } else {
            (48.8 - 22. * h, 50.)
        }
    };
    let ink = canvas.color(hue + 30., 0.3);
    canvas.fill(14., 286., |x| {
        let (top, bottom) = edges(x);
        (top, bottom, ink.opacity(((x - 14.) / 42.).min(1.)))
    });
    let mut last = edges(14.);
    for i in 1..=136 {
        let x = 14. + 2. * f64::from(i);
        let next = edges(x);
        let edge = canvas.color(
            hue + 60. * (x - 14.) / 272.,
            0.9 * ((x - 14.) / 42.).min(1.),
        );
        canvas.line((x - 2., last.0), (x, next.0), 1.6, edge);
        if mirror {
            canvas.line((x - 2., last.1), (x, next.1), 1.6, edge);
        }
        last = next;
    }
}

#[derive(Default, serde::Serialize)]
struct Glasses {
    levels: [f64; 9],
    velocity: [f64; 9],
    bubbles: Vec<Bubble>,
    splashes: Vec<(f64, f64, f64)>,
    carry: f64,
}

#[derive(serde::Serialize)]
struct Bubble {
    lane: usize,
    x: f64,
    y: f64,
    speed: f64,
    r: f64,
}

impl Glasses {
    fn draw(&mut self, c: &mut Surface, rng: &mut Rng, dt: f64, level: f64, hue: f64, time: f64) {
        let center = |i: usize| 14. + 272. * (i as f64 + 0.5) / 9.;
        self.carry += dt * (10. + 230. * level.powf(1.5));
        while self.carry >= 1. {
            self.carry -= 1.;
            let lane = (rng.next() * 9.) as usize;
            self.bubbles.push(Bubble {
                lane,
                x: center(lane) + rng.range(-6.6, 6.6),
                y: 50.,
                speed: (110. + 320. * level) * rng.range(0.8, 1.2),
                r: rng.range(1.4, 3.),
            });
        }
        self.bubbles.retain_mut(|b| {
            b.y -= b.speed * dt;
            let surface = 50. - self.levels[b.lane];
            if b.y - b.r <= surface {
                self.velocity[b.lane] += 15. * (b.speed / 300.) * (b.r / 2.4);
                self.splashes.push((b.x, surface, time));
                false
            } else {
                true
            }
        });
        for (i, (h, v)) in self.levels.iter_mut().zip(&mut self.velocity).enumerate() {
            *v = (*v - (80. + 6. * *h) * dt) * (-dt / 0.35).exp();
            *h = (*h + *v * dt).clamp(0., 38.);
            if *h <= 0. || *h >= 38. {
                *v = 0.;
            }
            let x = center(i);
            let top = 50. - *h;
            let ink = c.color(hue + i as f64 * 60. / 9., 0.6);
            if *h > 0.2 {
                c.fill(x - 10., x + 10., |_| (top, 50., ink));
            }
            for j in 0..4 {
                let f = f64::from(j);
                c.dot(
                    (x - 8. + f * 16. / 3., top - 1.),
                    1.8 + 0.6 * (time * 9. + f + i as f64).sin(),
                    c.color(hue + 40., 0.78),
                );
            }
            for y in [8., 50.] {
                c.line((x - 11., y), (x + 11., y), 1., ink);
            }
            for side in [x - 11., x + 11.] {
                c.line((side, 8.), (side, 50.), 1., ink);
            }
        }
        for b in &self.bubbles {
            c.ring((b.x, b.y), b.r, 1.1, c.color(hue + 45., 0.85));
        }
        self.splashes.retain(|&(x, y, start)| {
            let age = (time - start) / 0.3;
            if age >= 1. {
                return false;
            }
            c.ring(
                (x, y - 5. * age),
                1. + age * 3.,
                1.,
                c.color(hue + 30., 1. - age),
            );
            true
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    const LOOKS: [Look; 11] = [
        Look::Bars,
        Look::Ribbon,
        Look::Wave,
        Look::Aurora,
        Look::Pulse,
        Look::Dots,
        Look::Baitball,
        Look::Fish,
        Look::Glow,
        Look::Fizz,
        Look::Legacy,
    ];

    fn voice(t: f64) -> f64 {
        let syllable = 0.5 + 0.5 * (14. * t + 1.8 * (3.1 * t).cos()).sin();
        let phrase = 0.5 + 0.5 * (4.2 * t).cos();
        (0.03 + syllable * phrase).min(1.)
    }

    fn history(t: f64) -> [f64; 100] {
        std::array::from_fn(|i| voice(t - (99 - i) as f64 * 0.022))
    }

    #[test]
    fn all_looks_respond_to_voice_without_reallocating_the_bitmap() {
        for (light, scale) in [(false, 1.), (true, 1.25), (false, 1.5)] {
            let mut signatures = HashSet::new();
            for look in LOOKS {
                let mut spoken = Visual::new(scale, light, look, "blue");
                let mut quiet = Visual::new(scale, light, look, "blue");
                let buffer = spoken.buffer.pixels.as_ptr();
                for i in 1..=12 {
                    let t = i as f64 / 30.;
                    spoken.draw(t, voice(t), &history(t), false);
                    quiet.draw(t, 0., &[0.; 100], false);
                }
                let image = &spoken.buffer;
                assert_eq!(image.pixels.as_ptr(), buffer);
                assert_eq!(image.pixels.len(), image.width * image.height);
                let delta = image
                    .pixels
                    .iter()
                    .zip(&quiet.buffer.pixels)
                    .filter(|(x, y)| x != y)
                    .count();
                assert!(delta > 10, "{look:?} had only {delta} different pixels");
                assert!(
                    image
                        .pixels
                        .iter()
                        .all(|&rgb| rgb <= 0xffffff && rgb != 0xff00ff)
                );
                assert!(
                    signatures.insert(image.pixels.iter().map(|&p| u64::from(p)).sum::<u64>()),
                    "{look:?}"
                );
            }
        }
    }

    #[test]
    fn finish_keeps_moving_and_uses_the_recording_surface() {
        use ow_core::overlay::Feedback;
        use serde_json::json;
        use std::time::Duration;
        // Optional contact sheet, one row per look: listening, processing,
        // transcribing, cleanup and cancellation. Only synthetic data.
        let mut frames = Vec::new();
        let mut signatures = HashSet::new();
        for look in LOOKS {
            let mut v = Visual::new(1., false, look, "blue");
            let buffer = v.buffer.pixels.as_ptr();
            let mut t = 0.;
            for _ in 0..12 {
                t += 0.04;
                v.draw(t, voice(t), &history(t), false);
            }
            let frozen = history(t);
            let mut stages = vec![v.buffer.pixels.clone()];
            let mut previous = None;
            for (index, (event, steps)) in [
                (json!({"state":"Processing"}), 6),
                (
                    json!({"state":"Processing","processingStage":"transcribing"}),
                    12,
                ),
                (json!({"state":"CleaningUp"}), 15),
                (json!({"state":"MomentCanceled"}), 10),
            ]
            .into_iter()
            .enumerate()
            {
                let mut f = Feedback::start(&event, previous.as_ref(), None).unwrap();
                for _ in 0..steps {
                    f.advance(Duration::from_millis(40));
                    t += 0.04;
                    v.feedback(t, &frozen, &f);
                }
                let before = v.buffer.pixels.clone();
                f.advance(Duration::from_millis(40));
                t += 0.04;
                v.feedback(t, &frozen, &f);
                assert!(before != v.buffer.pixels, "{look:?} froze in stage {index}");
                assert_eq!(buffer, v.buffer.pixels.as_ptr());
                if index == 1 {
                    assert!(
                        signatures.insert(before.iter().map(|&a| u64::from(a)).sum::<u64>()),
                        "Duplicate finish for {look:?}"
                    );
                }
                previous = Some(f);
                stages.push(before);
            }
            for y in 0..v.buffer.height {
                let row = y * v.buffer.width;
                for stage in &stages {
                    for pixel in &stage[row..row + v.buffer.width] {
                        frames.extend_from_slice(&pixel.to_le_bytes());
                    }
                }
            }
        }
        if let Some(file) = std::env::var_os("OW_NATIVE_FINISH_FRAMES") {
            std::fs::write(file, frames).unwrap();
        }
    }

    #[test]
    fn one_sample_and_a_long_stall_are_safe_at_high_dpi() {
        for look in LOOKS {
            let mut v = Visual::new(2., true, look, "rose");
            for time in [0., 0.01, 20., 20.04] {
                v.draw(time, 1., &[1.], false);
            }
            assert!(v.buffer.pixels.iter().any(|&p| p != 0xfcfcfe), "{look:?}");
        }
    }

    /// Optional raw frame sequence from the actual startup renderer. Each
    /// frame holds 11 consecutive 432 x 74 top-down little-endian BGRX images.
    #[test]
    #[ignore = "writes a synthetic animation fixture"]
    fn render_native_waveform_looks() {
        use std::io::{BufWriter, Write};
        let mut file = BufWriter::new(
            std::fs::File::create(std::env::var_os("OW_NATIVE_LOOK_FRAMES").unwrap()).unwrap(),
        );
        let mut looks = LOOKS.map(|look| Visual::new(1.5, false, look, "blue"));
        let mut samples = Vec::new();
        for i in 1..=120 {
            let t = i as f64 / 30.;
            let past = history(t);
            for look in &mut looks {
                let start = std::time::Instant::now();
                look.draw(t, voice(t), &past, false);
                samples.push(start.elapsed());
                for p in &look.buffer.pixels {
                    file.write_all(&p.to_le_bytes()).unwrap();
                }
            }
        }
        file.flush().unwrap();
        samples.sort_unstable();
        eprintln!(
            "{} native frames at 150% DPI, median {:?}, p95 {:?}, max {:?}",
            samples.len(),
            samples[samples.len() / 2],
            samples[samples.len() * 95 / 100],
            samples.last().unwrap()
        );
    }
}
