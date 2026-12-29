//! Finish the selected recording look while the webview is loading.
//! Use the frozen level history, clock and the existing animation buffer.
use super::{Look, PI, Rng, Surface, TAU, Visual, height, surface::Ink};
use ow_core::overlay::{Feedback, FeedbackKind as Kind};

fn lerp(a: f64, b: f64, t: f64) -> f64 {
    a + (b - a) * t
}

pub(crate) fn smooth(t: f64) -> f64 {
    let t = t.clamp(0., 1.);
    t * t * (3. - 2. * t)
}

impl Visual {
    pub(crate) fn feedback(&mut self, time: f64, history: &[f64], f: &Feedback) {
        let dt = (time - self.last).clamp(0., 0.1);
        self.last = time;
        self.buffer.clear();
        if f.kind.working() {
            self.finish_look(history, f, dt, time);
        } else if f.kind.cleaning() {
            if !f.from_label.is_empty() && f.elapsed < 0.45 {
                self.finish_look(history, f, dt, time);
                self.buffer.fade(smooth(f.elapsed / 0.45));
            }
            tidy(&mut self.buffer, f.elapsed);
        } else {
            self.moment(f);
        }
    }

    fn finish_look(&mut self, history: &[f64], f: &Feedback, dt: f64, time: f64) {
        let c = &mut self.buffer;
        let (m, clock) = if f.kind.cleaning() {
            (1., f.work_clock + f.elapsed * f.work_rate)
        } else {
            (smooth(f.work_elapsed / 0.5), f.work_clock)
        };
        let hue = self.hue_shift + time * 50.;
        match self.look {
            Look::Bars => {
                for k in 0..28 {
                    let u = f64::from(k) / 28.;
                    let h = height(history, u);
                    let x = 14. + 272. * u;
                    let (sin, cos) = (TAU * u - PI / 2.).sin_cos();
                    let glow = (1. - (u - clock).rem_euclid(1.) * 3.2).max(0.);
                    let end = |y, r: f64| (lerp(x, 150. + r * cos, m), lerp(y, 28. + r * sin, m));
                    let radius = 13. + 9. * (0.35 * h + 0.65 * glow);
                    let alpha = 0.31 + 0.69 * (glow * m).max((1. - m) * (0.4 + h));
                    c.line(
                        end(27.5 - 18. * h, 9.),
                        end(30.5 + 18. * h, radius),
                        3.,
                        c.color(hue + u * 60., alpha),
                    );
                }
            }
            Look::Ribbon => {
                let point = |u: f64| {
                    let h = height(history, u);
                    let (sin, cos) = (u * TAU + clock * 1.6 * PI).sin_cos();
                    let r = 13. + 6. * h * (1. - 0.5 * m);
                    (
                        lerp(14. + 272. * u, 150. + 1.25 * r * cos, m),
                        lerp(50. - 22. * h, 27. + r * sin, m),
                    )
                };
                let mut prev = point(0.);
                for i in 1..=80 {
                    let u = f64::from(i) / 80.;
                    let next = point(u);
                    c.line(
                        prev,
                        next,
                        1.4 + 1.6 * u,
                        c.color(hue + 90. * u, 0.16 + 0.84 * u),
                    );
                    prev = next;
                }
                c.dot(prev, 2.6 * m + 0.5, c.color(hue + 90., 1.));
            }
            Look::Wave => {
                let pulse = 0.5 + 0.5 * (4. * clock).sin();
                let w = lerp(136., 26. + 8. * pulse, m);
                c.line(
                    (158. - w, 29.),
                    (142. + w, 29.),
                    28.,
                    c.color(hue + 50., 0.2 * m * pulse),
                );
                let light = c.light;
                let ink = |u: f64| {
                    if light {
                        Ink::hsv(hue + 100. * u, 235., 205., 0.9 - 0.86 * (u - 0.5).abs())
                    } else {
                        Ink::hsv(hue + 100. * u, 190., 245., 0.9 - 0.86 * (u - 0.5).abs())
                    }
                };
                c.fill(150. - w, 150. + w, |x| {
                    let u = ((x - 150.) / w + 1.) * 0.5;
                    let amp = lerp(
                        1. + 18. * height(history, u),
                        (6. + 2. * pulse) * (PI * u).sin().max(0.).powf(0.35),
                        m,
                    );
                    (29. - amp, 29. + amp, ink(u))
                });
            }
            Look::Aurora => {
                self.phase += dt * 6. * f.work_rate;
                super::aurora(c, self.amplitude, self.phase, hue + clock * 35., m);
            }
            Look::Pulse => {
                let level = height(history, 1.);
                let radius = lerp(11. + 8. * level, 14., m);
                let lit = 1. - 0.72 * m;
                let point = |u: f64| {
                    let (s, cos) = (clock * 430_f64.to_radians() - u * TAU).sin_cos();
                    (150. + radius * cos, 28. + radius * s)
                };
                c.ring((150., 28.), radius, 2.2, c.color(hue, 0.2 * m));
                for i in (0..72).rev() {
                    let u = f64::from(i) / 72.;
                    let head = (1. - u / lit).max(0.);
                    c.line(
                        point(u),
                        point(u + 1. / 72.),
                        2. + 0.6 * m,
                        c.color(hue + 60. * head, lerp(0.9, head, m)),
                    );
                }
                c.dot(
                    (150., 28.),
                    lerp(6. + 3. * level, 4.5 + 0.8 * (clock * 5.).sin(), m),
                    c.color(hue + 60., 1.),
                );
            }
            Look::Dots => {
                for i in 0..5 {
                    let h = history[history.len().saturating_sub(21 - 5 * i)];
                    let bounce = (clock * 6. - i as f64 * 0.7).sin().max(0.);
                    let p = (
                        110. + 20. * i as f64,
                        lerp(29. - 9. * h, 31. - 9. * bounce, m),
                    );
                    let r = 3.5 + 1.8 * bounce * m + 3.5 * h * (1. - m);
                    let ink = c.color(hue + 18. * i as f64, 1.);
                    c.dot(p, r + 3., ink.opacity(0.275 * bounce * m));
                    c.dot(p, r, ink);
                }
            }
            Look::Baitball | Look::Fish | Look::Glow => {
                if let Some(school) = &mut self.ocean {
                    school.work(c, dt, self.hue_shift, m, clock, f.work_rate);
                }
            }
            Look::Fizz => {
                if let Some(g) = &mut self.glasses {
                    let levels = g.levels;
                    for (i, h) in g.levels.iter_mut().enumerate() {
                        let wave = 20. + 10. * (TAU * (i as f64 / 9. - clock * 0.7)).sin();
                        *h = lerp(*h, wave, m);
                    }
                    g.draw(c, &mut self.rng, dt, 0., hue, time);
                    g.levels = levels;
                }
            }
            Look::Legacy => {
                // Classic spirals inward during transcription.
                let shrink = if f.kind == Kind::Transcribing {
                    smooth(f.elapsed / 0.7)
                } else {
                    0.
                };
                for i in 0..self.particles.len().max(48) {
                    let n = i as f64;
                    let r = 4. + (n * 13.2).rem_euclid(37.) * (1. - 0.76 * shrink);
                    let (s, cos) = (n * 2.4 + clock * (3. + n % 3.)).sin_cos();
                    let p = (150. + cos * r * 1.4, 29. + s * r * 0.5);
                    let at = self
                        .particles
                        .get(i)
                        .map_or(p, |v| (lerp(v.x, p.0, m), lerp(v.y, p.1, m)));
                    c.dot(at, 1.3 + n % 2., c.color(hue + n * 5., 0.77));
                }
            }
        }
    }
}

