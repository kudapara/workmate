//! Where the pet is on the desktop and what its legs are doing.
//!
//! The pet stands for a while, picks somewhere along its ground line and walks there, and so on.
//! It stays put while it is needed (a conversation, an approval), lies down when the user has
//! been away, and can be picked up and put down anywhere. Positions are the top-left of the
//! pet's box in screen points; `bounds` is the screen and `size` the pet's box.

/// Walking speed in points per second.
pub const SPEED: f32 = 26.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gait {
    Standing,
    Walking,
    Sleeping,
    /// Picked up by the pointer.
    Held,
}

/// What the rest of the app wants from the pet this instant.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Wish {
    /// False while the pet should stay where it is: it is being talked to, or is busy.
    pub may_walk: bool,
    /// The user has been away long enough for a nap.
    pub sleepy: bool,
}

#[derive(Clone, Debug)]
pub struct Roam {
    pub x: f32,
    pub y: f32,
    pub facing_left: bool,
    pub gait: Gait,
    target_x: f32,
    /// When a standing pet next decides whether to walk.
    decide_at: i64,
    /// When the current gait began; animation frames count from here.
    since: i64,
    last: i64,
    seed: u64,
    placed: bool,
    shown_frame: usize,
}

fn clamp(v: f32, max: f32) -> f32 {
    v.clamp(0.0, max.max(0.0))
}

impl Roam {
    pub fn new(seed: u64) -> Roam {
        Roam { x: 0.0, y: 0.0, facing_left: true, gait: Gait::Standing, target_x: 0.0, decide_at: 0, since: 0, last: 0, seed: seed | 1, placed: false, shown_frame: 0 }
    }

    /// A number in `0.0..1.0` (xorshift; the pet's wandering needs no better).
    fn roll(&mut self) -> f32 {
        self.seed ^= self.seed << 13;
        self.seed ^= self.seed >> 7;
        self.seed ^= self.seed << 17;
        (self.seed >> 40) as f32 / (1u64 << 24) as f32
    }

    /// Places the pet once the screen size is known: where it was left (`saved`, as fractions of
    /// the free space), else the bottom-right corner. Later calls only keep it on screen.
    pub fn settle(&mut self, bounds: [f32; 2], size: [f32; 2], saved: Option<[f32; 2]>, now_ms: i64) {
        let free = [bounds[0] - size[0], bounds[1] - size[1]];
        if !self.placed {
            let at = saved.unwrap_or([0.96, 1.0]);
            self.x = at[0].clamp(0.0, 1.0) * free[0];
            self.y = at[1].clamp(0.0, 1.0) * free[1];
            self.placed = true;
            self.since = now_ms;
            self.last = now_ms;
            self.decide_at = now_ms + 5_000;
        }
        self.x = clamp(self.x, free[0]);
        self.y = clamp(self.y, free[1]);
    }

    /// The pet's place as fractions of the free space, for saving.
    pub fn fraction(&self, bounds: [f32; 2], size: [f32; 2]) -> [f32; 2] {
        let free = [(bounds[0] - size[0]).max(1.0), (bounds[1] - size[1]).max(1.0)];
        [(self.x / free[0]).clamp(0.0, 1.0), (self.y / free[1]).clamp(0.0, 1.0)]
    }

    fn become_(&mut self, gait: Gait, now_ms: i64) {
        if self.gait != gait {
            self.gait = gait;
            self.since = now_ms;
        }
    }

    /// Which frame of the current gait's loop to show. The caller wraps it to the loop's length.
    pub fn frame(&self, now_ms: i64) -> usize {
        let period = match self.gait {
            Gait::Walking => 130,
            Gait::Standing | Gait::Held => 700,
            Gait::Sleeping => 1_300,
        };
        ((now_ms - self.since).max(0) / period) as usize
    }

