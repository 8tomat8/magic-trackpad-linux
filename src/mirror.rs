use crate::curve::{self, Curve, Meter};
use crate::pad::{MAX_SLOTS, Slot};
use crate::settings::*;
use crate::sys::AxisRange;

/// x, y in mm.
pub type Point = [f64; 2];

pub fn add(a: Point, b: Point) -> Point {
    [a[0] + b[0], a[1] + b[1]]
}

pub fn sub(a: Point, b: Point) -> Point {
    [a[0] - b[0], a[1] - b[1]]
}

pub fn len(a: Point) -> f64 {
    a[0].hypot(a[1])
}

/// life: §7.3; at: on the surface.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SurfaceTouch {
    pub slot: u8,
    pub life: u32,
    pub at: Point,
}

impl SurfaceTouch {
    /// Slot and life: the same touch in another frame.
    pub fn key(&self) -> (u8, u32) {
        (self.slot, self.life)
    }
}

/// Touches in ascending slot.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SurfaceFrame {
    pub time: f64,
    pub button: bool,
    pub touches: Vec<SurfaceTouch>,
}

pub const SURFACE_MM: f64 = 2000.0;

/// §9.3 window.
const METER_SPAN_S: f64 = 0.030;
/// §8.3: reference frame interval, longest step, largest rise per frame.
const LIMIT_FRAME_S: f64 = 0.012;
const LIMIT_MAX_MM: f64 = 18.0;
const LIMIT_RISE_MM: f64 = 6.0;

/// One slot's contact (§7.3) and its place on the surface (§8.1).
#[derive(Clone, Copy, Debug, Default)]
struct Record {
    /// Tracking id of the contact; None for no contact.
    id: Option<i32>,
    touching: bool,
    palm: bool,
    shown: bool,
    /// Shown in the frame in which the button went down (§7.4).
    pressed_with: bool,
    held: bool,
    fresh: bool,
    life: u32,
    pressure: i32,
    major: i32,
    t0: f64,
    u0: Point,
    u_prev: Point,
    u: Point,
    o: Point,
    p: Point,
}

pub struct Mirror {
    settings: Settings,
    curve: Curve,
    meter: Meter<1>,
    records: [Record; MAX_SLOTS],
    next_life: u32,
    shared: Point,
    clicked: bool,
    button: bool,
    /// Slot and life of the previous frame's lone finger.
    lone: Option<(usize, u32)>,
    m_prev: f64,
    t_prev: f64,
}

impl Mirror {
    pub fn new(settings: &Settings) -> Mirror {
        Mirror {
            settings: *settings,
            curve: Curve::for_index(settings.0[POINTER_TRACKING]),
            meter: Meter::default(),
            records: [Record::default(); MAX_SLOTS],
            next_life: 1,
            shared: [0.0; 2],
            clicked: false,
            button: false,
            lone: None,
            m_prev: 0.0,
            t_prev: 0.0,
        }
    }

    pub fn retune(&mut self, settings: &Settings) {
        self.settings = *settings;
        self.curve = Curve::for_index(settings.0[POINTER_TRACKING]);
    }

