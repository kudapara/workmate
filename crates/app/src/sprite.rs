//! The pets as pixel art, drawn by code.
//!
//! Each totem is described by a few proportions and colours and assembled from ellipses and
//! tapered limbs on a small grid, then outlined. Because the legs are drawn from a walk phase
//! and not from stored pictures, every animal gets a walk cycle, a standing idle and a sleeping
//! pose from the same description, and all eight share one style.
//!
//! This module knows nothing about the UI: it turns (totem, pose, frame, facing) into RGBA.

use std::f32::consts::{PI, TAU};

/// Sprite size in art pixels.
pub const W: usize = 64;
pub const H: usize = 48;
/// The row the feet stand on.
const GROUND: f32 = 44.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Pose {
    Stand,
    Walk,
    Sleep,
}

impl Pose {
    /// How many frames the pose's loop has.
    pub fn frames(self) -> usize {
        match self {
            Pose::Stand => 2,
            Pose::Walk => 6,
            Pose::Sleep => 2,
        }
    }
}

struct Canvas {
    px: Vec<u32>,
}

impl Canvas {
    fn new() -> Canvas {
        Canvas { px: vec![0; W * H] }
    }

    fn get(&self, x: i32, y: i32) -> u32 {
        if x < 0 || y < 0 || x >= W as i32 || y >= H as i32 { 0 } else { self.px[y as usize * W + x as usize] }
    }

    fn set(&mut self, x: i32, y: i32, color: u32) {
        if x >= 0 && y >= 0 && x < W as i32 && y < H as i32 {
            self.px[y as usize * W + x as usize] = color;
        }
    }

    fn dot(&mut self, x: f32, y: f32, color: u32) {
        self.set(x.round() as i32, y.round() as i32, color);
    }

    /// A filled ellipse; rows below `shade_from` (a fraction of the height, 0 top to 1 bottom)
    /// take `shade`.
    fn ellipse(&mut self, cx: f32, cy: f32, rx: f32, ry: f32, color: u32, shade: u32, shade_from: f32) {
        let (x0, x1) = ((cx - rx).floor() as i32, (cx + rx).ceil() as i32);
        let (y0, y1) = ((cy - ry).floor() as i32, (cy + ry).ceil() as i32);
        for y in y0..=y1 {
            for x in x0..=x1 {
                let (dx, dy) = ((x as f32 - cx) / rx, (y as f32 - cy) / ry);
                if dx * dx + dy * dy <= 1.0 {
                    let low = (y as f32 - (cy - ry)) / (2.0 * ry) > shade_from;
                    self.set(x, y, if low { shade } else { color });
                }
            }
        }
    }

    fn disc(&mut self, cx: f32, cy: f32, rx: f32, ry: f32, color: u32) {
        self.ellipse(cx, cy, rx, ry, color, color, 2.0);
    }

    /// A limb: a line from `a` to `b` whose half-width runs from `ra` to `rb`.
    fn limb(&mut self, a: [f32; 2], b: [f32; 2], ra: f32, rb: f32, color: u32) {
        let r = ra.max(rb);
        let (x0, x1) = ((a[0].min(b[0]) - r).floor() as i32, (a[0].max(b[0]) + r).ceil() as i32);
        let (y0, y1) = ((a[1].min(b[1]) - r).floor() as i32, (a[1].max(b[1]) + r).ceil() as i32);
        let (vx, vy) = (b[0] - a[0], b[1] - a[1]);
        let len2 = (vx * vx + vy * vy).max(1e-4);
        for y in y0..=y1 {
            for x in x0..=x1 {
                let (px, py) = (x as f32 - a[0], y as f32 - a[1]);
                let t = ((px * vx + py * vy) / len2).clamp(0.0, 1.0);
                let (dx, dy) = (px - vx * t, py - vy * t);
                let radius = ra + (rb - ra) * t;
                if dx * dx + dy * dy <= radius * radius {
                    self.set(x, y, color);
                }
            }
        }
    }

    /// Recolours pixels that are currently one of `from` where `pick` says so.
    fn repaint(&mut self, from: &[u32], to: u32, pick: impl Fn(i32, i32) -> bool) {
        for y in 0..H as i32 {
            for x in 0..W as i32 {
                if from.contains(&self.get(x, y)) && pick(x, y) {
                    self.set(x, y, to);
                }
            }
        }
    }

