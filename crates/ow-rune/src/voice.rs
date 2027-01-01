//! Real-time perceptual loudness ribbon, adaptive envelope normalization, multi-band spectrum,
//! and deterministic physics backing all 11 GPU overlay looks and mic level meters.
//!
//! Mirrors:
//! - `ui/src/overlays/loudness.ts` (dBFS perceptual loudness, 22ms sliding peak ribbon, instant
//!   attack / 60ms release, synthetic sample voice)
//! - `ui/src/overlays/oceanLooks.ts` (boids flocking school + 5-layer spring-damper ocean swells)
//! - `ui/src/overlays/looks.ts` (9-lane effervescent Fizz slosh physics, bubbles & splashes)
//! - `ui/src/overlays/particles.ts` (drift/turbulence/wind/gravity & 6-arm processing vortex)

use std::f32::consts::{PI, TAU};

pub const SAMPLES: usize = 100;
pub const BANDS: usize = 9;

/// Desk speech spans roughly -60 dBFS (silence floor) to -12 dBFS (loud speech ceiling).
pub const FLOOR_DB: f32 = -60.0;
pub const CEILING_DB: f32 = -12.0;

/// Instant/fast attack, 60 ms exponential release (matching `loudness.ts::RIBBON_RELEASE_S`).
pub const RIBBON_RELEASE_S: f32 = 0.06;

const SLOT_S: f32 = 0.022;
const MAX_FRAME_DT_S: f32 = 0.1;

pub(crate) const SIM_WIDTH: f32 = 300.0;
pub(crate) const SIM_EDGE: f32 = 14.0;
pub(crate) const SIM_BASE: f32 = 50.0;
pub(crate) const SIM_TOP: f32 = 6.0;

pub(crate) const OCEAN_FISH_COUNT: usize = 36;
pub(crate) const OCEAN_LAYERS: usize = 5;
pub(crate) const OCEAN_POINTS: usize = 36;
pub(crate) const OCEAN_TRAIL_LEN: usize = 6;

pub(crate) const FIZZ_LANES: usize = 9;
pub(crate) const MAX_FIZZ_BUBBLES: usize = 36;
pub(crate) const MAX_FIZZ_SPLASHES: usize = 20;

pub(crate) const MAX_PARTICLES: usize = 56;
const VORTEX_ARMS: usize = 6;

/// Deterministic Mulberry32 PRNG matching `ui/src/overlays/types.ts::SeededRng`.
#[derive(Clone, Copy, Debug)]
pub(crate) struct SeededRng {
    state: u32,
}

impl SeededRng {
    #[must_use]
    pub(crate) const fn new(seed: u32) -> Self {
        Self { state: seed }
    }

    pub(crate) fn next_f32(&mut self) -> f32 {
        self.state = self.state.wrapping_add(0x6d2b_79f5);
        let mut t = (self.state ^ (self.state >> 15)).wrapping_mul(1 | self.state);
        t = (t.wrapping_add((t ^ (t >> 7)).wrapping_mul(61 | t))) ^ t;
        ((t ^ (t >> 14)) as f32) / 4_294_967_296.0
    }

    pub(crate) fn uniform(&mut self, min: f32, max: f32) -> f32 {
        min + (max - min) * self.next_f32()
    }

    pub(crate) fn range(&mut self, max_exclusive: usize) -> usize {
        if max_exclusive == 0 {
            return 0;
        }
        ((self.next_f32() * max_exclusive as f32) as usize).min(max_exclusive - 1)
    }
}

/// Map a raw RMS audio level (`0.0..=1.0` fraction of full scale) to perceptual loudness (`0.0..=1.0`).
#[must_use]
pub fn level_to_height(rms: f32) -> f32 {
    if !rms.is_finite() || rms <= 0.0 {
        return 0.0;
    }
    let db = 20.0 * rms.log10();
    ((db - FLOOR_DB) / (CEILING_DB - FLOOR_DB)).clamp(0.0, 1.0)
}

