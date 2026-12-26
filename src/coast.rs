use std::io::{self, Write};
use std::mem;

use crate::curve::Meter;
use crate::mirror::{Point, SURFACE_MM, SurfaceFrame, SurfaceTouch, add, len, sub};
use crate::settings::*;
use crate::uinput::Encoder;

// §10.1 and §17, chosen defaults.
const TICK: f64 = 0.008;
const PAIR_WINDOW: f64 = 0.060;
const ANCHOR_SPAN: f64 = 0.120;
const MAX_ANCHORS: usize = 32;
const APART_MM: f64 = 1.2;
/// cos 70°
const APART_COS: f64 = 0.342;
const ONE_SIDED_FAR: f64 = 3.7;
const ONE_SIDED_NEAR: f64 = 1.8;
const SETTLED_MM: f64 = 1.8;
const SETTLED_S: f64 = 0.320;
const START_DX: f64 = 30.0;
const START_DY: f64 = 20.0;
const MOVED_MM: f64 = 1.6;
const WAKE_S: f64 = 0.320;
const SPEED_CAP: f64 = 800.0;
const HALT_REST: f64 = 0.250;

fn dot(a: Point, b: Point) -> f64 {
    a[0] * b[0] + a[1] * b[1]
}

/// A touch of the running episode as it was first written, and whether it has moved since.
struct EpisodeTouch {
    first: SurfaceTouch,
    moved: bool,
}

/// Episodes and wakes, on the written frames.
#[derive(Default)]
struct Episode {
    active: bool,
    tainted: bool,
    button: bool,
    /// Distinct touches seen in the episode.
    seen: usize,
    /// A touch that ended without having moved.
    unmoved: bool,
    /// The touches of the last written frame.
    touches: Vec<EpisodeTouch>,
    wake_until: Option<f64>,
}

impl Episode {
    /// One written frame at device time `time`. An empty frame after touches always reaches the device, so it ends the episode.
    fn note(&mut self, button: bool, touches: &[SurfaceTouch], time: f64) {
        if touches.is_empty() {
            if self.active {
                self.active = false;
                if self.tainted || self.unmoved || self.touches.iter().any(|t| !t.moved) {
                    self.wake_until = Some(time + WAKE_S);
                }
                self.touches.clear();
            }
            return;
        }
        if !self.active {
            self.active = true;
            self.tainted = self.wake_until.is_some_and(|until| time < until);
            self.button = false;
            self.seen = 0;
            self.unmoved = false;
        }
        self.button |= button;
        let mut unmoved = false;
        self.touches.retain(|t| {
            let kept = touches.iter().any(|f| f.key() == t.first.key());
            unmoved |= !kept && !t.moved;
            kept
        });
        self.unmoved |= unmoved;
        for f in touches {
            match self.touches.iter_mut().find(|t| t.first.key() == f.key()) {
                Some(t) => t.moved |= len(sub(f.at, t.first.at)) > MOVED_MM,
                None => {
                    self.touches.push(EpisodeTouch { first: *f, moved: false });
                    self.seen += 1;
                }
            }
        }
    }

    /// Not tainted, no button, no touch but the pair's two.
    fn alone(&self) -> bool {
        !self.tainted && !self.button && self.seen <= 2
    }

    fn moved(&self, touch: &SurfaceTouch) -> bool {
        self.touches.iter().any(|t| t.first.key() == touch.key() && t.moved)
    }
}

/// The history of the current pair.
#[derive(Default)]
struct Pair {
    /// The two touches as last written; None while the last written frame was no pair frame.
    touches: Option<[SurfaceTouch; 2]>,
    start: f64,
    /// x and y of the two touches, then of the midpoint.
    meter: Meter<6>,
    velocity: [f64; 6],
    t_m: f64,
    anchors: Vec<[Point; 2]>,
    anchoring: bool,
    last_anchor: f64,
    far: bool,
    settled: bool,
    spoiled: bool,
    scroll: bool,
}