    /// Draws a one-pixel outline round everything drawn so far.
    fn outline(&mut self, color: u32) {
        let filled = self.px.clone();
        let at = |x: i32, y: i32| if x < 0 || y < 0 || x >= W as i32 || y >= H as i32 { 0 } else { filled[y as usize * W + x as usize] };
        for y in 0..H as i32 {
            for x in 0..W as i32 {
                if at(x, y) == 0 && (at(x - 1, y) != 0 || at(x + 1, y) != 0 || at(x, y - 1) != 0 || at(x, y + 1) != 0) {
                    self.set(x, y, color);
                }
            }
        }
    }

    fn rgba(&self, mirror: bool) -> Vec<u8> {
        let mut out = Vec::with_capacity(W * H * 4);
        for y in 0..H {
            for x in 0..W {
                let c = self.px[y * W + if mirror { W - 1 - x } else { x }];
                if c == 0 {
                    out.extend([0, 0, 0, 0]);
                } else {
                    out.extend([(c >> 16) as u8, (c >> 8) as u8, c as u8, 255]);
                }
            }
        }
        out
    }
}

const WHITE: u32 = 0xF4F1E8;
const EYE: u32 = 0x17130F;

/// Proportions and colours of a four-legged animal, facing right.
struct Quad {
    coat: u32,
    shade: u32,
    dark: u32,
    /// Body half-width and half-height.
    body: [f32; 2],
    /// Leg length and half-width.
    leg: [f32; 2],
    /// Neck length, lean forward from vertical (radians) and half-width.
    neck: [f32; 3],
    /// Head half-width and half-height.
    head: [f32; 2],
    /// Snout length and half-width.
    snout: [f32; 2],
    /// How far the legs swing when walking, in radians.
    stride: f32,
}

/// Where the parts of a drawn animal ended up, for the per-animal details.
struct Anchors {
    body: [f32; 2],
    /// Top of the shoulders, where the neck leaves the body.
    shoulder: [f32; 2],
    head: [f32; 2],
    /// Tip of the snout.
    nose: [f32; 2],
    /// Where the tail leaves the body.
    rump: [f32; 2],
    /// Unit vector the head points along.
    look: [f32; 2],
    asleep: bool,
}

fn quad_of(id: &str) -> Quad {
    match id {
        "shumba" => Quad { coat: 0xD9A441, shade: 0xB5802B, dark: 0x5A3A1A, body: [12.0, 6.0], leg: [8.0, 1.5], neck: [5.5, 0.95, 3.4], head: [4.0, 3.6], snout: [2.6, 2.1], stride: 0.5 },
        "nzou" => Quad { coat: 0x9A9BA6, shade: 0x777884, dark: 0x3C3D45, body: [14.0, 10.0], leg: [8.0, 2.5], neck: [4.0, 1.15, 6.0], head: [6.0, 6.0], snout: [0.0, 0.0], stride: 0.3 },
        "soko" => Quad { coat: 0x8B6B4A, shade: 0x6E5238, dark: 0x3A2A1C, body: [9.0, 5.5], leg: [8.0, 1.4], neck: [3.5, 0.8, 3.0], head: [4.0, 3.8], snout: [1.8, 1.8], stride: 0.55 },
        "mbizi" => Quad { coat: 0xF2F2EE, shade: 0xCFCFCB, dark: 0x1E1E22, body: [12.0, 6.5], leg: [11.0, 1.3], neck: [8.0, 0.65, 3.3], head: [3.2, 2.7], snout: [4.0, 1.9], stride: 0.5 },
        "nyati" => Quad { coat: 0x54483F, shade: 0x3D342D, dark: 0x1C1815, body: [14.0, 8.0], leg: [8.0, 2.0], neck: [5.0, 1.3, 4.6], head: [4.0, 3.4], snout: [3.2, 2.5], stride: 0.38 },
        "ngwena" => Quad { coat: 0x5E8C4A, shade: 0xC8D49A, dark: 0x24391E, body: [12.0, 4.0], leg: [3.5, 1.5], neck: [6.0, 1.52, 3.6], head: [4.0, 2.7], snout: [8.0, 1.6], stride: 0.6 },
        // The eland, and the default for an id nobody knows.
        _ => Quad { coat: 0xCDA56B, shade: 0xA8834F, dark: 0x4A3622, body: [13.0, 7.0], leg: [11.0, 1.3], neck: [9.0, 0.58, 3.3], head: [3.2, 2.7], snout: [4.2, 1.8], stride: 0.45 },
    }
}