/// Inverse of [`level_to_height`]: convert a normalized perceptual loudness (`0.0..=1.0`) to RMS.
#[must_use]
pub fn height_to_rms_level(height: f32) -> f32 {
    if !height.is_finite() || height <= 0.0 {
        return 0.0;
    }
    let db = FLOOR_DB + height.clamp(0.0, 1.0) * (CEILING_DB - FLOOR_DB);
    10.0_f32.powf(db / 20.0)
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct FishAgent {
    pub x: f32,
    pub y: f32,
    pub vx: f32,
    pub vy: f32,
    pub r: f32,
    pub hue: f32,
    pub phase: f32,
    pub trail: [[f32; 2]; OCEAN_TRAIL_LEN],
    pub trail_len: u8,
}

impl Default for FishAgent {
    fn default() -> Self {
        Self {
            x: SIM_WIDTH * 0.5,
            y: SIM_BASE - 2.0,
            vx: 0.0,
            vy: -20.0,
            r: 2.0,
            hue: 0.0,
            phase: 0.0,
            trail: [[SIM_WIDTH * 0.5, SIM_BASE - 2.0]; OCEAN_TRAIL_LEN],
            trail_len: 0,
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct OceanState {
    pub fish: [FishAgent; OCEAN_FISH_COUNT],
    pub u: [[f32; OCEAN_POINTS]; OCEAN_LAYERS],
    pub uv: [[f32; OCEAN_POINTS]; OCEAN_LAYERS],
    pub level: f32,
    pub work_time: f32,
    pub working: bool,
}

impl OceanState {
    const BOTTOM: f32 = 40.0;
    const GAP: f32 = 5.5;
    const GAP_MIN: f32 = 2.6;
    const SWELL: f32 = 1.8;
    const RANGE_SQ: f32 = 26.0 * 26.0;
    const COHESION: f32 = 1.4;
    const ALIGN: f32 = 1.6;
    const SEPARATE: f32 = 260.0;
    const ATTACK_S: f32 = 0.04;
    const RELEASE_S: f32 = 0.35;
    const VOICE_FLOOR: f32 = 0.15;
    const STEER: f32 = 15.0;

    fn new() -> Self {
        let mut rng = SeededRng::new(5);
        let mut fish = [FishAgent::default(); OCEAN_FISH_COUNT];
        for f in &mut fish {
            let x = rng.uniform(SIM_EDGE, SIM_WIDTH - SIM_EDGE);
            let y = SIM_BASE - rng.uniform(0.5, 3.5);
            *f = FishAgent {
                x,
                y,
                vx: rng.uniform(-25.0, 25.0),
                vy: -rng.uniform(20.0, 60.0),
                r: rng.uniform(1.5, 3.6),
                hue: rng.uniform(0.0, 70.0),
                phase: rng.uniform(0.0, TAU),
                trail: [[x, y]; OCEAN_TRAIL_LEN],
                trail_len: 1,
            };
        }
        Self {
            fish,
            u: [[0.0; OCEAN_POINTS]; OCEAN_LAYERS],
            uv: [[0.0; OCEAN_POINTS]; OCEAN_LAYERS],
            level: 0.0,
            work_time: 0.0,
            working: false,
        }
    }

    pub(crate) fn x_of(p: usize) -> f32 {
        SIM_EDGE + (SIM_WIDTH - 2.0 * SIM_EDGE) * (p as f32 / (OCEAN_POINTS - 1) as f32)
    }

    pub(crate) fn swell_at(&self, layer: usize, x: f32, t: f32) -> f32 {
        let fl = layer as f32;
        Self::SWELL
            * (1.0 + 1.2 * self.level)
            * ((x * 0.045 - t * 1.9 + fl * 0.7).sin() * 0.7
                + (x * 0.11 + t * 1.3 + fl * 1.9).sin() * 0.3)
    }

    pub(crate) fn y_of(&self, layer: usize, p: usize, t: f32) -> f32 {
        let x = Self::x_of(p);
        Self::BOTTOM - layer as f32 * Self::GAP - self.u[layer][p] - self.swell_at(layer, x, t)
    }

    fn step(&mut self, dt: f32, shown: f32, t: f32, working: bool) {
        if dt <= 0.0 {
            return;
        }
        if working {
            if !self.working {
                self.working = true;
                self.work_time = 0.0;
            }
            self.work_time += dt;
        } else {
            self.working = false;
            self.work_time = 0.0;
            let lifted = ((shown - Self::VOICE_FLOOR).max(0.0)) / (1.0 - Self::VOICE_FLOOR);
            let tau = if lifted > self.level {
                Self::ATTACK_S
            } else {
                Self::RELEASE_S
            };
            self.level += (lifted - self.level) * (1.0 - (-dt / tau).exp());
        }

        let lift = 4.0 + 40.0 * self.level;
        let speed = 18.0 + 70.0 * self.level;
        let morph = if self.working {
            let m = (self.work_time / 0.5).clamp(0.0, 1.0);
            m * m * (3.0 - 2.0 * m)
        } else {
            0.0
        };
        let damp_x = 0.94_f32.powf(dt * 30.0);
        let damp_y = 0.90_f32.powf(dt * 30.0);

        let snapshot = self.fish;
        let mut accel = [[0.0_f32; 2]; OCEAN_FISH_COUNT];

        for i in 0..OCEAN_FISH_COUNT {
            let f = snapshot[i];
            let (mut ax, mut ay) = (0.0_f32, 0.0_f32);
            let (mut cx, mut cy) = (0.0_f32, 0.0_f32);
            let (mut avx, mut avy) = (0.0_f32, 0.0_f32);
            let mut n = 0.0_f32;

            for (j, o) in snapshot.iter().enumerate() {
                if i == j {
                    continue;
                }
                let dx = o.x - f.x;
                let dy = o.y - f.y;
                let d2 = dx * dx + dy * dy;
                if d2 >= Self::RANGE_SQ {
                    continue;
                }
                n += 1.0;
                cx += o.x;
                cy += o.y;
                avx += o.vx;
                avy += o.vy;
                if d2 > 0.01 && d2 < 49.0 {
                    let d = d2.sqrt();
                    let push = (Self::SEPARATE * (1.0 - d / 7.0)) / d;
                    ax -= dx * push;
                    ay -= dy * push;
                }
            }

            if n > 0.0 {
                ax += (cx / n - f.x) * Self::COHESION + (avx / n - f.vx) * Self::ALIGN;
                ay += (cy / n - f.y) * Self::COHESION + (avy / n - f.vy) * Self::ALIGN;
            }

            // Live wave steering
            let wave = 0.55 + 0.45 * (f.x * 0.035 - t * 2.2 + f.phase * 0.3).sin();
            let target_y = SIM_BASE - 3.0 - lift * wave;
            let rx = (t * 0.7 + f.y * 0.05).sin() * speed * 0.8;
            let ry = (target_y - f.y) * Self::STEER;

            let (sx, sy) = if self.working {
                // Smooth elliptical wheel around center while transcribing
                let wcx = SIM_WIDTH * 0.5;
                let wcy = SIM_BASE - 14.0;
                let dx = f.x - wcx;
                let dy = (f.y - wcy) * 2.6;
                let d = dx.hypot(dy) + 0.01;
                let pull = (32.0 - d) * 3.8;
                let spin = 115.0;
                let wx = (dx / d) * pull - (dy / d) * spin;
                let wy = ((dy / d) * pull + (dx / d) * spin) / 2.6;
                (rx + (wx - rx) * morph, ry + (wy - ry) * morph)
            } else {
                (rx, ry)
            };

            accel[i] = [ax + sx, ay + sy];
        }

        let cap = if self.working {
            165.0
        } else {
            speed * 1.6 + 50.0
        };

        for (i, f) in self.fish.iter_mut().enumerate() {
            // Shift trail buffer
            let len = (f.trail_len as usize).min(OCEAN_TRAIL_LEN);
            if len < OCEAN_TRAIL_LEN {
                f.trail[len] = [f.x, f.y];
                f.trail_len = (len + 1) as u8;
            } else {
                f.trail.rotate_left(1);
                f.trail[OCEAN_TRAIL_LEN - 1] = [f.x, f.y];
            }

            f.vx = (f.vx + accel[i][0] * dt) * damp_x;
            f.vy = (f.vy + accel[i][1] * dt) * damp_y;
            let sp = f.vx.hypot(f.vy);
            if sp > cap && sp > 0.0 {
                let k = cap / sp;
                f.vx *= k;
                f.vy *= k;
            }
            f.x += f.vx * dt;
            f.y += f.vy * dt;
            if f.x < SIM_EDGE {
                f.x = SIM_EDGE;
                f.vx = f.vx.abs();
            } else if f.x > SIM_WIDTH - SIM_EDGE {
                f.x = SIM_WIDTH - SIM_EDGE;
                f.vx = -f.vx.abs();
            }
            f.y = f.y.clamp(SIM_TOP, SIM_BASE - f.r);
        }

        // Lift the 5-layer spring-damper swells above the swimming school (2 substeps)
        let span = ((SIM_WIDTH - 2.0 * SIM_EDGE) / (OCEAN_POINTS - 1) as f32).max(1.0);
        let mut tops = [SIM_BASE; OCEAN_POINTS];
        for f in &self.fish {
            let p = ((f.x - SIM_EDGE) / span).round() as isize;
            for q in (p - 1)..=(p + 1) {
                if (0..OCEAN_POINTS as isize).contains(&q) {
                    let idx = q as usize;
                    tops[idx] = tops[idx].min(f.y - f.r - 1.0);
                }
            }
        }

        let h = dt * 0.5;
        let mut acc = [0.0_f32; OCEAN_POINTS];
        for _ in 0..2 {
            for layer in 0..OCEAN_LAYERS {
                for (i, acc_slot) in acc.iter_mut().enumerate() {
                    let left = if i > 0 {
                        self.u[layer][i - 1]
                    } else {
                        self.u[layer][i]
                    };
                    let right = if i + 1 < OCEAN_POINTS {
                        self.u[layer][i + 1]
                    } else {
                        self.u[layer][i]
                    };
                    *acc_slot = -26.0 * self.u[layer][i]
                        + (700.0 / 9.0) * (left + right - 2.0 * self.u[layer][i])
                        - 3.2 * self.uv[layer][i];
                }
                for (i, &a) in acc.iter().enumerate() {
                    self.uv[layer][i] += a * h;
                    self.u[layer][i] += self.uv[layer][i] * h;
                }
            }

            for (i, &top) in tops.iter().enumerate() {
                let y0 = self.y_of(0, i, t);
                if top < y0 {
                    let push = y0 - top;
                    self.u[0][i] += push * 0.4;
                    self.uv[0][i] = self.uv[0][i].max(push * 5.0);
                }
                for layer in 1..OCEAN_LAYERS {
                    let below = self.y_of(layer - 1, i, t);
                    let above = self.y_of(layer, i, t);
                    if above > below - Self::GAP_MIN {
                        self.u[layer][i] += above - (below - Self::GAP_MIN);
                        self.uv[layer][i] = self.uv[layer][i].max(self.uv[layer - 1][i] * 0.85);
                    }
                }
                for layer in 0..OCEAN_LAYERS {
                    let ceiling = SIM_TOP + (OCEAN_LAYERS - 1 - layer) as f32 * Self::GAP_MIN;
                    let over = ceiling - self.y_of(layer, i, t);
                    if over > 0.0 {
                        self.u[layer][i] -= over;
                        self.uv[layer][i] = self.uv[layer][i].min(0.0);
                    }
                    self.u[layer][i] = self.u[layer][i].max(-4.0);
                }
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct FizzBubble {
    pub lane: u8,
    pub x: f32,
    pub y: f32,
    pub vy: f32,
    pub r: f32,
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct FizzSplash {
    pub start: f32,
    pub x: f32,
    pub y: f32,
}

#[derive(Clone, Debug)]
pub(crate) struct FizzState {
    pub levels: [f32; FIZZ_LANES],
    pub velocities: [f32; FIZZ_LANES],
    pub work_from: [f32; FIZZ_LANES],
    pub bubbles: [FizzBubble; MAX_FIZZ_BUBBLES],
    pub bubble_count: usize,
    pub splashes: [FizzSplash; MAX_FIZZ_SPLASHES],
    pub splash_count: usize,
    carry: f32,
    rng: SeededRng,
}

impl FizzState {
    const KICK: f32 = 16.0;
    const GRAVITY: f32 = 80.0;
    const LEAK: f32 = 6.0;
    const SLOSH_S: f32 = 0.35;
    const MAX_H: f32 = 38.0;

    fn new() -> Self {
        Self {
            levels: [0.0; FIZZ_LANES],
            velocities: [0.0; FIZZ_LANES],
            work_from: [0.0; FIZZ_LANES],
            bubbles: [FizzBubble::default(); MAX_FIZZ_BUBBLES],
            bubble_count: 0,
            splashes: [FizzSplash::default(); MAX_FIZZ_SPLASHES],
            splash_count: 0,
            carry: 0.0,
            rng: SeededRng::new(11),
        }
    }

    fn pitch() -> f32 {
        (SIM_WIDTH - 2.0 * SIM_EDGE) / FIZZ_LANES as f32
    }

    fn lane_x(lane: usize) -> f32 {
        SIM_EDGE + Self::pitch() * (lane as f32 + 0.5)
    }

    fn spawn(&mut self, rate: f32, speed: f32, dt: f32) {
        self.carry += rate * dt;
        while self.carry >= 1.0 {
            self.carry -= 1.0;
            let lane = self.rng.range(FIZZ_LANES);
            let b = FizzBubble {
                lane: lane as u8,
                x: Self::lane_x(lane) + self.rng.uniform(-0.3, 0.3) * (Self::pitch() - 8.0),
                y: SIM_BASE,
                vy: -speed * self.rng.uniform(0.8, 1.2),
                r: self.rng.uniform(1.4, 3.0),
            };
            if self.bubble_count < MAX_FIZZ_BUBBLES {
                self.bubbles[self.bubble_count] = b;
                self.bubble_count += 1;
            }
        }
    }

    fn push_splash(&mut self, splash: FizzSplash) {
        if self.splash_count < MAX_FIZZ_SPLASHES {
            self.splashes[self.splash_count] = splash;
            self.splash_count += 1;
        } else {
            self.splashes.rotate_left(1);
            self.splashes[MAX_FIZZ_SPLASHES - 1] = splash;
        }
    }

    fn rise(&mut self, dt: f32, now: f32, lift: bool) {
        let mut write = 0usize;
        for read in 0..self.bubble_count {
            let mut b = self.bubbles[read];
            b.y += b.vy * dt;
            let lane = (b.lane as usize).min(FIZZ_LANES - 1);
            let surface = SIM_BASE - self.levels[lane];
            if b.y - b.r <= surface {
                if lift {
                    self.velocities[lane] += Self::KICK * (b.vy.abs() / 300.0) * (b.r / 2.4);
                }
                self.push_splash(FizzSplash {
                    start: now,
                    x: b.x,
                    y: surface,
                });
            } else if b.y > -10.0 {
                self.bubbles[write] = b;
                write += 1;
            }
        }
        self.bubble_count = write;

        let mut sw = 0usize;
        for sr in 0..self.splash_count {
            if now - self.splashes[sr].start < 0.3 {
                self.splashes[sw] = self.splashes[sr];
                sw += 1;
            }
        }
        self.splash_count = sw;
    }

    fn step_listen(&mut self, dt: f32, now: f32, level: f32, bands: &[f32; BANDS]) {
        self.spawn(10.0 + 230.0 * level.powf(1.5), 110.0 + 320.0 * level, dt);
        self.rise(dt, now, true);
        let decay = (-dt / Self::SLOSH_S).exp();
        for (i, &band_val) in bands.iter().enumerate().take(FIZZ_LANES) {
            // Subtle band-driven slosh energy keeps every lane organically reactive to speech
            let band_drive = band_val * 28.0;
            self.velocities[i] += (band_drive - Self::GRAVITY - Self::LEAK * self.levels[i]) * dt;
            self.velocities[i] *= decay;
            let next = (self.levels[i] + self.velocities[i] * dt).clamp(0.0, Self::MAX_H);
            if next <= 0.0 || next >= Self::MAX_H {
                self.velocities[i] = 0.0;
            }
            self.levels[i] = next;
        }
    }

    fn begin_work(&mut self) {
        self.work_from = self.levels;
    }

    fn step_work(&mut self, dt: f32, now: f32) {
        self.spawn(48.0, 195.0, dt);
        self.rise(dt, now, false);
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct SimParticle {
    pub x: f32,
    pub y: f32,
    pub vx: f32,
    pub vy: f32,
    pub size: f32,
    pub life: f32,
    pub hue: f32,
}

#[derive(Clone, Debug)]
pub(crate) struct ParticleField {
    pub particles: [SimParticle; MAX_PARTICLES],
    pub count: usize,
    emit_carry: f32,
    vortex_arm: usize,
    rng: SeededRng,
}

impl ParticleField {
    fn new() -> Self {
        // Classic consists entirely of particles. Seed the first frame
        // without advancing the recording clock or simulating microphone input.
        let mut field = Self {
            particles: [SimParticle::default(); MAX_PARTICLES],
            count: 0,
            emit_carry: 4.0,
            vortex_arm: 0,
            rng: SeededRng::new(42),
        };
        field.step_listen(0.0, 0.0, 0.0, &[0.0; SAMPLES]);
        field
    }

    fn push(&mut self, p: SimParticle) {
        if self.count < MAX_PARTICLES {
            self.particles[self.count] = p;
            self.count += 1;
        } else {
            self.particles.rotate_left(1);
            self.particles[MAX_PARTICLES - 1] = p;
        }
    }

    fn step_listen(&mut self, dt: f32, now: f32, energy: f32, history: &[f32; SAMPLES]) {
        let rate = 24.0 * (1.0 + energy * 2.6);
        self.emit_carry += rate * dt;
        while self.emit_carry >= 1.0 {
            self.emit_carry -= 1.0;
            let f = self.rng.uniform(0.05, 0.95);
            let x = SIM_EDGE + (SIM_WIDTH - 2.0 * SIM_EDGE) * f;
            let idx = ((f * (SAMPLES - 1) as f32) as usize).min(SAMPLES - 1);
            let crest_y = SIM_BASE - 24.0 * history[idx];
            let p = SimParticle {
                x,
                y: crest_y,
                vx: self.rng.uniform(-28.0, 28.0) * (1.0 + energy),
                vy: self.rng.uniform(-72.0, -34.0) * (1.0 + energy * 0.5),
                size: self.rng.uniform(1.4, 3.3),
                life: 1.0,
                hue: (now * 50.0 + self.rng.uniform(0.0, 65.0)).rem_euclid(360.0),
            };
            self.push(p);
        }

        let mult = 1.0 + energy * 2.0;
        let damp = 0.975_f32.powf(dt * 30.0);
        let mut write = 0usize;
        for read in 0..self.count {
            let mut p = self.particles[read];
            let turb_x = (now * 3.0 + p.x * 0.1).sin() * 10.0 * mult;
            let turb_y = (now * 2.5 + p.y * 0.1).cos() * 7.0 * mult;
            p.vx += (turb_x + now.sin() * 5.0) * dt;
            p.vy += (turb_y + 20.0) * dt;
            p.vx *= damp;
            p.vy *= damp;
            p.x += p.vx * dt;
            p.y += p.vy * dt;
            if p.x <= 4.0 || p.x >= SIM_WIDTH - 4.0 {
                p.vx *= -0.75;
                p.x = p.x.clamp(4.0, SIM_WIDTH - 4.0);
            }
            if p.y >= SIM_BASE {
                p.vy *= -0.55;
                p.y = SIM_BASE;
            }
            p.life -= dt * 0.65;
            if p.life > 0.0 {
                self.particles[write] = p;
                write += 1;
            }
        }
        self.count = write;
    }

    fn step_work(&mut self, dt: f32, now: f32) {
        let cx = SIM_WIDTH * 0.5;
        let cy = 28.0;
        self.emit_carry += 72.0 * dt;
        while self.emit_carry >= 1.0 {
            self.emit_carry -= 1.0;
            let arm = self.vortex_arm;
            self.vortex_arm = (arm + 1) % VORTEX_ARMS;
            let angle = (arm as f32 / VORTEX_ARMS as f32) * TAU + now * 2.2;
            let radius = 24.0 + 8.0 * (now * 3.0).sin();
            let (sin_a, cos_a) = angle.sin_cos();
            let size = self.rng.uniform(1.5, 3.0);
            self.push(SimParticle {
                x: cx + radius * cos_a,
                y: cy + radius * sin_a * 0.62,
                vx: -sin_a * 48.0,
                vy: cos_a * 34.0,
                size,
                life: 1.0,
                hue: (angle.to_degrees() + now * 55.0).rem_euclid(360.0),
            });
        }

        let damp = 0.94_f32.powf(dt * 30.0);
        let mut write = 0usize;
        for read in 0..self.count {
            let mut p = self.particles[read];
            let dx = p.x - cx;
            let dy = p.y - cy;
            let dist = dx.hypot(dy);
            if dist > 0.5 {
                let radial = -55.0 / (dist + 1.0);
                let tangent = 110.0;
                p.vx += ((dx / dist) * radial + (-dy / dist) * tangent) * dt;
                p.vy += ((dy / dist) * radial + (dx / dist) * tangent * 0.72) * dt;
            }
            p.vx *= damp;
            p.vy *= damp;
            p.x += p.vx * dt;
            p.y += p.vy * dt;
            p.life -= dt * 0.62;
            if p.life > 0.0 {
                self.particles[write] = p;
                write += 1;
            }
        }
        self.count = write;
    }
}

#[derive(Clone, Debug)]
pub struct Voice {
    pub history: [f32; SAMPLES],
    pub shown: f32,
    pub hue: f32,
    pub phase: f32,
    pub amplitude: f32,
    pub ripples: Vec<f32>,
    pub time: f32,
    /// Perceptual 9-band speech energy spectrum (`0.0..=1.0`), lively across lows, mids, and air.
    pub bands: [f32; BANDS],
    /// Syllable-onset transient burst (`0.0..=1.0`) for crisp reactive visual accents.
    pub onset: f32,
    /// Decaying peak-hold marker (`0.0..=1.0`) for level meters.
    pub peak_hold: f32,
    /// Adaptive ambient noise floor tracked gently during quiet pauses.
    pub noise_floor: f32,
    /// Adaptive speech ceiling tracked smoothly so both quiet and hot mics stay expressive.
    pub adaptive_peak: f32,
    /// Organic harmonic micro-modulation driven by vocal energy and phase.
    pub harmonic_jitter: f32,
    /// Frozen speech contour captured when entering transcribing/work animations.
    pub work_snapshot: [f32; SAMPLES],
    pub(crate) ocean: OceanState,
    pub(crate) fizz: FizzState,
    pub(crate) particles: ParticleField,
    pending_peak: f32,
    last_level: f32,
    slot_peak: f32,
    carry: f32,
    peak_hold_timer: f32,
    in_work: bool,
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
            bands: [0.0; BANDS],
            onset: 0.0,
            peak_hold: 0.0,
            noise_floor: 0.025,
            adaptive_peak: 0.78,
            harmonic_jitter: 0.0,
            work_snapshot: [0.0; SAMPLES],
            ocean: OceanState::new(),
            fizz: FizzState::new(),
            particles: ParticleField::new(),
            pending_peak: 0.0,
            last_level: 0.0,
            slot_peak: 0.0,
            carry: 0.0,
            peak_hold_timer: 0.0,
            in_work: false,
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

    /// Feed a raw RMS audio level (`0.0..=1.0`), mapped via perceptual dBFS into the peak latch.
    pub fn hear_rms(&mut self, rms: f32) {
        let perceptual = level_to_height(rms);
        self.pending_peak = self.pending_peak.max(perceptual);
    }

    /// Advance the meter and physics by `dt` seconds given the latest microphone level (`0.0..=1.0`).
    pub fn advance(&mut self, dt: f32, heard: f32) {
        let dt = dt.clamp(0.0, MAX_FRAME_DT_S);
        let raw = if heard.is_finite() {
            heard.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let heard = raw.max(self.pending_peak);
        self.pending_peak = 0.0;
        self.in_work = false;
        self.time += dt;

        // 1. Adaptive noise-floor & peak-ceiling normalization
        if heard < self.noise_floor {
            self.noise_floor += (heard - self.noise_floor) * (1.0 - (-dt / 0.25).exp());
        } else if heard < self.noise_floor + 0.10 {
            self.noise_floor += (heard - self.noise_floor) * (1.0 - (-dt / 3.5).exp());
        }
        self.noise_floor = self.noise_floor.clamp(0.0, 0.12);

        let floor_trim = self.noise_floor * 0.65;
        let above = (heard - floor_trim).max(0.0);
        if above > self.adaptive_peak {
            self.adaptive_peak += (above - self.adaptive_peak) * (1.0 - (-dt / 0.08).exp());
        } else {
            self.adaptive_peak += (0.72 - self.adaptive_peak) * (1.0 - (-dt / 6.0).exp());
        }
        self.adaptive_peak = self.adaptive_peak.clamp(0.42, 1.0);

        let target = if heard <= 0.025 {
            heard
        } else {
            let norm = (above / (self.adaptive_peak - floor_trim).max(0.42)).clamp(0.0, 1.0);
            heard.max(norm * 0.94).clamp(0.0, 1.0)
        };

        // 2. Instant/fast speech-onset attack + smooth 60 ms release (`loudness.ts` ballistics)
        let prev_shown = self.shown;
        if target >= self.shown {
            if target - self.shown > 0.14 {
                self.shown = target;
            } else {
                self.shown += (target - self.shown) * (1.0 - (-dt / 0.012).exp());
            }
        } else {
            self.shown += (target - self.shown) * (1.0 - (-dt / RIBBON_RELEASE_S).exp());
        }

        // 3. Peak-hold tracker (holds peaks briefly for crisp meter feedback, then glides down)
        if self.shown >= self.peak_hold {
            self.peak_hold = self.shown;
            self.peak_hold_timer = 0.28;
        } else if self.peak_hold_timer > 0.0 {
            self.peak_hold_timer = (self.peak_hold_timer - dt).max(0.0);
        } else {
            self.peak_hold = (self.peak_hold - dt * 0.75).max(self.shown);
        }

        // 4. Syllable-onset detector
        let slope = (self.shown - prev_shown).max(0.0);
        let impulse = (slope * 7.5).min(1.0);
        if impulse > self.onset {
            self.onset = impulse;
        } else {
            self.onset *= (-dt / 0.09).exp();
        }

        // 5. 22 ms sliding peak ribbon (100 samples = 2.2 seconds)
        self.slot_peak = self.slot_peak.max(self.shown);
        self.carry += dt;
        while self.carry >= SLOT_S {
            self.carry -= SLOT_S;
            self.history.rotate_left(1);
            self.history[SAMPLES - 1] = self.slot_peak;
            self.slot_peak = self.shown;
        }

        // 6. Harmonic phase, amplitude, and hue progression
        self.hue = 130.0 + self.time * 18.0;
        self.amplitude += (self.shown - self.amplitude) * (1.0 - (-dt / 0.05).exp());
        self.phase += dt * (2.0 + 7.0 * self.shown);
        self.harmonic_jitter =
            (0.5 + 0.5 * (self.time * 11.3 + self.phase * 1.4).sin()) * self.shown;

        // 7. Syllable ripples for Pulse
        let last_ripple = self.ripples.last().copied().unwrap_or(-1.0);
        if self.shown > 0.48
            && self.shown - self.last_level > 0.06
            && self.time - last_ripple > 0.16
        {
            self.ripples.push(self.time);
        }
        self.last_level = self.shown;
        let now = self.time;
        self.ripples.retain(|r| now - r < 0.8);

        // 8. Perceptual 9-band energy spectrum (low warmth -> mid formants -> consonant air)
        for (i, band) in self.bands.iter_mut().enumerate() {
            let fi = i as f32 / (BANDS - 1) as f32;
            let lag_frac = (1.0 - fi * 0.24).clamp(0.0, 1.0);
            let hist_tap = sample_ribbon(&self.history, lag_frac);
            let formant_bell = 0.68 + 0.32 * (PI * (0.18 + 0.68 * fi)).sin().max(0.0);
            let harmonic = 0.78 + 0.22 * (self.phase * (1.1 + fi * 1.7) + i as f32 * 1.37).sin();
            let transient_boost = self.onset * (0.15 + 0.42 * fi);
            let desired = ((0.62 * self.shown + 0.38 * hist_tap) * formant_bell * harmonic
                + transient_boost)
                .clamp(0.0, 1.0);
            let tau = if desired >= *band {
                0.014 + 0.010 * (1.0 - fi)
            } else {
                0.075 + 0.055 * (1.0 - fi)
            };
            *band += (desired - *band) * (1.0 - (-dt / tau).exp());
        }

        // 9. Physics simulations for Ocean looks, Fizz, and Particle looks
        self.ocean.step(dt, self.shown, self.time, false);
        self.fizz
            .step_listen(dt, self.time, self.shown, &self.bands);
        self.particles
            .step_listen(dt, self.time, self.shown, &self.history);
    }

    /// Continue animating during transcription/processing without pushing new audio peaks.
    pub fn work(&mut self, dt: f32) {
        let dt = dt.clamp(0.0, MAX_FRAME_DT_S);
        if !self.in_work {
            self.in_work = true;
            self.work_snapshot = self.history;
            self.fizz.begin_work();
        }
        self.time += dt;
        self.phase += dt * 6.0;
        self.hue = 130.0 + self.time * 18.0;
        self.onset *= (-dt / 0.09).exp();
        let now = self.time;
        self.ripples.retain(|r| now - r < 0.8);

        self.ocean.step(dt, self.shown, self.time, true);
        self.fizz.step_work(dt, self.time);
        self.particles.step_work(dt, self.time);
    }

    /// Interpolated loudness (`0.0..=1.0`) at horizontal fraction `f` (`0.0` oldest .. `1.0` newest).
    #[must_use]
    pub fn at(&self, f: f32) -> f32 {
        sample_ribbon(&self.history, f)
    }

    /// Interpolated loudness from the frozen transcribing snapshot (falls back to live history).
    #[must_use]
    pub fn snap_at(&self, f: f32) -> f32 {
        if self.in_work {
            sample_ribbon(&self.work_snapshot, f)
        } else {
            sample_ribbon(&self.history, f)
        }
    }

    /// Perceptual energy (`0.0..=1.0`) for frequency band `0..BANDS`.
    #[must_use]
    pub fn band(&self, index: usize) -> f32 {
        self.bands[index.min(BANDS - 1)]
    }

    /// Smoothed ocean swell lift (`0.0..=1.0`) driven by speech above the voice floor.
    #[must_use]
    pub fn ocean_level(&self) -> f32 {
        self.ocean.level
    }
}

fn sample_ribbon(buf: &[f32; SAMPLES], f: f32) -> f32 {
    let pos = f.clamp(0.0, 1.0) * (SAMPLES - 1) as f32;
    let i = pos as usize;
    let j = (i + 1).min(SAMPLES - 1);
    buf[i] + (buf[j] - buf[i]) * (pos - i as f32)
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

/// Raw RMS word peaks from `ui/src/overlays/loudness.ts::SAMPLE_VOICE_WORDS`.
const RMS_WORDS: [(f32, f32, f32); 12] = [
    (0.50, 0.1828, 0.1053),
    (0.7461, 0.2487, 0.1151),
    (1.0307, 0.1424, 0.1405),
    (1.2264, 0.1822, 0.1595),
    (1.4809, 0.2906, 0.0972),
    (1.8590, 0.1671, 0.1162),
    (2.90, 0.2342, 0.1290),
    (3.2246, 0.1515, 0.1310),
    (3.4593, 0.1942, 0.0437),
    (3.7614, 0.2251, 0.1263),
    (4.0956, 0.2685, 0.1505),
    (4.4297, 0.2842, 0.0934),
];

/// Synthetic perceptual loudness curve (`0.0..=1.0`) at `t` seconds for Settings previews & snapshots.
#[must_use]
pub fn sample_level(t: f32) -> f32 {
    let t = t.rem_euclid(4.9);
    let mut out: f32 = 0.05 + 0.025 * (t * 37.0).sin();
    for (start, len, peak) in WORDS {
        if (start..=start + len).contains(&t) {
            let shape = (PI * (t - start) / len).sin().max(0.0);
            out = out.max(peak * shape.powf(0.7));
        }
    }
    out
}

/// Synthetic raw RMS curve (`0.0..~0.16`) matching `loudness.ts::sampleVoiceLevel`.
#[must_use]
pub fn sample_rms_level(t: f32) -> f32 {
    let t = t.rem_euclid(4.9);
    let mut out: f32 = 0.0025 + 0.001 * (t * 37.0).sin();
    for (start, len, peak) in RMS_WORDS {
        if (start..=start + len).contains(&t) {
            let shape = (PI * (t - start) / len).sin().max(0.0);
            out = out.max(peak * shape.powf(0.7));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dbfs_mapping_roundtrips_and_clamps() {
        assert_eq!(level_to_height(0.0), 0.0);
        assert_eq!(level_to_height(-0.5), 0.0);
        assert!((level_to_height(1.0) - 1.0).abs() < 1e-4);
        let mid_rms = height_to_rms_level(0.5);
        assert!((level_to_height(mid_rms) - 0.5).abs() < 1e-3);
        assert!(level_to_height(sample_rms_level(1.3)) > 0.7);
    }

    #[test]
    fn envelope_attack_release_and_multiband_dynamics() {
        let mut v = Voice::new();
        // Rapid speech onset jumps immediately
        v.advance(1.0 / 60.0, 0.85);
        assert!(v.shown > 0.75);
        assert!(v.onset > 0.5);
        assert!(v.peak_hold >= v.shown);

        // Smooth decay during silence
        for _ in 0..30 {
            v.advance(1.0 / 60.0, 0.0);
        }
        assert!(v.shown < 0.05);
        assert!(v.bands.iter().all(|&b| (0.0..=1.0).contains(&b)));
    }

    #[test]
    fn sample_voice_populates_physics_and_work_snapshot() {
        let mut v = Voice::sample();
        assert!(v.history.iter().any(|&h| h > 0.5));
        assert!(v.ocean_level() > 0.05);
        assert!(v.particles.count > 0);
        assert!(v.fizz.levels.iter().any(|&h| h > 0.5));

        let pre = v.at(0.75);
        v.work(1.0 / 60.0);
        assert!((v.snap_at(0.75) - pre).abs() < 1e-4);
        for _ in 0..30 {
            v.work(1.0 / 60.0);
        }
        assert!(v.particles.count > 0);
    }
}