fn tidy(c: &mut Surface, now: f64) {
    let appear = smooth((now - 0.1) / 0.35);
    if appear <= 0. {
        return;
    }
    let cycle = now % 2.1;
    let caret = 74. + 152. * smooth(cycle / 1.35);
    let loosen = smooth((cycle - 1.75) / 0.35);
    let mut rng = Rng(7);
    let purple = Ink::hsv(276., 160., if c.light { 205. } else { 255. }, appear);
    for y in [20., 29., 38.] {
        let mut x = 84.;
        loop {
            let len = rng.range(8., 24.);
            if x + len > 216. {
                break;
            }
            let combed = smooth((caret - x - len) / 14.) * (1. - loosen);
            let loose = 1. - combed;
            let lit = (1. - (caret - x - len / 2.).abs() / 18.).max(0.) * (1. - loosen);
            let dy = rng.range(-3.5, 3.5);
            let dx = rng.range(-4., 4.);
            let phase = rng.range(0., TAU);
            let start = x + loose * dx;
            let baseline = y + loose * (dy + 1.2 * (now * 5. + phase).sin());
            let end = start + len * (0.85 + 0.15 * combed);
            let a = (start + 1.5, baseline);
            let b = (end - 1.5, baseline);
            let ink = Ink::hsv(
                0.,
                0.,
                if c.light { 30. } else { 245. },
                (0.275 + 0.47 * combed) * appear,
            );
            c.line(a, b, 3. + 0.8 * loose, ink);
            if lit > 0. {
                c.line(a, b, 3., purple.opacity(lit));
            }
            x += len + 5.;
        }
    }
    if cycle < 1.45 {
        c.line(
            (caret, 14.),
            (caret, 44.),
            1.8,
            purple.opacity(0.9 * (1. - smooth((cycle - 1.3) / 0.15))),
        );
    }
}