fn draw_quad(c: &mut Canvas, q: &Quad, pose: Pose, frame: usize) -> Anchors {
    let asleep = pose == Pose::Sleep;
    let phase = frame as f32 / pose.frames() as f32;
    let [rx, ry] = q.body;
    let cx = 29.0;
    // Lying down, the body rests on the ground and the legs fold under it.
    let breath = if frame % 2 == 1 && pose != Pose::Walk { 1.0 } else { 0.0 };
    let bob = if pose == Pose::Walk { (phase * 2.0 * TAU).cos().round().max(0.0) } else { 0.0 };
    let cy = if asleep { GROUND - ry + 1.0 } else { GROUND - q.leg[0] - ry + 1.5 - bob };
    let hips = [cx - rx * 0.62, cx + rx * 0.62];
    let top = cy + ry * 0.35;

    let leg = |c: &mut Canvas, x: f32, offset: f32, color: u32| {
        if asleep {
            return;
        }
        let swing = if pose == Pose::Walk { (TAU * (phase + offset)).sin() } else { 0.0 };
        let lift = if pose == Pose::Walk { (TAU * (phase + offset)).cos().max(0.0) * 1.6 } else { 0.0 };
        let foot = [x + q.leg[0] * (swing * q.stride).sin(), GROUND - q.leg[1] - lift];
        c.limb([x, top], foot, q.leg[1] + 0.5, q.leg[1], color);
        c.limb([foot[0] - 0.2, foot[1]], [foot[0] + 0.6, foot[1]], q.leg[1] * 0.9, q.leg[1] * 0.9, q.dark);
    };

    // Far-side legs first, in shadow.
    leg(c, hips[0] + 1.5, 0.5, q.shade);
    leg(c, hips[1] + 1.5, 0.0, q.shade);

    let rump = [cx - rx * 0.93, cy - ry * 0.25];
    let shoulder = [cx + rx * 0.7, cy - ry * 0.35];
    // Asleep, the neck lowers so the head rests just above the ground.
    let lean = if asleep { q.neck[1].max(1.35) + 0.35 } else { q.neck[1] + breath * 0.07 };
    let look = [lean.sin(), -lean.cos()];
    let head = [shoulder[0] + q.neck[0] * look[0], (shoulder[1] + q.neck[0] * look[1]).min(GROUND - q.head[1])];
    // Heads tip down a little from the line of the neck.
    let tip = lean + 0.75;
    let aim = [tip.sin().max(0.35), (-tip.cos()).clamp(-0.2, 0.8)];
    let norm = (aim[0] * aim[0] + aim[1] * aim[1]).sqrt();
    let aim = [aim[0] / norm, aim[1] / norm];
    let nose = [head[0] + (q.head[0] * 0.5 + q.snout[0]) * aim[0], (head[1] + (q.head[1] * 0.3 + q.snout[0]) * aim[1]).min(GROUND - q.snout[1])];

    c.ellipse(cx, cy - breath * 0.5, rx, ry + breath * 0.5, q.coat, q.shade, 0.72);
    c.limb(shoulder, head, q.neck[2] + 0.8, q.neck[2], q.coat);
    if q.snout[0] > 0.0 {
        c.limb(head, nose, q.head[1] * 0.75, q.snout[1], q.coat);
    }
    c.disc(head[0], head[1], q.head[0], q.head[1], q.coat);

    if asleep {
        // Folded forelegs poking out in front.
        c.limb([hips[1] - 1.0, GROUND - 0.5], [hips[1] + 4.0, GROUND - 0.5], q.leg[1], q.leg[1], q.shade);
        c.limb([hips[0] - 1.0, GROUND - 0.5], [hips[0] + 3.0, GROUND - 0.5], q.leg[1], q.leg[1], q.shade);
    }
    leg(c, hips[0], 0.0, q.coat);
    leg(c, hips[1], 0.5, q.coat);

    Anchors { body: [cx, cy], shoulder, head, nose, rump, look: aim, asleep }
}

fn eye(c: &mut Canvas, a: &Anchors, dx: f32, dy: f32) {
    let (x, y) = (a.head[0] + dx, a.head[1] + dy);
    if a.asleep {
        c.dot(x - 0.5, y + 0.5, EYE);
        c.dot(x + 0.5, y + 0.5, EYE);
    } else {
        c.dot(x, y, EYE);
    }
}