impl Pair {
    /// One written pair frame at device time `time`; `came` is the time its mirror frame came with, None for a timer's frame.
    fn note(&mut self, touches: [SurfaceTouch; 2], time: f64, came: Option<f64>, reached: bool) {
        let pos = touches.map(|t| t.at);
        let last = self.touches.replace(touches);
        let first = last.is_none_or(|last| last.map(|t| t.key()) != touches.map(|t| t.key()));
        if first {
            self.start = time;
            let came = came.unwrap_or(time);
            self.meter.restart(came);
            self.velocity = [0.0; 6];
            self.t_m = came;
            self.anchors.clear();
            self.anchoring = true;
            self.far = false;
            self.settled = false;
            self.scroll = false;
            let gap = sub(pos[1], pos[0]);
            self.spoiled = gap[0].abs() >= START_DX || gap[1].abs() >= START_DY;
        } else if let (Some(came), Some(last)) = (came, last) {
            // The fingers are measured by the times their frames came with, so a late write does not change their speed.
            let d = [sub(pos[0], last[0].at), sub(pos[1], last[1].at)];
            let mid = [(d[0][0] + d[1][0]) / 2.0, (d[0][1] + d[1][1]) / 2.0];
            self.velocity = self.meter.push(PAIR_WINDOW, came, [d[0][0], d[0][1], d[1][0], d[1][1], mid[0], mid[1]]);
            if mid != [0.0; 2] {
                self.t_m = came;
            }
        }
        if !(reached || first) || self.settled {
            return;
        }
        if self.anchoring {
            if self.anchors.len() == MAX_ANCHORS {
                self.spoiled = true;
            } else {
                self.anchors.push(pos);
            }
            if time - self.start >= ANCHOR_SPAN {
                self.anchoring = false;
                self.last_anchor = time;
            }
        }
        if self.fails(pos) {
            self.spoiled = true;
        }
        if !self.anchoring {
            self.far |= self.anchors.iter().all(|a| (0..2).all(|i| len(sub(pos[i], a[i])) > SETTLED_MM));
            self.settled = self.far && time - self.last_anchor > SETTLED_S;
        }
    }

    /// *apart* or *one-sided* against some anchor.
    fn fails(&self, pos: [Point; 2]) -> bool {
        self.anchors.iter().any(|anchor| {
            let (a, b) = (sub(pos[0], anchor[0]), sub(pos[1], anchor[1]));
            let (la, lb) = (len(a), len(b));
            let apart = la > APART_MM && lb > APART_MM && dot(a, b) < APART_COS * la * lb;
            let one_sided = (la > ONE_SIDED_FAR && lb < ONE_SIDED_NEAR) || (lb > ONE_SIDED_FAR && la < ONE_SIDED_NEAR);
            apart || one_sided
        })
    }

    /// Whether a frame of this pair with a ghost may be written.
    fn passes(&self, touches: [SurfaceTouch; 2]) -> bool {
        self.settled || !self.fails(touches.map(|t| t.at))
    }

    fn alike(&self) -> bool {
        let [a0, a1, b0, b1, ..] = self.velocity;
        let (a, b) = ([a0, a1], [b0, b1]);
        let (la, lb) = (len(a), len(b));
        dot(a, b) > 0.0 && la.min(lb) >= 0.5 * la.max(lb)
    }
}

enum State {
    Idle,
    /// `real` is the remaining touch as last received; the ghost sits at its position + `offset`.
    Following { real: SurfaceTouch, ghost: (u8, u32), offset: Point, deadline: f64 },
    Coasting { start: f64, v0: Point, base: [SurfaceTouch; 2], served: Option<f64> },
    Resting { until: f64 },
}

/// Stands between the mirror and the virtual device `out`.
pub struct Coast<W: Write> {
    pub out: W,
    settings: Settings,
    /// New settings that came while following, coasting or resting; taken when the stage is idle again (§11.3).
    pending: Option<Settings>,
    state: State,
    encoder: Encoder,
    /// Device time of the last frame written.
    clock: f64,
    pair: Pair,
    episode: Episode,
    /// The time the frame being handled came with; None in `on_timer` and `reset`.
    came: Option<f64>,
    /// `now` of the last `halt`: a frame that came no later creates no ghost (§10.1 "Frames from before a halt").
    halted: f64,
    /// Touches held back by a catch, each as it was first seen, and the time the first held-back frame came with
    /// (§10.1 "Catch"); no touch when none is held back.
    held: SurfaceFrame,
}

impl<W: Write> Coast<W> {
    pub fn new(settings: &Settings, out: W) -> Coast<W> {
        Coast {
            out,
            settings: *settings,
            pending: None,
            state: State::Idle,
            encoder: Encoder::default(),
            clock: f64::NEG_INFINITY,
            pair: Pair::default(),
            episode: Episode::default(),
            came: None,
            halted: f64::NEG_INFINITY,
            held: SurfaceFrame::default(),
        }
    }