impl Visual {
    fn moment(&mut self, f: &Feedback) {
        use Kind::*;
        let c = &mut self.buffer;
        let (hue, delay) = match f.kind {
            Canceled => (4., 0.16),
            Disabled => (4., 0.),
            Enabled => (140., 0.3),
            Done => (140., 0.22),
            Copied => (195., 0.3),
            Notice => (38., 0.),
            Language => (210. + self.hue_shift, 0.),
            _ => return,
        };
        let t = f.elapsed - delay;
        let tone = Ink::hsv(hue, 210., if c.light { 195. } else { 243. }, 1.);
        let white = Ink::hsv(0., 0., 255., 1.);
        if t < 0. {
            let u = smooth(f.elapsed / delay);
            if f.kind == Canceled {
                for p in &self.particles {
                    c.dot(
                        (lerp(p.x, 150., u), lerp(p.y, 29., u)),
                        p.r,
                        c.color(p.hue, 1. - u),
                    );
                }
            }
            for i in 0..20 {
                let (s, cos) = (f64::from(i) * 2.4 + u * PI).sin_cos();
                let at = (150. + cos * 102. * (1. - u), 29. + s * 21. * (1. - u));
                c.dot(at, 1. + u, tone.opacity(0.6 + 0.4 * u));
            }
            c.dot((150., 29.), 7. * u, white);
            return;
        }
        let warning = f.kind == Notice;
        let shake = if warning || f.kind == Canceled {
            5. * (t * 51.).sin() * (1. - smooth(t / 0.35))
        } else {
            0.
        };
        let (x, y, radius) = if warning {
            (27. + shake * 0.52, 29., 11.)
        } else {
            (150. + shake, 29., 14.)
        };
        let pop = (t / 0.24).min(1.) - 1.;
        let scale = if f.kind == Canceled {
            1. + 0.65 * (1. - smooth(t / 0.16))
        } else {
            1. + 2.70158 * pop.powi(3) + 1.70158 * pop.powi(2)
        };
        let r = radius * scale * (1. + 0.03 * (t * 6.).sin());
        if f.kind == Language {
            c.line((x - 18., 29.), (x + 18., 29.), 2. * r, tone);
            return;
        }
        let count = if f.kind == Canceled { 72 } else { 26 };
        let mut rng = Rng(19);
        if !warning && t < 0.95 {
            for _ in 0..count {
                let (s, cos) = rng.range(0., TAU).sin_cos();
                let u = 1. - (1. - t).powi(3);
                let fall = if f.kind == Disabled { 130. * t * t } else { 0. };
                let at = (
                    150. + cos * rng.range(18., 146.) * u,
                    29. + s * rng.range(12., 45.) * u + fall,
                );
                let ink = c.color(hue + rng.range(0., 42.), 1. - smooth(t / 0.95));
                let size = rng.range(1., 2.8);
                c.dot(at, size + 2., ink.opacity(0.24));
                c.dot(at, size, ink);
            }
        }
        for start in [0., 0.14] {
            let age = (t - start) / 0.6;
            if (0.0..1.).contains(&age) {
                c.ring(
                    (x, y),
                    radius - 2. + (if warning { 12. } else { 22. }) * age,
                    1.7,
                    tone.opacity(0.7 * (1. - age)),
                );
            }
        }
        c.dot((x, y), r + 4., tone.opacity(0.16));
        c.dot((x, y), r, tone);
        let show = smooth((t - 0.05) / 0.15);
        let mut line = |a: (f64, f64), b: (f64, f64)| {
            c.line(
                (x + a.0, y + a.1),
                (x + lerp(a.0, b.0, show), y + lerp(a.1, b.1, show)),
                2.4,
                white.opacity(show),
            );
        };
        match f.kind {
            Notice => {
                line((0., -7.), (0., 1.));
                line((0., 5.), (0., 5.5));
            }
            Disabled | Canceled => {
                line((-5., -5.), (5., 5.));
                line((-5., 5.), (5., -5.));
            }
            Copied => {
                line((-5., -5.), (-5., 7.));
                line((-5., 7.), (5., 7.));
                line((5., 7.), (5., -5.));
                line((-5., -5.), (5., -5.));
                line((-2., -7.), (2., -7.));
            }
            _ => {
                line((-6., 0.), (-1., 5.));
                line((-1., 5.), (7., -5.));
            }
        }
    }
}