/// A tail hanging from the rump, ending in a tuft when `tuft` is set.
fn tail(c: &mut Canvas, a: &Anchors, len: f32, sway: f32, color: u32, tuft: Option<u32>) {
    let end = [a.rump[0] - 2.0 - sway, (a.rump[1] + len).min(GROUND - 1.0)];
    c.limb(a.rump, end, 0.7, 0.5, color);
    if let Some(tuft) = tuft {
        c.disc(end[0], end[1], 1.0, 1.4, tuft);
    }
}

fn eland(c: &mut Canvas, q: &Quad, pose: Pose, frame: usize) {
    let sway = if pose == Pose::Walk { (frame as f32 / 6.0 * TAU).sin() } else { 0.0 };
    let horn = 0x3B3029;
    // Horns go on first so the head overlaps their base.
    let mut ghost = Canvas::new();
    let a = draw_quad(&mut ghost, q, pose, frame);
    let base = [a.head[0] - 0.5, a.head[1] - q.head[1] + 0.5];
    c.limb(base, [base[0] - 5.5, base[1] - 8.0], 0.7, 0.3, horn);
    c.limb([base[0] + 1.6, base[1] + 0.3], [base[0] - 0.6, base[1] - 9.0], 0.7, 0.3, horn);
    tail(c, &a, 9.0, sway, q.shade, Some(q.dark));
    // Shoulder hump and dewlap.
    c.disc(a.shoulder[0] - 2.0, a.body[1] - q.body[1] + 1.2, 4.5, 2.6, q.coat);
    let a = draw_quad(c, q, pose, frame);
    if !a.asleep {
        c.limb([a.shoulder[0] + 2.5, a.shoulder[1] + 2.0], [a.shoulder[0] + 3.0, a.shoulder[1] + 6.5], 1.6, 0.8, q.shade);
    }
    // Faint cream stripes down the flanks.
    let (bx, by, ry) = (a.body[0], a.body[1], q.body[1]);
    c.repaint(&[q.coat], 0xE6D2A4, |x, y| {
        let rel = x as f32 - bx;
        (-9.0..=7.0).contains(&rel) && (rel as i32).rem_euclid(4) == 0 && (y as f32) < by + ry * 0.3 && (y as f32) > by - ry + 1.0
    });
    c.disc(a.head[0] - 3.0, a.head[1] - 1.6, 2.0, 1.0, q.shade);
    c.dot(a.nose[0], a.nose[1], q.dark);
    eye(c, &a, 0.8, -0.6);
}

fn lion(c: &mut Canvas, q: &Quad, pose: Pose, frame: usize) {
    let sway = if pose == Pose::Walk { (frame as f32 / 6.0 * TAU).sin() } else { 0.0 };
    let mane = 0x7A4A1E;
    let mut ghost = Canvas::new();
    let a = draw_quad(&mut ghost, q, pose, frame);
    // A long tail that curls up at the end.
    let mid = [a.rump[0] - 5.0, a.rump[1] + 5.0 + sway];
    c.limb(a.rump, mid, 0.8, 0.6, q.coat);
    c.limb(mid, [mid[0] - 3.0, mid[1] - 3.0 - sway], 0.6, 0.5, q.coat);
    c.disc(mid[0] - 3.4, mid[1] - 3.6 - sway, 1.4, 1.4, mane);
    let a = draw_quad(c, q, pose, frame);
    // The mane wraps the head and chest; the face is drawn back over it.
    c.disc(a.head[0] - 2.0, a.head[1] + 0.8, 6.2, 6.6, mane);
    c.disc(a.head[0] - 3.5, a.head[1] - 4.6, 1.6, 1.6, mane);
    c.disc(a.head[0] + 1.2, a.head[1] + 0.3, 3.4, 3.2, q.coat);
    c.limb([a.head[0] + 2.0, a.head[1] + 1.2], [a.nose[0], a.nose[1]], 2.0, 1.6, 0xEBC98A);
    c.dot(a.nose[0] + 0.5, a.nose[1] - 1.0, q.dark);
    eye(c, &a, 1.6, -1.0);
}