    /// Advances to `now_ms`. Returns whether anything visible changed.
    pub fn step(&mut self, now_ms: i64, bounds: [f32; 2], size: [f32; 2], wish: Wish) -> bool {
        let dt = (now_ms - self.last).clamp(0, 250) as f32 / 1000.0;
        self.last = now_ms;
        let before = (self.x, self.gait, self.facing_left);
        let free = (bounds[0] - size[0]).max(0.0);
        if self.gait != Gait::Held {
            if wish.sleepy {
                self.become_(Gait::Sleeping, now_ms);
            } else if self.gait == Gait::Sleeping {
                self.become_(Gait::Standing, now_ms);
                self.decide_at = now_ms + 2_500;
            }
            if !wish.may_walk && self.gait == Gait::Walking {
                self.become_(Gait::Standing, now_ms);
            }
            if !wish.may_walk {
                // Once released, it waits a moment before wandering off.
                self.decide_at = self.decide_at.max(now_ms + 4_000);
            }
            match self.gait {
                Gait::Standing if wish.may_walk && now_ms >= self.decide_at => {
                    if free > 120.0 && self.roll() < 0.65 {
                        // Somewhere at least a little way off, so it never shuffles on the spot.
                        let mut target = self.roll() * free;
                        if (target - self.x).abs() < 80.0 {
                            target = if self.x > free / 2.0 { self.x - 80.0 - self.roll() * 160.0 } else { self.x + 80.0 + self.roll() * 160.0 };
                        }
                        self.target_x = clamp(target, free);
                        self.facing_left = self.target_x < self.x;
                        self.become_(Gait::Walking, now_ms);
                    } else {
                        self.decide_at = now_ms + 3_000 + (self.roll() * 6_000.0) as i64;
                    }
                }
                Gait::Walking => {
                    let step = SPEED * dt;
                    if (self.target_x - self.x).abs() <= step {
                        self.x = self.target_x;
                        self.become_(Gait::Standing, now_ms);
                        self.decide_at = now_ms + 4_000 + (self.roll() * 9_000.0) as i64;
                    } else {
                        self.x += step * (self.target_x - self.x).signum();
                    }
                }
                _ => {}
            }
        }
        let frame = self.frame(now_ms);
        let changed = before != (self.x, self.gait, self.facing_left) || frame != self.shown_frame;
        self.shown_frame = frame;
        changed
    }

    /// The pointer picked the pet up.
    pub fn grab(&mut self, now_ms: i64) {
        self.become_(Gait::Held, now_ms);
    }

    /// The pointer moved the held pet to `at`.
    pub fn drag_to(&mut self, at: [f32; 2], bounds: [f32; 2], size: [f32; 2]) {
        if at[0] != self.x {
            self.facing_left = at[0] < self.x;
        }
        self.x = clamp(at[0], bounds[0] - size[0]);
        self.y = clamp(at[1], bounds[1] - size[1]);
    }

