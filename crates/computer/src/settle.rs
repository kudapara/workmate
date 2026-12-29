//! Waiting for a window to stop changing, instead of waiting a fixed time.
//!
//! After an action the window used to be given a fixed 700 ms (300 ms inside the operating
//! loop) before it was looked at. That is too long for a button that answers at once and too
//! short for a page that loads, and it says nothing about whether the action did anything.
//!
//! Here the window is watched through small pictures taken a few times a second. It has
//! settled when two looks in a row show nothing new. Two kinds of change do not count: a part
//! of the window that changes on every look for more than half a second is something playing
//! (a video, a spinner, a ticker) and is remembered as such for the next step, and a window
//! that has shown no change at all is given a little longer to react before "nothing happened"
//! is believed. A hard limit ends every wait.
//!
//! The pictures are only pixels, compared in a coarse grid, so this is the same code on every
//! desktop the driver runs on.

use std::time::{Duration, Instant};

use base64::Engine;

/// The window is compared in a grid of this many cells each way.
pub const GRID: usize = 24;
/// A pixel has changed when its brightness moved by more than this (JPEG noise is a few levels).
const PIXEL: i16 = 16;
/// A cell has changed when at least this many of its pixels have.
const PIXELS: u32 = 2;
/// A cell that changed on this many looks in a row is something playing, not the app reacting.
const PLAYING: u8 = 7;
/// The longest side of the small pictures asked for.
pub const SMALL_SIDE: u32 = 384;

/// A small picture of a window, as brightness only.
#[derive(Clone, Debug, PartialEq)]
pub struct Frame {
    pub width: u32,
    pub height: u32,
    luma: Vec<u8>,
}

impl Frame {
    pub fn decode(base64: &str) -> Result<Frame, String> {
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(base64)
            .map_err(|e| format!("the picture is not valid base64: {e}"))?;
        let picture = image::load_from_memory(&bytes)
            .map_err(|e| format!("the picture could not be read: {e}"))?
            .to_luma8();
        Ok(Frame {
            width: picture.width(),
            height: picture.height(),
            luma: picture.into_raw(),
        })
    }

    pub fn from_luma(width: u32, height: u32, luma: Vec<u8>) -> Frame {
        assert_eq!(luma.len(), (width * height) as usize);
        Frame {
            width,
            height,
            luma,
        }
    }

    /// Which cells of the grid differ between the two pictures. `None` when they are not the
    /// same size: the window was resized, which is a change everywhere.
    pub fn changed(&self, other: &Frame) -> Option<Vec<bool>> {
        if (self.width, self.height) != (other.width, other.height)
            || self.width == 0
            || self.height == 0
        {
            return None;
        }
        let mut counts = vec![0u32; GRID * GRID];
        let (w, h) = (self.width as usize, self.height as usize);
        for y in 0..h {
            let row = y * GRID / h * GRID;
            for x in 0..w {
                let at = y * w + x;
                if (i16::from(self.luma[at]) - i16::from(other.luma[at])).abs() > PIXEL {
                    counts[row + x * GRID / w] += 1;
                }
            }
        }
        Some(counts.into_iter().map(|count| count >= PIXELS).collect())
    }
}

/// How patiently a window is watched.
#[derive(Clone, Copy, Debug)]
pub struct Pace {
    /// Between two looks.
    pub every: Duration,
    /// How long a window that has shown no change is given to react.
    pub react: Duration,
    /// No wait is longer than this.
    pub limit: Duration,
    /// Looks in a row with nothing new that make a window settled.
    pub still: u32,
}

impl Default for Pace {
    fn default() -> Pace {
        Pace {
            every: Duration::from_millis(80),
            react: Duration::from_millis(600),
            limit: Duration::from_secs(3),
            still: 2,
        }
    }
}

/// The parts of one window known to be playing, kept from step to step.
#[derive(Clone, Debug, Default)]
pub struct Playing {
    size: (u32, u32),
    streak: Vec<u8>,
}

impl Playing {
    fn sized(&mut self, frame: &Frame) {
        if self.size != (frame.width, frame.height) || self.streak.len() != GRID * GRID {
            self.size = (frame.width, frame.height);
            self.streak = vec![0; GRID * GRID];
        }
    }

    /// Takes in one comparison and says whether it showed anything new: a change outside the
    /// parts that are playing.
    fn news(&mut self, changed: &[bool]) -> bool {
        let mut new = false;
        for (streak, changed) in self.streak.iter_mut().zip(changed) {
            if *changed {
                new |= *streak < PLAYING;
                *streak = streak.saturating_add(1).min(PLAYING);
            } else if *streak < PLAYING {
                *streak = 0;
            }
            // A cell known to be playing stays so: between two frames of a video it may well
            // look still for one look.
        }
        new
    }
}

/// What watching a window after an action found.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Settled {
    pub waited: Duration,
    /// Something in the window changed since before the action, other than what was playing.
    pub changed: bool,
    /// The limit ran out while the window was still changing.
    pub still_changing: bool,
    pub looks: u32,
}