    /// §7.3–§8.3, §8.7 for the slots of a pad with the x and y `axes`. Fills `out` (its vector is reused, not
    /// reallocated).
    pub fn on_frame(&mut self, t: f64, axes: &[AxisRange; 2], slots: &[Slot], button: bool, out: &mut SurfaceFrame) {
        let s = &self.settings.0;
        let (down, up, palm_size) = (s[CONTACT_DOWN_SIZE], s[CONTACT_UP_SIZE], s[REJECT_PALM_SIZE]);
        let (hold_size, hold_pressure) = (s[LIFT_HOLD_SIZE], s[LIFT_HOLD_PRESSURE]);
        let freeze = s[BUTTON_FREEZE_FINGERS] != 0.0;
        let (guard_s, guard_mm, flip) = (s[FRESH_GUARD_MS] / 1000.0, s[FRESH_GUARD_MM], s[PAD_FLIP] != 0.0);
        // mm from the axis minimum.
        let mm = |raw: i32, r: &AxisRange| (f64::from(raw) - f64::from(r.minimum)) / f64::from(r.resolution);
        let (w_pad, h_pad) = (mm(axes[0].maximum, &axes[0]), mm(axes[1].maximum, &axes[1]));

        // §7.1, §7.3: records, touching, palm, shown, lives; a slot without a contact clears its record.
        for (i, r) in self.records.iter_mut().enumerate() {
            let Some(&[id, x, y, pressure, major, minor]) = slots.get(i).filter(|slot| slot[0] >= 0) else {
                *r = Record::default();
                continue;
            };
            if r.id != Some(id) {
                *r = Record { id: Some(id), ..Record::default() };
            }
            (r.pressure, r.major) = (pressure, major);
            let (x, y) = (mm(x, &axes[0]), mm(y, &axes[1]));
            let (major, minor) = (f64::from(major), f64::from(minor));
            if palm_size > 0.0 && (major > palm_size || minor > palm_size) {
                r.palm = true;
            }
            if r.touching {
                if major < up || minor < up {
                    r.touching = false;
                }
            } else if down <= 0.0 || (major > down && minor > up) || (major > up && minor > down) {
                r.touching = true;
            }
            let (x, y) = if flip { (w_pad - x, h_pad - y) } else { (x, y) };
            let u = [1000.0 + x - w_pad / 2.0, 1000.0 + y - h_pad / 2.0];
            r.u_prev = r.u;
            r.u = u;
            let shown = r.touching && !r.palm;
            if shown && !r.shown {
                r.life = self.next_life;
                self.next_life = self.next_life.wrapping_add(1);
                r.t0 = t;
                r.u0 = u;
                r.u_prev = u;
                r.fresh = true;
                r.o = self.shared;
                r.p = add(u, r.o);
            }
            r.shown = shown;
        }

        // §8.7 clicked, §7.4 the contacts shown at the press.
        let any_shown = self.records.iter().any(|r| r.shown);
        if button && !self.button {
            self.clicked |= any_shown;
            for r in &mut self.records {
                r.pressed_with = r.shown;
            }
        } else if !button {
            for r in &mut self.records {
                r.pressed_with = false;
            }
        }
        if !any_shown {
            self.clicked = false;
        }
        self.button = button;

        // §8.7 freshness by time and click; §7.4 holding.
        let mut lone = None;
        let mut free = 0;
        for (i, r) in self.records.iter_mut().enumerate().filter(|(_, r)| r.shown) {
            if r.fresh && (self.clicked || t - r.t0 > guard_s) {
                r.fresh = false;
            }
            r.held = (hold_size > 0.0 && f64::from(r.major) < hold_size)
                || (hold_pressure > 0.0 && f64::from(r.pressure) < hold_pressure)
                || (freeze && button && r.pressed_with);
            if !r.held {
                free += 1;
                lone = Some(i);
            }
        }
        if free != 1 {
            lone = None;
        }

        // §8.2 steps 1 and 3.
        for (i, r) in self.records.iter_mut().enumerate().filter(|(_, r)| r.shown) {
            if r.held {
                r.o = sub(r.p, r.u);
            } else if lone != Some(i) {
                r.p = add(r.u, r.o);
            }
        }

        // §8.2 step 2, §8.3 limiter.
        self.lone = lone.map(|i| {
            let r = &mut self.records[i];
            let me = (i, r.life);
            if self.lone == Some(me) {
                let d = sub(r.u, r.u_prev);
                let len = len(d);
                let [speed] = self.meter.push(METER_SPAN_S, t, [len]);
                let dt = t - self.t_prev;
                let n = LIMIT_FRAME_S / dt;
                let step = if dt <= 0.0 {
                    self.m_prev = 0.0;
                    [0.0; 2]
                } else if r.fresh {
                    self.m_prev = len * n;
                    d
                } else {
                    let w = curve::stretch(&self.settings, &self.curve, speed);
                    let m = w * len * n;
                    let allowed = LIMIT_MAX_MM.min(self.m_prev + LIMIT_RISE_MM);
                    let scale = if m > allowed { w * allowed / m } else { w };
                    self.m_prev = m.min(allowed);
                    [scale * d[0], scale * d[1]]
                };
                r.p = add(r.p, step);
            } else {
                // d is zero in the first frame of a new lone finger.
                self.meter.restart(t);
                self.m_prev = 0.0;
            }
            r.o = sub(r.p, r.u);
            me
        });

        // §8.2 steps 4–6 and the surface frame.
        out.time = t;
        out.button = button;
        out.touches.clear();
        let mut shared = None;
        for (i, r) in self.records.iter_mut().enumerate().filter(|(_, r)| r.shown) {
            r.p = r.p.map(|v| v.clamp(0.0, SURFACE_MM));
            r.o = sub(r.p, r.u);
            if !r.held && shared.is_none() {
                shared = Some(r.o);
            }
            if r.fresh && len(sub(r.u, r.u0)) > guard_mm {
                r.fresh = false;
            }
            out.touches.push(SurfaceTouch { slot: i as u8, life: r.life, at: r.p });
        }
        if let Some(o) = shared {
            self.shared = o;
        } else if !any_shown {
            self.shared = [0.0; 2];
        }
        self.t_prev = t;
    }

    /// §8.6: forgets records and offset; the life counter goes on.
    pub fn clear(&mut self) {
        self.records = [Record::default(); MAX_SLOTS];
        self.shared = [0.0; 2];
        self.clicked = false;
        self.button = false;
        self.lone = None;
        self.m_prev = 0.0;
    }
}