    /// The pointer let go: the pet stays where it was put, and that level is its new ground.
    pub fn release(&mut self, now_ms: i64) {
        self.become_(Gait::Standing, now_ms);
        self.decide_at = now_ms + 6_000;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCREEN: [f32; 2] = [1440.0, 900.0];
    const PET: [f32; 2] = [192.0, 144.0];
    const FREE: Wish = Wish { may_walk: true, sleepy: false };

    fn settled() -> Roam {
        let mut r = Roam::new(7);
        r.settle(SCREEN, PET, None, 0);
        r
    }

    /// Runs `ms` of time in 80 ms ticks.
    fn run(r: &mut Roam, from: i64, ms: i64, wish: Wish) -> i64 {
        let mut now = from;
        while now < from + ms {
            now += 80;
            r.step(now, SCREEN, PET, wish);
        }
        now
    }

    #[test]
    fn starts_bottom_right_or_where_it_was_left() {
        let r = settled();
        assert_eq!(r.y, SCREEN[1] - PET[1]);
        assert!(r.x > SCREEN[0] * 0.8 && r.x <= SCREEN[0] - PET[0]);
        let mut again = Roam::new(1);
        again.settle(SCREEN, PET, Some([0.5, 0.25]), 0);
        assert_eq!([again.x, again.y], [(SCREEN[0] - PET[0]) * 0.5, (SCREEN[1] - PET[1]) * 0.25]);
        assert_eq!(again.fraction(SCREEN, PET), [0.5, 0.25]);
        // A smaller screen later pulls it back on.
        again.settle([400.0, 300.0], PET, None, 0);
        assert!(again.x <= 400.0 - PET[0] && again.y <= 300.0 - PET[1]);
    }

    #[test]
    fn wanders_along_its_ground_line_and_stays_on_screen() {
        let mut r = settled();
        let (mut walked, mut stood, mut left, mut right) = (false, false, false, false);
        let mut now = 0;
        let mut last_x = r.x;
        for _ in 0..4_000 {
            now += 80;
            r.step(now, SCREEN, PET, FREE);
            assert!(r.x >= 0.0 && r.x <= SCREEN[0] - PET[0]);
            assert_eq!(r.y, SCREEN[1] - PET[1], "walking never changes its level");
            assert!((r.x - last_x).abs() <= SPEED * 0.25 + 0.01, "no jumps");
            match r.gait {
                Gait::Walking => {
                    walked = true;
                    if r.x != last_x {
                        assert_eq!(r.facing_left, r.x < last_x, "faces the way it walks");
                        left |= r.x < last_x;
                        right |= r.x > last_x;
                    }
                }
                Gait::Standing => stood = true,
                other => panic!("unexpected {other:?}"),
            }
            last_x = r.x;
        }
        assert!(walked && stood && left && right);
    }

    #[test]
    fn stays_put_while_needed_and_naps_when_left_alone() {
        let mut r = settled();
        let x = r.x;
        let now = run(&mut r, 0, 120_000, Wish { may_walk: false, sleepy: false });
        assert_eq!((r.x, r.gait), (x, Gait::Standing));
        let now = run(&mut r, now, 1_000, Wish { may_walk: true, sleepy: true });
        assert_eq!(r.gait, Gait::Sleeping);
        let x = r.x;
        let now = run(&mut r, now, 60_000, Wish { may_walk: true, sleepy: true });
        assert_eq!((r.x, r.gait), (x, Gait::Sleeping), "asleep, it does not walk");
        run(&mut r, now, 500, FREE);
        assert_eq!(r.gait, Gait::Standing, "wakes when the user is back");
    }

    #[test]
    fn stops_walking_when_called() {
        let mut r = settled();
        let mut now = 0;
        while r.gait != Gait::Walking {
            now = run(&mut r, now, 80, FREE);
        }
        r.step(now + 80, SCREEN, PET, Wish { may_walk: false, sleepy: false });
        assert_eq!(r.gait, Gait::Standing);
    }

    #[test]
    fn can_be_carried_anywhere_and_stays_there() {
        let mut r = settled();
        r.grab(100);
        r.drag_to([300.0, 200.0], SCREEN, PET);
        assert!(!r.step(180, SCREEN, PET, FREE) || r.gait == Gait::Held);
        assert_eq!((r.x, r.y, r.gait), (300.0, 200.0, Gait::Held));
        r.drag_to([-50.0, 5_000.0], SCREEN, PET);
        assert_eq!((r.x, r.y), (0.0, SCREEN[1] - PET[1]), "kept on screen");
        r.drag_to([640.0, 320.0], SCREEN, PET);
        r.release(200);
        assert_eq!(r.gait, Gait::Standing);
        let mut now = 200;
        for _ in 0..2_000 {
            now += 80;
            r.step(now, SCREEN, PET, FREE);
            assert_eq!(r.y, 320.0, "its new level is where it was put down");
        }
        assert_ne!(r.x, 640.0, "and it wanders from there");
    }

    #[test]
    fn reports_change_only_when_something_shows() {
        let mut r = settled();
        let still = Wish { may_walk: false, sleepy: false };
        r.step(10, SCREEN, PET, still);
        assert!(!r.step(90, SCREEN, PET, still), "standing mid-frame draws nothing new");
        assert!(r.step(710, SCREEN, PET, still), "the idle animation ticks over");
    }
}