    pub fn retune(&mut self, settings: &Settings) {
        if matches!(self.state, State::Idle) {
            self.settings = *settings;
        } else {
            self.pending = Some(*settings);
        }
    }

    /// Back to idle, taking pending settings, and writes a frame without ghosts.
    fn idle(&mut self, time: f64, button: bool, touches: &[SurfaceTouch]) {
        self.state = State::Idle;
        if let Some(settings) = self.pending.take() {
            self.settings = settings;
        }
        self.write(time, button, touches, false);
    }

    /// §12.4: the latched failure of the device, once.
    pub fn fault(&mut self) -> io::Result<()> {
        self.encoder.fault.take().map_or(Ok(()), Err)
    }

    /// The deadline of following, the next tick, or the end of the rest; None when idle.
    pub fn wake_at(&self) -> Option<f64> {
        match self.state {
            State::Idle => None,
            State::Following { deadline, .. } => Some(deadline),
            State::Resting { until } => Some(until),
            State::Coasting { start, served, .. } => {
                let n = served.map_or(1.0, |last| {
                    let n = ((last - start) / TICK).floor() + 1.0;
                    if start + n * TICK <= last { n + 1.0 } else { n }
                });
                Some(start + n.max(1.0) * TICK)
            }
        }
    }

    /// Writes one frame.
    pub fn on_timer(&mut self, now: f64) {
        let now = now.max(self.clock);
        self.came = None;
        match self.state {
            State::Idle => {}
            State::Following { real, .. } => self.idle(now, false, &[real]),
            State::Resting { .. } => self.idle(now, false, &[]),
            State::Coasting { start, v0, base, .. } => self.tick(now, start, v0, base),
        }
    }

    /// §10.1 "Halt": following ends as at its deadline; a coast stops where the last written frame left the ghosts
    /// and rests 250 ms, writing nothing; resting and idle, nothing happens. Writes at most one frame.
    pub fn halt(&mut self, now: f64) {
        self.halted = now;
        match self.state {
            State::Following { .. } => self.on_timer(now),
            State::Coasting { .. } => self.state = State::Resting { until: now.max(self.clock) + HALT_REST },
            State::Idle | State::Resting { .. } => {}
        }
    }

    fn tick(&mut self, now: f64, start: f64, v0: Point, base: [SurfaceTouch; 2]) {
        let tau = self.settings.0[COAST_TIME_CONSTANT_MS] / 1000.0;
        let decay = (-(now - start) / tau).exp();
        let shift = tau * (1.0 - decay);
        let mut touches = base.map(|b| SurfaceTouch { at: [b.at[0] + v0[0] * shift, b.at[1] + v0[1] * shift], ..b });
        let inside = |v: f64| (0.0..=SURFACE_MM).contains(&v);
        let leaves = touches.iter().any(|t| !inside(t.at[0]) || !inside(t.at[1]));
        if leaves {
            // Where the last written frame, a pair frame all through a coast, left the ghosts.
            touches = self.pair.touches.unwrap();
        }
        if self.pair.passes(touches) {
            self.state = if leaves || len(v0) * decay < self.settings.0[COAST_END_SPEED] {
                State::Resting { until: now + self.settings.0[COAST_REST_MS] / 1000.0 }
            } else {
                State::Coasting { start, v0, base, served: Some(now) }
            };
            self.write(now, false, &touches, true);
        } else {
            self.idle(now, false, &[]);
        }
    }

    /// The last written frame held the pair and an empty frame has come at `t`: coast, or write it as it came.
    fn launch(&mut self, t: f64) {
        let s = &self.settings.0;
        let pair = &self.pair;
        let v = [pair.velocity[4], pair.velocity[5]];
        let speed = len(v);
        if let Some(base) = pair.touches
            && s[COAST_USE] != 0.0
            && pair.scroll
            && !pair.spoiled
            && self.came.is_some_and(|came| came > self.halted && came - pair.t_m <= s[COAST_PAUSE_MS] / 1000.0)
            && speed >= s[COAST_LAUNCH_SPEED]
        {
            let cap = if speed > SPEED_CAP { SPEED_CAP / speed } else { 1.0 };
            self.state = State::Coasting { start: t, v0: [v[0] * cap, v[1] * cap], base, served: None };
        } else {
            self.idle(t, false, &[]);
        }
    }