fn elephant(c: &mut Canvas, q: &Quad, pose: Pose, frame: usize) {
    let sway = if pose == Pose::Walk { (frame as f32 / 6.0 * TAU).sin() } else { 0.0 };
    let mut ghost = Canvas::new();
    let a = draw_quad(&mut ghost, q, pose, frame);
    tail(c, &a, 8.0, sway, q.shade, Some(q.dark));
    let a = draw_quad(c, q, pose, frame);
    // The trunk hangs from the front of the head and curls forward at the tip.
    let root = [a.head[0] + 4.5, a.head[1] + 1.0];
    let knee = [root[0] + 2.5 + sway * 0.6, (root[1] + 9.0).min(GROUND - 3.0)];
    c.limb(root, knee, 2.4, 1.6, q.coat);
    c.limb(knee, [knee[0] + 2.5, (knee[1] + 2.5).min(GROUND - 0.5)], 1.6, 1.1, q.coat);
    c.limb([root[0] - 0.5, root[1] + 3.0], [root[0] + 4.5, root[1] + 5.5], 0.9, 0.5, WHITE);
    // One big ear, hanging behind the eye.
    c.ellipse(a.head[0] - 3.5, a.head[1] + 1.0, 4.2, 6.2, q.shade, q.shade, 2.0);
    c.repaint(&[q.shade], q.dark, |x, y| {
        let (dx, dy) = ((x as f32 - (a.head[0] - 3.5)) / 4.2, (y as f32 - (a.head[1] + 1.0)) / 6.2);
        let d = dx * dx + dy * dy;
        d > 0.72 && d <= 1.0 && dx > 0.2
    });
    eye(c, &a, 2.6, -1.4);
}

fn monkey(c: &mut Canvas, q: &Quad, pose: Pose, frame: usize) {
    let sway = if pose == Pose::Walk { (frame as f32 / 6.0 * TAU).sin() } else { 0.0 };
    let face = 0xE2B48A;
    let mut ghost = Canvas::new();
    let a = draw_quad(&mut ghost, q, pose, frame);
    // A long tail carried up in a curl.
    let mut at = a.rump;
    for i in 0..9 {
        let turn = PI * 0.95 + i as f32 * 0.42;
        let next = [at[0] + 2.4 * turn.cos(), at[1] - 2.4 * turn.sin() * 0.9 + sway * 0.15];
        c.limb(at, next, 0.8, 0.7, q.coat);
        at = next;
    }
    let a = draw_quad(c, q, pose, frame);
    c.disc(a.head[0] - 3.2, a.head[1] - 0.5, 1.5, 1.7, face);
    c.disc(a.head[0] + 1.5, a.head[1] + 0.6, 2.7, 2.8, face);
    c.limb([a.head[0] + 2.5, a.head[1] + 1.6], [a.head[0] + 4.6, a.head[1] + 2.2], 1.7, 1.5, face);
    c.dot(a.head[0] + 5.0, a.head[1] + 1.6, q.dark);
    eye(c, &a, 2.0, -0.6);
}

fn zebra(c: &mut Canvas, q: &Quad, pose: Pose, frame: usize) {
    let sway = if pose == Pose::Walk { (frame as f32 / 6.0 * TAU).sin() } else { 0.0 };
    let mut ghost = Canvas::new();
    let a = draw_quad(&mut ghost, q, pose, frame);
    tail(c, &a, 8.0, sway, q.shade, Some(q.dark));
    // An upright mane along the back of the neck.
    c.limb([a.shoulder[0] - 2.8, a.shoulder[1] - 2.0], [a.head[0] - 2.6, a.head[1] - 2.4], 1.5, 1.2, q.dark);
    let a = draw_quad(c, q, pose, frame);
    let belly = a.body[1] + q.body[1] * 0.55;
    c.repaint(&[q.coat, q.shade], q.dark, |x, y| {
        let (fx, fy) = (x as f32, y as f32);
        if fx > a.head[0] - 1.0 && fy < a.shoulder[1] - 3.0 {
            // Head: left plain apart from the muzzle.
            return false;
        }
        if fy > belly {
            // Legs: bands across.
            return y.rem_euclid(3) == 0 && fy < GROUND - 1.0;
        }
        // Body and neck: stripes leaning with the neck.
        (x + y / 2).rem_euclid(4) == 0
    });
    c.limb([a.nose[0] - 1.0, a.nose[1] - 0.3], [a.nose[0], a.nose[1]], q.snout[1], q.snout[1], q.dark);
    c.disc(a.head[0] - 2.6, a.head[1] - 2.6, 1.0, 1.8, q.coat);
    eye(c, &a, 0.8, -0.6);
}