/// Watches a window until it stops changing. `before` is how it looked before the action;
/// `look` takes a small picture now. Returns `Err` only when the window cannot be looked at.
pub fn settle(
    before: &Frame,
    look: &mut dyn FnMut() -> Result<Frame, String>,
    playing: &mut Playing,
    pace: Pace,
    stop: &dyn Fn() -> bool,
) -> Result<Settled, String> {
    let started = Instant::now();
    playing.sized(before);
    let mut last = before.clone();
    let (mut changed, mut still, mut looks) = (false, 0u32, 0u32);
    loop {
        std::thread::sleep(pace.every);
        let frame = look()?;
        looks += 1;
        playing.sized(&frame);
        let new = match last.changed(&frame) {
            Some(cells) => playing.news(&cells),
            None => true,
        };
        if new {
            (changed, still) = (true, 0);
        } else {
            still += 1;
        }
        last = frame;
        let waited = started.elapsed();
        if still >= pace.still && (changed || waited >= pace.react) {
            return Ok(Settled {
                waited,
                changed,
                still_changing: false,
                looks,
            });
        }
        if waited >= pace.limit || stop() {
            return Ok(Settled {
                waited,
                changed,
                still_changing: still < pace.still,
                looks,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flat(level: u8) -> Frame {
        Frame::from_luma(96, 48, vec![level; 96 * 48])
    }

    /// A flat picture with one bright block whose left edge is at `x`.
    fn block(x: u32) -> Frame {
        let mut luma = vec![20u8; 96 * 48];
        for y in 8..16 {
            for dx in 0..8 {
                luma[(y * 96 + x + dx) as usize] = 220;
            }
        }
        Frame::from_luma(96, 48, luma)
    }

    fn quick() -> Pace {
        Pace {
            every: Duration::from_millis(2),
            react: Duration::from_millis(30),
            limit: Duration::from_millis(400),
            still: 2,
        }
    }

    #[test]
    fn pictures_are_compared_cell_by_cell_and_noise_is_not_a_change() {
        assert_eq!(
            flat(20)
                .changed(&flat(28))
                .unwrap()
                .iter()
                .filter(|c| **c)
                .count(),
            0,
            "a few levels of brightness is noise"
        );
        let cells = block(8).changed(&flat(20)).unwrap();
        assert!(
            cells.iter().any(|c| *c) && cells.iter().filter(|c| **c).count() <= 12,
            "only the cells under the block"
        );
        assert_eq!(
            flat(20).changed(&Frame::from_luma(10, 10, vec![20; 100])),
            None,
            "another size is a resized window"
        );
    }

    #[test]
    fn a_window_that_reacts_at_once_is_settled_long_before_the_old_fixed_wait() {
        let mut frames = vec![block(40), block(40), block(40)].into_iter();
        let settled = settle(
            &flat(20),
            &mut || Ok(frames.next().unwrap_or(block(40))),
            &mut Playing::default(),
            Pace::default(),
            &|| false,
        )
        .unwrap();
        assert!(settled.changed && !settled.still_changing);
        assert!(
            settled.waited < Duration::from_millis(500),
            "{:?}",
            settled.waited
        );
    }

    #[test]
    fn a_window_that_shows_nothing_is_given_time_to_react_and_then_said_to_be_unchanged() {
        let pace = quick();
        let settled = settle(
            &flat(20),
            &mut || Ok(flat(20)),
            &mut Playing::default(),
            pace,
            &|| false,
        )
        .unwrap();
        assert!(!settled.changed && !settled.still_changing && settled.waited >= pace.react);
    }

    #[test]
    fn a_slow_reaction_inside_that_time_is_still_seen() {
        let started = Instant::now();
        let settled = settle(
            &flat(20),
            &mut || {
                Ok(if started.elapsed() > Duration::from_millis(15) {
                    block(8)
                } else {
                    flat(20)
                })
            },
            &mut Playing::default(),
            quick(),
            &|| false,
        )
        .unwrap();
        assert!(settled.changed && !settled.still_changing);
    }

    #[test]
    fn something_playing_does_not_keep_the_wait_going_and_is_remembered() {
        let mut playing = Playing::default();
        let mut at = 0u32;
        let mut look = || {
            at += 1;
            Ok(block(8 + (at % 2) * 4))
        };
        let first = settle(&block(8), &mut look, &mut playing, quick(), &|| false).unwrap();
        assert!(!first.still_changing, "the wait ended by itself: {first:?}");
        // Known to be playing now: the next step does not wait for it again, and it is not
        // taken for the action having done something.
        let second = settle(&block(8), &mut look, &mut playing, quick(), &|| false).unwrap();
        assert!(
            !second.changed && !second.still_changing,
            "{second:?} after {first:?}"
        );
    }

    #[test]
    fn a_window_that_never_stops_changing_ends_at_the_limit_and_says_so() {
        let mut at = 0u32;
        // Something new in another place on every look: a page still loading.
        let mut look = || {
            at += 1;
            Ok(block((at * 8) % 80))
        };
        let pace = Pace {
            limit: Duration::from_millis(60),
            ..quick()
        };
        let settled = settle(&flat(20), &mut look, &mut Playing::default(), pace, &|| {
            false
        })
        .unwrap();
        assert!(settled.changed && settled.still_changing && settled.waited >= pace.limit);
    }
}
