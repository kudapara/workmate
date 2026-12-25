//! The look: a dark glass heads-up display lit in one accent colour that follows the pet's mood.

use rune::tok::TextStyle;
use rune::{Color, El, Shape, col, el, text};
use workmate_core::session::Mood;

pub const CYAN: u32 = 0x4DE8FF;
pub const AMBER: u32 = 0xFFB547;
pub const VIOLET: u32 = 0xB79BFF;
pub const RED: u32 = 0xFF5D73;
pub const GREEN: u32 = 0x62FFB4;
pub const SLATE: u32 = 0x6F93A8;

pub fn c(rgb: u32) -> Color {
    Color::srgb(rgb)
}

/// Body text on glass.
pub fn ink() -> Color {
    c(0xDDF6FF)
}

/// Secondary text.
pub fn dim() -> Color {
    c(0x7FA6BA)
}

/// What the user said, and other text that is read less than the replies.
pub fn quiet() -> Color {
    c(0xA9C6D6)
}

/// The glass itself.
pub fn glass() -> Color {
    c(0x050D16).alpha(0.9)
}

/// The accent colour for a mood.
pub fn accent(mood: Mood) -> Color {
    c(match mood {
        Mood::Calm => CYAN,
        Mood::Focused => AMBER,
        Mood::Thinking => VIOLET,
        Mood::Alert => RED,
        Mood::Happy => GREEN,
        Mood::Sleeping => SLATE,
    })
}

/// Parses a `#rrggbb` (or `rrggbb`) colour from a space's persona, if valid.
pub fn parse_hex(hex: &str) -> Option<Color> {
    let h = hex.trim().trim_start_matches('#');
    (h.len() == 6).then(|| u32::from_str_radix(h, 16).ok()).flatten().map(c)
}

/// The accent for a mood, with the current space's own colour taking over the everyday moods.
/// Alert and Sleeping keep their system colours so warnings and rest still read at a glance.
pub fn accent_for(mood: Mood, custom: Option<Color>) -> Color {
    match (mood, custom) {
        (Mood::Alert | Mood::Sleeping, _) => accent(mood),
        (_, Some(color)) => color,
        (_, None) => accent(mood),
    }
}

pub const fn mono(size: f32, weight: f32) -> TextStyle {
    TextStyle::new(size, weight).mono()
}

/// Small spaced-out capitals for labels, readouts and buttons.
pub const LABEL: TextStyle = mono(10.0, 600.0).tracking(1.4);
pub const READOUT: TextStyle = mono(11.0, 500.0).tracking(0.6);
pub const BODY: TextStyle = TextStyle::new(13.0, 400.0);
/// Headings inside a reply.
pub const STRONG: TextStyle = TextStyle::new(13.0, 650.0);
/// The sentence that heads an entry of the work log, and the headings between its days.
pub const HEADLINE: TextStyle = TextStyle::new(14.0, 500.0);
pub const HEADING: TextStyle = TextStyle::new(16.0, 650.0);
pub const CODE: TextStyle = mono(12.0, 400.0);
pub const CLOCK: TextStyle = mono(22.0, 500.0).tracking(1.0);
pub const TITLE: TextStyle = mono(13.0, 600.0).tracking(2.4);

pub fn label(s: impl Into<String>, color: Color) -> El {
    text(s.into().to_uppercase()).font(LABEL).color(color)
}

/// Corner brackets drawn just inside an element `w` × `h`, the HUD's signature framing.
fn brackets(w: f32, h: f32, color: Color) -> Shape {
    const ARM: f32 = 10.0;
    const INSET: f32 = 0.75;
    let (l, t, r, b) = (INSET, INSET, w - INSET, h - INSET);
    Shape::new()
        .stroke(vec![[l, t + ARM], [l, t], [l + ARM, t]], 1.5, color)
        .stroke(vec![[r - ARM, t], [r, t], [r, t + ARM]], 1.5, color)
        .stroke(vec![[r, b - ARM], [r, b], [r - ARM, b]], 1.5, color)
        .stroke(vec![[l + ARM, b], [l, b], [l, b - ARM]], 1.5, color)
        .view_box(w, h)
}

/// A glass panel: dark translucent fill, hairline border, glow and corner brackets in `accent`.
/// Children stack top to bottom.
pub fn panel(accent: Color) -> El {
    col().fill(glass())
        .radius(3.0)
        .border(1.0, accent.alpha(0.28))
        .shadow(0.0, 22.0, accent.alpha(0.16))
        .child(el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).inert().shape(brackets(100.0, 100.0, accent.alpha(0.9))))
}

/// A hairline rule that fades out to the right.
pub fn rule(accent: Color) -> El {
    el().w_full().h(1.0).linear_gradient(std::f32::consts::FRAC_PI_2, [(0.0, accent.alpha(0.55)), (1.0, accent.alpha(0.0))])
}

/// A rectangular HUD button.
pub fn button(key: impl Into<String>, caption: &str, color: Color) -> El {
    el().key(key.into())
        .role("button")
        .label(caption.to_owned())
        .focusable(true)
        .h(26.0)
        .px(12.0)
        .center()
        .radius(2.0)
        .fill(color.alpha(0.1))
        .hover_fill(color.alpha(0.24))
        .border(1.0, color.alpha(0.6))
        .press_scale(0.97)
        .child(label(caption, color))
}