fn buffalo(c: &mut Canvas, q: &Quad, pose: Pose, frame: usize) {
    let sway = if pose == Pose::Walk { (frame as f32 / 6.0 * TAU).sin() } else { 0.0 };
    let horn = 0xC2B9A6;
    let mut ghost = Canvas::new();
    let a = draw_quad(&mut ghost, q, pose, frame);
    tail(c, &a, 9.0, sway, q.shade, Some(q.dark));
    c.disc(a.shoulder[0] - 3.0, a.body[1] - q.body[1] + 1.0, 5.0, 2.4, q.coat);
    let a = draw_quad(c, q, pose, frame);
    // Heavy horns: a boss across the brow, sweeping down and back up to a point.
    let boss = [a.head[0] - 0.5, a.head[1] - q.head[1] + 0.6];
    c.limb([boss[0] - 1.5, boss[1]], [boss[0] + 1.8, boss[1] + 0.2], 1.3, 1.3, horn);
    c.limb([boss[0] - 1.5, boss[1]], [boss[0] - 5.0, boss[1] + 1.6], 1.2, 0.9, horn);
    c.limb([boss[0] - 5.0, boss[1] + 1.6], [boss[0] - 6.4, boss[1] - 2.6], 0.9, 0.4, horn);
    c.disc(a.head[0] - 3.6, a.head[1] + 1.2, 1.8, 1.0, q.shade);
    c.limb([a.nose[0] - 0.6, a.nose[1]], [a.nose[0] + 0.2, a.nose[1]], 1.7, 1.7, q.dark);
    eye(c, &a, 1.0, -0.4);
}

fn crocodile(c: &mut Canvas, q: &Quad, pose: Pose, frame: usize) {
    let sway = if pose == Pose::Walk { (frame as f32 / 6.0 * TAU).sin() } else { 0.0 };
    let mut ghost = Canvas::new();
    let a = draw_quad(&mut ghost, q, pose, frame);
    // A long tail tapering to a point, swinging as it walks.
    let mid = [a.rump[0] - 5.5, a.rump[1] + 1.5 + sway * 0.8];
    let end = [mid[0] - 6.5, (mid[1] + 1.5 - sway * 1.6).min(GROUND - 0.5)];
    c.limb([a.rump[0] + 3.0, a.rump[1] + 0.5], mid, 3.4, 2.0, q.coat);
    c.limb(mid, end, 2.0, 0.5, q.coat);
    let a = draw_quad(c, q, pose, frame);
    // Eye bump on top of the head, and nostril bump at the end of the snout.
    c.disc(a.head[0] + 0.5, a.head[1] - q.head[1] + 0.2, 1.6, 1.3, q.coat);
    c.disc(a.nose[0] - 0.2, a.nose[1] - 1.4, 1.2, 0.9, q.coat);
    // Scutes along the back and tail.
    let back = a.body[1] - q.body[1];
    for i in 0..8 {
        c.dot(a.body[0] - 9.0 + i as f32 * 2.6, back - 0.4, q.dark);
    }
    for i in 0..4 {
        c.dot(mid[0] + 5.0 - i as f32 * 3.0, mid[1] - 2.6 + i as f32 * 0.3, q.dark);
    }
    // Teeth along the jaw line.
    let jaw = a.head[1] + 1.4;
    for i in 0..5 {
        c.dot(a.head[0] + 2.5 + i as f32 * 2.0, jaw + 0.6, WHITE);
    }
    c.limb([a.head[0] + 1.0, jaw], [a.nose[0] + 0.5, jaw + (a.nose[1] - a.head[1]) * 0.5], 0.3, 0.3, q.dark);
    let _ = a.look;
    eye(c, &a, 0.6, -q.head[1] + 0.4);
}

