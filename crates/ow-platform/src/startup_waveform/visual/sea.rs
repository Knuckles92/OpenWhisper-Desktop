//! Ocean looks. The five spring layers and steering constants are shared
//! conceptually with oceanLooks.ts. Never simulate a hidden native window.
use super::{Look, Rng, Surface, TAU, surface::Ink};

const POINTS: usize = 48;
const STEP: f64 = 272. / (POINTS - 1) as f64;
const LAYERS: usize = 5;
type Heights = [[f64; POINTS]; LAYERS];

#[derive(serde::Serialize)]
struct Fish {
    x: f64,
    y: f64,
    vx: f64,
    vy: f64,
    r: f64,
    hue: f64,
    phase: f64,
    trail: [(f64, f64); 7],
}

pub(super) struct School {
    look: Look,
    fish: Vec<Fish>,
    time: f64,
    level: f64,
    lift: Heights,
    speed: Heights,
}

impl School {
    pub(super) fn new(look: Look) -> Self {
        let mut rng = Rng(5);
        let count = if look == Look::Fish { 44 } else { 56 };
        let fish = (0..count)
            .map(|_| {
                let x = rng.range(14., 286.);
                let y = 50. - rng.range(0.5, 3.);
                Fish {
                    x,
                    y,
                    vx: rng.range(-25., 25.),
                    vy: -rng.range(20., 60.),
                    r: rng.range(1.4, 3.8),
                    hue: rng.range(0., 70.),
                    phase: rng.range(0., TAU),
                    trail: [(x, y); 7],
                }
            })
            .collect();
        Self {
            look,
            fish,
            time: 0.,
            level: 0.,
            lift: [[0.; POINTS]; LAYERS],
            speed: [[0.; POINTS]; LAYERS],
        }
    }

    pub(super) fn snapshot(&self) -> serde_json::Value {
        serde_json::json!({
            "fish":self.fish, "time":self.time, "level":self.level,
            "lift":self.lift.each_ref().map(|row|row.as_slice()),
            "speed":self.speed.each_ref().map(|row|row.as_slice()),
        })
    }

    fn flock(&self, fish: &Fish) -> (f64, f64) {
        let (mut fx, mut fy, mut ax, mut ay, mut n) = (0., 0., 0., 0., 0.);
        let pull = if self.look == Look::Baitball {
            0.6
        } else {
            1.4
        };
        for other in &self.fish {
            let (dx, dy) = (other.x - fish.x, other.y - fish.y);
            let d2 = dx * dx + dy * dy;
            if d2 >= 26. * 26. || std::ptr::eq(fish, other) {
                continue;
            }
            n += 1.;
            fx += dx * pull + (other.vx - fish.vx) * 1.6;
            fy += dy * pull + (other.vy - fish.vy) * 1.6;
            if d2 > 0.01 && d2 < 49. {
                let d = d2.sqrt();
                let push = 260. * (1. - d / 7.) / d;
                ax -= dx * push;
                ay -= dy * push;
            }
        }
        if n > 0. {
            ax += fx / n;
            ay += fy / n;
        }
        (ax, ay)
    }

