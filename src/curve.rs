use std::collections::VecDeque;

use crate::settings::*;

/// The table of §9.1, as written there.
pub const APPLE_ROWS: [[i32; 7]; 10] = [
    [0, 65536, 0, 0, 0, 524288, 0],
    [8192, 60293, 26214, 5243, 0, 537395, 1245184],
    [32768, 60948, 36045, 6554, 0, 543949, 1179648],
    [45056, 61604, 46531, 7864, 0, 550502, 1114112],
    [57344, 62259, 57672, 9830, 0, 557056, 1048576],
    [65536, 62915, 69468, 11796, 0, 563610, 983040],
    [98304, 63570, 81920, 14418, 0, 570163, 917504],
    [131072, 64225, 95027, 17695, 0, 576717, 851968],
    [163840, 64881, 108790, 21627, 0, 583270, 786432],
    [196608, 65536, 123208, 26214, 0, 589824, 786432],
];

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Curve {
    pub gl: f64,
    pub gp: f64,
    pub gc: f64,
    pub gq: f64,
    pub t0: f64,
    pub t1: f64,
    pub m0: f64,
    pub b0: f64,
    pub m1: f64,
    pub b1: f64,
}

impl Curve {
    /// Index clamped to 0.125..=3.0.
    pub fn for_index(index: f64) -> Curve {
        let fixed = |value: i32| f64::from(value) / 65536.0;
        let a = index.clamp(0.125, 3.0);
        let lo = APPLE_ROWS.iter().rposition(|row| fixed(row[0]) <= a).unwrap_or(0);
        let mut p = APPLE_ROWS[lo].map(fixed);
        if let Some(hi) = APPLE_ROWS.get(lo + 1).filter(|_| p[0] < a) {
            let hi = hi.map(fixed);
            let share = (a - p[0]) / (hi[0] - p[0]);
            for (value, high) in p.iter_mut().zip(hi).skip(1) {
                *value += share * (high - *value);
            }
        }
        let [_, gl, gp, gc, gq, t0, t1] = p;
        let mut curve = Curve { gl, gp, gc, gq, t0, t1, m0: 0.0, b0: 0.0, m1: 0.0, b1: 0.0 };
        curve.m0 = gl + 2.0 * t0 * gp.powi(2) + 3.0 * t0.powi(2) * gc.powi(3) + 4.0 * t0.powi(3) * gq.powi(4);
        curve.b0 = curve.f1(t0) - curve.m0 * t0;
        let y1 = curve.m0 * t1 + curve.b0;
        curve.m1 = 2.0 * y1 * curve.m0;
        curve.b1 = y1 * y1 - curve.m1 * t1;
        curve
    }

    fn f1(&self, x: f64) -> f64 {
        self.gl * x + (self.gp * x).powi(2) + (self.gc * x).powi(3) + (self.gq * x).powi(4)
    }

    pub fn f(&self, x: f64) -> f64 {
        if x <= self.t0 {
            self.f1(x)
        } else if x <= self.t1 {
            self.m0 * x + self.b0
        } else {
            (self.m1 * x + self.b1).sqrt()
        }
    }

    /// f(x)/x; GL below 1e-9 (§9.2).
    pub fn factor(&self, x: f64) -> f64 {
        if x < 1e-9 { self.gl } else { self.f(x) / x }
    }
}

/// §9.2; `curve` is the curve of `s`'s pointer.tracking.
pub fn ppm(s: &Settings, curve: &Curve, speed_mm_s: f64) -> f64 {
    s.0[POINTER_DPI] / 25.4 * curve.factor(s.0[POINTER_RATE_RATIO] * speed_mm_s / 25.4) * s.0[POINTER_SCALE]
}

/// §8.4
pub fn k(s: &Settings) -> f64 {
    0.2968 * (1000.0 / 25.4) * s.0[POINTER_FLAT_FACTOR]
}

/// ppm / k: surface mm per finger mm.
pub fn stretch(s: &Settings, curve: &Curve, speed_mm_s: f64) -> f64 {
    ppm(s, curve, speed_mm_s) / k(s)
}

/// §9.3 for `N` cumulative path lengths measured at the same times; the window `span` is given to `push`.
#[derive(Default)]
pub struct Meter<const N: usize> {
    /// (time, cumulative path lengths), oldest first.
    samples: VecDeque<(f64, [f64; N])>,
}

impl<const N: usize> Meter<N> {
    pub fn restart(&mut self, t: f64) {
        self.samples.clear();
        self.samples.push_back((t, [0.0; N]));
    }

    pub fn push(&mut self, span: f64, t: f64, distance: [f64; N]) -> [f64; N] {
        // Time that does not advance would never age out of the window: start anew instead.
        if self.samples.back().is_some_and(|&(last, _)| t <= last) {
            self.restart(t);
            return [0.0; N];
        }
        let mut length = self.samples.back().map_or([0.0; N], |&(_, length)| length);
        for (length, distance) in length.iter_mut().zip(distance) {
            *length += distance;
        }
        self.samples.push_back((t, length));
        while self.samples.front().is_some_and(|&(time, _)| time < t - span) {
            self.samples.pop_front();
        }
        let (t_old, length_old) = self.samples[0];
        let dt = t - t_old;
        if self.samples.len() == 1 || dt < 1e-6 {
            [0.0; N]
        } else {
            std::array::from_fn(|i| (length[i] - length_old[i]) / dt)
        }
    }
}