/// The fish eagle is the one totem that is not four-legged, so it is drawn on its own.
fn fish_eagle(c: &mut Canvas, pose: Pose, frame: usize) {
    let (brown, wing, yellow, dark) = (0x7A3B1E, 0x2B2422, 0xF2C230, 0x1A1614);
    let asleep = pose == Pose::Sleep;
    let phase = frame as f32 / pose.frames() as f32;
    let breath = if frame % 2 == 1 && pose != Pose::Walk { 1.0 } else { 0.0 };
    let hop = if pose == Pose::Walk { (phase * TAU * 2.0).sin().max(0.0) * 2.0 } else { 0.0 };
    let leg_len = if asleep { 1.5 } else { 6.0 };
    let (cx, cy) = (30.0, GROUND - leg_len - 9.0 - hop);

    // Tail feathers, then legs, then the body over them.
    c.limb([cx - 7.0, cy + 4.0], [cx - 13.0, cy + 8.0], 2.4, 1.6, WHITE);
    if !asleep {
        for (x, offset) in [(cx - 1.5, 0.0), (cx + 2.0, 0.5)] {
            let swing = if pose == Pose::Walk { (TAU * (phase + offset)).sin() * 2.0 } else { 0.0 };
            let foot = [x + swing, GROUND - hop * if offset == 0.0 { 1.0 } else { 0.4 }];
            c.limb([x, cy + 7.0], foot, 0.7, 0.6, yellow);
            c.limb([foot[0] - 0.5, foot[1]], [foot[0] + 2.0, foot[1]], 0.6, 0.6, yellow);
        }
    }
    c.ellipse(cx, cy + 1.0 - breath * 0.5, 9.0, 8.0 + breath * 0.5, brown, 0x5E2C15, 0.78);
    // White chest and head.
    c.disc(cx + 5.5, cy - 2.5, 4.6, 5.6, WHITE);
    let head = if asleep { [cx + 6.5, cy - 6.0] } else { [cx + 7.0, cy - 9.0 - breath * 0.5] };
    c.disc(head[0], head[1], 3.8, 3.6, WHITE);
    // Folded dark wing across the back.
    c.ellipse(cx - 2.5, cy + 1.5, 7.0, 5.4, wing, dark, 0.7);
    c.limb([cx - 6.0, cy + 4.0], [cx - 11.0, cy + 7.0], 2.0, 0.8, wing);
    // Hooked beak.
    c.limb([head[0] + 3.0, head[1] + 0.3], [head[0] + 6.2, head[1] + 0.8], 1.3, 1.0, yellow);
    c.dot(head[0] + 6.6, head[1] + 2.0, dark);
    c.dot(head[0] + 6.0, head[1] + 2.0, yellow);
    if asleep {
        c.dot(head[0] + 0.8, head[1] - 0.2, EYE);
        c.dot(head[0] + 1.8, head[1] - 0.2, EYE);
    } else {
        c.dot(head[0] + 1.4, head[1] - 0.8, EYE);
        c.dot(head[0] + 0.6, head[1] - 1.8, dark);
        c.dot(head[0] + 1.6, head[1] - 1.8, dark);
    }
}

/// One frame of a pet as `W`×`H` RGBA, straight alpha. `facing_left` mirrors it.
pub fn render(id: &str, pose: Pose, frame: usize, facing_left: bool) -> Vec<u8> {
    let frame = frame % pose.frames();
    let mut c = Canvas::new();
    let mut dark = 0x1A1614;
    if id == "hungwe" {
        fish_eagle(&mut c, pose, frame);
    } else {
        let q = quad_of(id);
        match id {
            "shumba" => lion(&mut c, &q, pose, frame),
            "nzou" => elephant(&mut c, &q, pose, frame),
            "soko" => monkey(&mut c, &q, pose, frame),
            "mbizi" => zebra(&mut c, &q, pose, frame),
            "nyati" => buffalo(&mut c, &q, pose, frame),
            "ngwena" => crocodile(&mut c, &q, pose, frame),
            _ => eland(&mut c, &q, pose, frame),
        }
        dark = q.dark;
    }
    // Nothing hangs below the ground line: a pet walks along the bottom edge of the screen.
    for y in GROUND as usize + 1..H {
        for x in 0..W {
            c.px[y * W + x] = 0;
        }
    }
    c.outline(dark);
    if pose == Pose::Sleep {
        // A small "z" drifting up from the sleeper; it alternates between two places.
        let (x, y) = if frame == 0 { (50, 18) } else { (52, 14) };
        for (dx, dy) in [(0, 0), (1, 0), (2, 0), (1, 1), (0, 2), (1, 2), (2, 2)] {
            c.set(x + dx, y + dy, 0xBFD8FF);
        }
    }
    c.rgba(facing_left)
}