    fn swim(&mut self, dt: f64, morph: f64, rate: f64) {
        let t = self.time;
        let lift = 4. + 40. * self.level;
        let speed = 18. + 70. * self.level;
        let mean = self.fish.iter().map(|f| f.y).sum::<f64>() / self.fish.len() as f64;
        let damping = (0.94_f64.powf(dt * 30.), 0.9_f64.powf(dt * 30.));
        for i in 0..self.fish.len() {
            let (mut ax, mut ay) = self.flock(&self.fish[i]);
            let f = &mut self.fish[i];
            let (flock_x, flock_y) = (ax, ay);
            if self.look == Look::Baitball {
                let depth = 46. - lift * 0.85;
                let dx = f.x - 150. - 70. * (t * 0.35).sin();
                let dy = (f.y - depth) * 2.6;
                let d = (dx * dx + dy * dy).sqrt() + 0.01;
                let pull = (5. + 26. * self.level - d) * 6.;
                let spin = 50. + 230. * self.level;
                ax += (dx * pull - dy * spin) / d;
                ay += (dy * pull + dx * spin) / (d * 2.6) + (depth - mean) * 7.;
            } else {
                let wave = 0.55 + 0.45 * (f.x * 0.035 - t * 2.2 + f.phase * 0.3).sin();
                ax += (t * 0.7 + f.y * 0.05).sin() * speed * 0.8;
                ay += (47. - lift * wave - f.y) * 15.;
            }
            if morph > 0. {
                // Blend the voice-driven steering into the finish. Retain
                // the same neighbours, velocities and tail positions.
                let (center, squash, radius, stiffness, spin) = match self.look {
                    Look::Baitball => (35., 2.6, 7., 6., 150. + 110. * rate),
                    Look::Fish => (37., 3., 40., 3., 70. + 50. * rate),
                    _ => (35., 2., 6. + 16. * f.phase / TAU, 7., 120. + 100. * rate),
                };
                let dx = f.x - 150.;
                let dy = (f.y - center) * squash;
                let d = (dx * dx + dy * dy).sqrt() + 0.01;
                let pull = (radius - d) * stiffness;
                ax += morph * (flock_x + (dx * pull - dy * spin) / d - ax);
                ay += morph * (flock_y + (dy * pull + dx * spin) / (d * squash) - ay);
            }
            f.vx = (f.vx + ax * dt) * damping.0;
            f.vy = (f.vy + ay * dt) * damping.1;
            let velocity = (f.vx * f.vx + f.vy * f.vy).sqrt();
            let cap = if morph > 0. {
                140. * rate
            } else {
                speed * 1.6 + 50.
            };
            if velocity > cap {
                f.vx *= cap / velocity;
                f.vy *= cap / velocity;
            }
            if self.look == Look::Glow {
                f.trail.rotate_left(1);
                f.trail[6] = (f.x, f.y);
            }
            f.x += dt * f.vx;
            f.y = (f.y + dt * f.vy).clamp(6., 50. - f.r);
            if !(14.0..=286.0).contains(&f.x) {
                f.x = f.x.clamp(14., 286.);
                f.vx = -f.vx;
            }
        }
    }

    // Advance twice per frame for stable springs. Each fish displaces its
    // nearest column and both neighbors. Water layers cannot cross.
    fn waves(&mut self, dt: f64) -> Heights {
        let mut tops = [50.0_f64; POINTS];
        for f in &self.fish {
            let p = ((f.x - 14.) / STEP).round() as usize;
            for y in &mut tops[p.saturating_sub(1)..=(p + 1).min(POINTS - 1)] {
                *y = y.min(f.y - f.r - 1.);
            }
        }
        let t = self.time;
        let mut surface = [[0.; POINTS]; LAYERS];
        for (layer, row) in surface.iter_mut().enumerate() {
            let k = layer as f64;
            for (i, y) in row.iter_mut().enumerate() {
                let x = 14. + i as f64 * STEP;
                let swell = (x * 0.045 - t * 1.9 + k * 0.7).sin() * 0.7
                    + (x * 0.11 + t * 1.3 + k * 1.9).sin() * 0.3;
                *y = 40. - k * 5.5 - 1.8 * (1. + 1.2 * self.level) * swell;
            }
        }
        for _ in 0..2 {
            for (row, v) in self.lift.iter_mut().zip(&mut self.speed) {
                let prev = *row;
                for (i, a) in row.iter_mut().enumerate() {
                    let curve = prev[i.saturating_sub(1)] + prev[(i + 1).min(POINTS - 1)] - 2. * *a;
                    v[i] += (-26. * *a + 700. / 9. * curve - 3.2 * v[i]) * dt / 2.;
                    *a += v[i] * dt / 2.;
                }
            }
            for (i, &top) in tops.iter().enumerate() {
                let mut limit = top;
                let mut prior = 0.;
                for (k, row) in surface.iter().enumerate() {
                    let h = &mut self.lift[k][i];
                    let v = &mut self.speed[k][i];
                    let push = row[i] - *h - limit;
                    if push > 0. {
                        *h += push * if k == 0 { 0.4 } else { 1. };
                        *v = v.max(if k == 0 { push * 5. } else { prior * 0.85 });
                    }
                    let ceiling = 6. + (LAYERS - 1 - k) as f64 * 2.6;
                    if *h > row[i] - ceiling {
                        *h = row[i] - ceiling;
                        *v = v.min(0.);
                    }
                    *h = h.max(-4.);
                    prior = *v;
                    limit = row[i] - *h - 2.6;
                }
            }
        }
        for (row, lift) in surface.iter_mut().zip(&self.lift) {
            for (y, h) in row.iter_mut().zip(lift) {
                *y -= h;
            }
        }
        surface
    }

