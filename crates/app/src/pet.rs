//! The pet on screen: frames of pixel art from `sprite`, shown crisp at a whole-number scale.

use rune::{El, el};

/// One frame of the pixel-art pet, `scale` points per art pixel. Frames are drawn once and kept.
pub fn sprite(id: &str, pose: crate::sprite::Pose, frame: usize, facing_left: bool, scale: f32) -> El {
    use crate::sprite::{H, W, render};
    use std::cell::RefCell;
    use std::collections::HashMap;
    type Key = (String, crate::sprite::Pose, usize, bool);
    thread_local! {
        static FRAMES: RefCell<HashMap<Key, rune::Pixels>> = RefCell::new(HashMap::new());
    }
    let frame = frame % pose.frames();
    let pixels = FRAMES.with(|frames| {
        frames
            .borrow_mut()
            .entry((id.to_owned(), pose, frame, facing_left))
            .or_insert_with(|| rune::Pixels::from_rgba(W as u32, H as u32, render(id, pose, frame, facing_left)))
            .clone()
    });
    el().size(W as f32 * scale, H as f32 * scale).pixels(&pixels).image_filter(rune::ImageFilter::Nearest).inert()
}