/// Encodes RGBA pixels as a PNG file, enlarged `scale` times with hard pixel edges. The image
/// data is stored uncompressed: sprites are tiny, and this needs no library.
pub fn png(rgba: &[u8], width: usize, height: usize, scale: usize) -> Vec<u8> {
    let scale = scale.max(1);
    let (w, h) = (width * scale, height * scale);
    let mut raw = Vec::with_capacity(h * (w * 4 + 1));
    for y in 0..h {
        raw.push(0); // no row filter
        let row = &rgba[(y / scale) * width * 4..][..width * 4];
        for x in 0..w {
            raw.extend_from_slice(&row[(x / scale) * 4..][..4]);
        }
    }
    // zlib wrapper around stored deflate blocks, then its Adler-32 checksum.
    let mut data = vec![0x78, 0x01];
    let mut blocks = raw.chunks(65_535).peekable();
    while let Some(block) = blocks.next() {
        data.push(u8::from(blocks.peek().is_none()));
        data.extend((block.len() as u16).to_le_bytes());
        data.extend((!(block.len() as u16)).to_le_bytes());
        data.extend_from_slice(block);
    }
    let (mut a, mut b) = (1u32, 0u32);
    for byte in &raw {
        a = (a + u32::from(*byte)) % 65_521;
        b = (b + a) % 65_521;
    }
    data.extend(((b << 16) | a).to_be_bytes());

    fn crc(bytes: &[u8]) -> u32 {
        let mut crc = !0u32;
        for byte in bytes {
            crc ^= u32::from(*byte);
            for _ in 0..8 {
                crc = if crc & 1 == 1 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
            }
        }
        !crc
    }
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut chunk = |kind: &[u8; 4], body: &[u8]| {
        out.extend((body.len() as u32).to_be_bytes());
        let mut tagged = kind.to_vec();
        tagged.extend_from_slice(body);
        out.extend_from_slice(&tagged);
        out.extend(crc(&tagged).to_be_bytes());
    };
    let mut header = Vec::new();
    header.extend((w as u32).to_be_bytes());
    header.extend((h as u32).to_be_bytes());
    header.extend([8, 6, 0, 0, 0]); // 8 bits a channel, RGBA
    chunk(b"IHDR", &header);
    chunk(b"IDAT", &data);
    chunk(b"IEND", &[]);
    out
}

/// Writes every pet in every pose and frame to `dir` as PNG files named
/// `{id}-{pose}-{frame}.png`, facing right, on a transparent background.
pub fn export(dir: &std::path::Path, scale: usize) -> std::io::Result<usize> {
    std::fs::create_dir_all(dir)?;
    let mut written = 0;
    for totem in crate::totems::TOTEMS {
        for (pose, name) in [(Pose::Stand, "stand"), (Pose::Walk, "walk"), (Pose::Sleep, "sleep")] {
            for frame in 0..pose.frames() {
                std::fs::write(dir.join(format!("{}-{name}-{frame}.png", totem.id)), png(&render(totem.id, pose, frame, false), W, H, scale))?;
                written += 1;
            }
        }
    }
    Ok(written)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::totems::TOTEMS;

    fn opaque(rgba: &[u8]) -> usize {
        rgba.chunks(4).filter(|p| p[3] != 0).count()
    }

    #[test]
    fn every_totem_draws_every_frame_inside_the_canvas() {
        for totem in TOTEMS {
            for pose in [Pose::Stand, Pose::Walk, Pose::Sleep] {
                for frame in 0..pose.frames() {
                    let rgba = render(totem.id, pose, frame, false);
                    assert_eq!(rgba.len(), W * H * 4);
                    assert!(opaque(&rgba) > 150, "{} {pose:?} {frame} is nearly empty", totem.id);
                    // Nothing touches the canvas edge, so nothing was clipped.
                    for y in 0..H {
                        for x in 0..W {
                            if rgba[(y * W + x) * 4 + 3] != 0 {
                                assert!(x > 0 && x < W - 1 && y > 0 && y < H - 1, "{} {pose:?} {frame} is clipped at {x},{y}", totem.id);
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn walking_moves_the_legs_and_facing_mirrors() {
        for totem in TOTEMS {
            assert_ne!(render(totem.id, Pose::Walk, 0, false), render(totem.id, Pose::Walk, 2, false), "{} does not step", totem.id);
            let right = render(totem.id, Pose::Stand, 0, false);
            let left = render(totem.id, Pose::Stand, 0, true);
            assert_eq!(&right[..4], &left[(W - 1) * 4..W * 4]);
            assert_ne!(right, left);
        }
    }

    #[test]
    fn feet_stand_on_the_ground_line() {
        for totem in TOTEMS {
            let rgba = render(totem.id, Pose::Stand, 0, false);
            let lowest = (0..H).rev().find(|y| (0..W).any(|x| rgba[(y * W + x) * 4 + 3] != 0)).unwrap();
            assert!((GROUND as usize - 1..=GROUND as usize + 1).contains(&lowest), "{} stands at row {lowest}", totem.id);
        }
    }
}