    pub(super) fn draw(&mut self, c: &mut Surface, dt: f64, level: f64, shift: f64) {
        self.time += dt;
        let target = (level - 0.15).max(0.) / 0.85;
        let tau = if target > self.level { 0.04 } else { 0.35 };
        self.level += (target - self.level) * (1. - (-dt / tau).exp());
        self.swim(dt, 0., 1.);
        self.render(c, dt, shift, 0., 0.);
    }

    pub(super) fn work(
        &mut self,
        c: &mut Surface,
        dt: f64,
        shift: f64,
        morph: f64,
        clock: f64,
        rate: f64,
    ) {
        self.time += dt;
        self.swim(dt, morph, rate);
        self.render(c, dt, shift, morph, clock);
    }

    fn render(&mut self, c: &mut Surface, dt: f64, shift: f64, morph: f64, clock: f64) {
        let mut heights = self.waves(dt);
        if morph > 0. && self.look == Look::Baitball {
            for row in &mut heights {
                for (i, y) in row.iter_mut().enumerate() {
                    let x = 14. + i as f64 * STEP;
                    let dome = (-((x - 150.) / 46.).powi(2)).exp();
                    *y -= dome * (5. + 1.5 * (clock * 5.).sin()) * morph;
                }
            }
        }
        if morph > 0. && self.look == Look::Glow {
            for k in 0..3 {
                let age = (clock / 0.9 + f64::from(k) / 3.).fract();
                let (w, h) = (8. + 120. * age, 4. + 28. * age);
                let ink = c.color(170., 0.67 * (1. - age).powi(2) * morph);
                let mut prev = (150. + w, 35.);
                for i in 1..=60 {
                    let (s, cos) = (TAU * f64::from(i) / 60.).sin_cos();
                    let next = (150. + w * cos, 35. + h * s);
                    c.line(prev, next, 1.2, ink);
                    prev = next;
                }
            }
        }
        if self.look != Look::Fish {
            self.draw_school(c, shift);
        }
        for (k, row) in heights.iter().enumerate().rev() {
            let layer = k as f64;
            let hue = 205. + shift * 0.08 - layer * 9. + 10. * (self.time * 0.4).sin();
            let ink = if c.light {
                Ink::hsv(hue, 235. - layer * 12., 170. + layer * 8., 1.)
            } else {
                Ink::hsv(hue, 200. - layer * 18., 200. + layer * 11., 1.)
            };
            let bands = self.look == Look::Fish;
            if bands {
                c.fill(14., 286., |x| {
                    let f = (x - 14.) / 272.;
                    (
                        super::height(row, f),
                        50.,
                        ink.opacity(
                            (34. + 6. * layer + 12. * self.level) / 255.
                                * (f.min(1. - f) * 8.).min(1.),
                        ),
                    )
                });
            }
            for (i, pair) in row.windows(2).enumerate() {
                let x = 14. + i as f64 * STEP;
                let a = (x, pair[0]);
                let b = (x + STEP, pair[1]);
                let fade = ((x - 11.).min(289. - x) / 32.).min(1.);
                let color = ink.opacity(
                    fade * if self.look == Look::Glow {
                        0.6 - 0.35 * morph
                    } else {
                        1.
                    },
                );
                if !bands {
                    c.line(a, b, 4.5, color.opacity(0.23));
                }
                let alpha = if bands {
                    0.74 + 0.25 * self.level
                } else {
                    0.59 + 0.078 * layer
                };
                c.line(a, b, 1.6, color.opacity(alpha));
                if bands && morph > 0. {
                    let shimmer = 14. + 272. * (clock * 0.8).fract();
                    let light = (1. - (shimmer - x).abs() / 50.).max(0.);
                    if light > 0. {
                        c.line(a, b, 2., Ink::hsv(hue, 35., 255., 0.75 * light * morph));
                    }
                }
            }
        }
        if self.look == Look::Fish {
            self.draw_school(c, shift);
        }
    }