    /// Writes the remaining touch `real`, the only one received, with its ghost, if that passes; else stops following.
    fn follow(&mut self, t: f64, real: SurfaceTouch, ghost: (u8, u32), offset: Point, deadline: f64) {
        let ghost_touch = SurfaceTouch { slot: ghost.0, life: ghost.1, at: add(real.at, offset) };
        let touches = if real.slot < ghost.0 { [real, ghost_touch] } else { [ghost_touch, real] };
        if self.pair.passes(touches) {
            self.state = State::Following { real, ghost, offset, deadline };
            self.write(t, false, &touches, true);
        } else {
            self.idle(t, false, &[real]);
        }
    }

    /// Writes one frame and keeps everything the stage needs of it.
    fn write(&mut self, time: f64, button: bool, touches: &[SurfaceTouch], ghosted: bool) {
        let (time, reached) = self.encoder.put(&mut self.out, time, button, touches);
        self.clock = time;
        self.episode.note(button, touches, time);
        if let &[a, b] = touches {
            self.pair.note([a, b], time, self.came, reached);
            if !self.episode.alone() {
                self.pair.spoiled = true;
            }
            // Judged in the last frame in which both touches were real.
            if !ghosted {
                self.pair.scroll =
                    self.pair.alike() && !self.pair.spoiled && self.episode.moved(&a) && self.episode.moved(&b);
            }
        } else {
            self.pair.touches = None;
        }
    }

    /// A frame of the mirror (§10.1).
    pub fn put(&mut self, frame: &SurfaceFrame) {
        let t = frame.time.max(self.clock);
        let (button, touches) = (frame.button, frame.touches.as_slice());
        self.came = Some(frame.time);
        let empty = touches.is_empty();
        let ghosts = matches!(self.state, State::Coasting { .. } | State::Resting { .. });
        if self.held.touches.is_empty() {
            if !empty && !button && ghosts {
                if let State::Coasting { .. } = self.state {
                    self.state = State::Resting { until: t + HALT_REST };
                }
                self.held.time = frame.time;
                self.held.touches.extend_from_slice(touches);
                return;
            }
        } else if empty && !button {
            self.held.touches.clear();
            return;
        } else {
            self.held.touches.retain(|h| touches.iter().any(|f| h.key() == f.key()));
            let mut moved = button;
            for f in touches {
                match self.held.touches.iter().position(|h| h.key() == f.key()) {
                    Some(i) => moved |= len(sub(f.at, self.held.touches[i].at)) > MOVED_MM,
                    None => self.held.touches.push(*f),
                }
            }
            if !moved {
                return;
            }
            // Let go: the frame of first places, dated now but counted for the meters from the first held-back frame.
            if ghosts {
                self.idle(t, false, &[]);
            }
            let mut first = mem::take(&mut self.held);
            if !empty {
                first.touches.sort_unstable_by_key(|h| h.slot);
                self.came = Some(first.time);
                self.write(t, false, &first.touches, false);
                self.came = Some(frame.time);
            }
            first.touches.clear();
            self.held = first;
        }
        match self.state {
            State::Coasting { .. } | State::Resting { .. } => {
                if empty && !button {
                    return;
                }
                self.idle(t, false, &[]);
                self.write(t, button, touches, false);
            }
            State::Following { real, ghost, offset, deadline } => {
                let on = !(button || t > deadline);
                if on && empty {
                    self.launch(t);
                } else if let [touch] = touches
                    && on
                    && touch.key() == real.key()
                {
                    self.follow(t, *touch, ghost, offset, deadline);
                } else {
                    self.idle(t, button, touches);
                }
            }
            State::Idle => {
                if let Some([a, b]) = self.pair.touches
                    && !button
                {
                    if empty {
                        return self.launch(t);
                    }
                    if let [touch] = touches
                        && self.settings.0[COAST_USE] != 0.0
                        && frame.time > self.halted
                        && self.pair.scroll
                        && !self.pair.spoiled
                        && (touch.key() == a.key() || touch.key() == b.key())
                    {
                        let (kept, gone) = if touch.key() == a.key() { (a, b) } else { (b, a) };
                        let deadline = t + self.settings.0[COAST_PAUSE_MS] / 1000.0;
                        return self.follow(t, *touch, gone.key(), sub(gone.at, kept.at), deadline);
                    }
                }
                self.write(t, button, touches, false);
            }
        }
    }

    /// Forced clearing (§8.6): drops whatever is kept or scheduled and writes at once one frame with no touch and the
    /// button up.
    pub fn reset(&mut self, time: f64) {
        self.held.touches.clear();
        self.came = None;
        self.idle(time, false, &[]);
    }
}