    fn draw_school(&self, c: &mut Surface, shift: f64) {
        for f in &self.fish {
            let center = (f.x, f.y);
            let hue = (shift + 50. * self.time + f.hue).rem_euclid(360.);
            let near = (1. - (hue - 190.).abs() / 90.).max(0.);
            let color = if c.light {
                Ink::hsv(hue, 235., 205. - 85. * near, 1.)
            } else {
                Ink::hsv(hue, 200. - 170. * near, 240. + 15. * near, 1.)
            };
            match self.look {
                Look::Fish => {
                    let angle = f.vy.atan2(f.vx);
                    let (s, cos) = angle.sin_cos();
                    let local = |x: f64, y: f64| {
                        let (dx, dy) = (x - f.x, y - f.y);
                        (cos * dx + s * dy, -s * dx + cos * dy)
                    };
                    let r = f.r * (1. + 0.3 * self.level);
                    let len = 2.4 + 1.6 * r;
                    let wag = (self.time * (10. + 14. * self.level) + f.phase * 5.).sin()
                        * r
                        * (0.45 + 0.3 * self.level);
                    let bound = len * 1.3;
                    let a = (f.x - bound, f.y - bound);
                    let b = (f.x + bound, f.y + bound);
                    // Invert the quadratic body outline used by the canvas so each
                    // pixel can be tested in the fish's own coordinate system.
                    c.plot(a, b, color.opacity(240. / 255.), |x, y| {
                        let (u, v) = local(x, y);
                        if u < -0.6 * len || u > len {
                            return -1.;
                        }
                        let t = ((2.4 + 1.6 * u / len).sqrt() - 1.2) / 0.8;
                        1.8 * r * t * (1. - t) - v.abs()
                    });
                    c.plot(a, b, color.opacity(170. / 255.), |x, y| {
                        let (u, v) = local(x, y);
                        let t = (-u / len - 0.5) / 0.55;
                        (0.8 * r * t - (v - wag * t).abs())
                            .min(u + 1.05 * len)
                            .min(-u - 0.5 * len)
                    });
                }
                Look::Glow => {
                    let glow = c.color(160. + 0.6 * f.hue + 15. * (self.time + f.phase).sin(), 1.);
                    for (j, pair) in f.trail.windows(2).enumerate() {
                        let share = (j + 1) as f64 / 7.;
                        c.line(
                            pair[0],
                            pair[1],
                            (share * f.r).max(0.5),
                            glow.opacity(0.43 * share),
                        );
                    }
                    let light = glow.opacity(0.65 + 0.35 * (self.time * 6. + 3. * f.phase).sin());
                    c.dot(center, f.r + 2.5, light.opacity(0.275));
                    c.dot(center, 0.8 * f.r, light);
                }
                _ => {
                    c.dot(
                        center,
                        f.r + 2.5 * self.level,
                        color.opacity(0.27 * self.level),
                    );
                    c.dot(center, f.r, color);
                    c.ring(
                        center,
                        f.r + 1.,
                        1.,
                        color.opacity(0.39 + 0.47 * self.level),
                    );
                }
            }
        }
    }
}
