//! The look: a quiet, clear interface around one living thing. Neutral surfaces in a light and a
//! dark theme, plain type, and a single accent colour that follows the pet's mood. The pet is the
//! only loud element; nothing here competes with it. `DESIGN.md` at the root of the repository is
//! the reference for every value in this file.

use std::cell::Cell;

use rune::tok::TextStyle;
use rune::{Color, El, Icon, Spring, SpringPair, Transition, col, el, icon, row, text};
use workmate_core::session::Mood;

use crate::icons;

thread_local! {
    /// Whether the view being built is in the dark theme. Set at the top of every view.
    static DARK: Cell<bool> = const { Cell::new(true) };
}

/// Chooses the theme for the view being built: what the person picked under Appearance, or the
/// system's when they left it alone.
pub fn set_theme(appearance: &str, system_dark: bool) {
    DARK.set(match appearance {
        "light" => false,
        "dark" => true,
        _ => system_dark,
    });
}

pub fn dark() -> bool {
    DARK.get()
}

pub fn c(rgb: u32) -> Color {
    Color::srgb(rgb)
}

fn pick(light: u32, dark_rgb: u32) -> Color {
    c(if dark() { dark_rgb } else { light })
}

fn veil(light: f32, dark_alpha: f32) -> Color {
    if dark() { c(0xFFFFFF).alpha(dark_alpha) } else { c(0x000000).alpha(light) }
}

// Surfaces.

/// Main text.
pub fn ink() -> Color {
    pick(0x1D1D1F, 0xF5F5F7)
}

/// Secondary text.
pub fn sub() -> Color {
    pick(0x5C5C63, 0xADADB5)
}

/// Hairlines, used only between the rows of a list.
pub fn line() -> Color {
    veil(0.10, 0.12)
}

/// Quiet controls and hover.
pub fn fill() -> Color {
    veil(0.05, 0.08)
}

/// Neutral buttons and selected rows.
pub fn fill_strong() -> Color {
    veil(0.09, 0.14)
}

/// The console's background: solid, for reading.
pub fn window() -> Color {
    pick(0xFFFFFF, 0x1E1E21)
}

/// Lists, cards and the console's sidebar.
pub fn card() -> Color {
    pick(0xF6F6F8, 0x29292D)
}

/// Panels that float over the desktop. The direction asks for 82% and 80%; over the brightest
/// and darkest wallpaper that leaves secondary text short of 4.5:1, so they are a little denser.
pub fn glass() -> Color {
    if dark() { c(0x242429).alpha(0.9) } else { c(0xFAFAFC).alpha(0.88) }
}

/// Text on a filled button.
pub fn on_solid() -> Color {
    c(0xFFFFFF)
}

/// A sticky note: paper in both themes, so it reads as something put on the desktop.
pub fn paper() -> Color {
    pick(0xFFF3B0, 0xEBDD95)
}

pub fn paper_ink() -> Color {
    c(0x2E2700)
}

// Accents.

/// One accent: `tint` for text and icons, `solid` behind white text.
#[derive(Clone, Copy)]
pub struct Accent {
    pub tint: Color,
    pub solid: Color,
}

/// (tint in light, tint in dark, fill) for a mood.
const fn mood_rgb(mood: Mood) -> (u32, u32, u32) {
    match mood {
        Mood::Calm => (0x0068A8, 0x74C7FF, 0x0071B2),
        Mood::Thinking => (0x7139C9, 0xC9ABFF, 0x7A44CF),
        Mood::Alert => (0xC4232C, 0xFF8A84, 0xD0282F),
        Mood::Focused => (0x9C5300, 0xFFB75E, 0xA95C00),
        Mood::Happy => (0x1B7638, 0x67DD8C, 0x1F8043),
        Mood::Sleeping => (0x55626D, 0xA9B6C1, 0x5B6873),
    }
}

pub fn accent(mood: Mood) -> Accent {
    let (light, dark_rgb, solid) = mood_rgb(mood);
    Accent { tint: pick(light, dark_rgb), solid: c(solid) }
}

/// The icon that says a mood without its colour. Calm has none.
pub fn mood_icon(mood: Mood) -> Option<&'static Icon> {
    match mood {
        Mood::Calm => None,
        Mood::Thinking => Some(&icons::SPINNER),
        Mood::Alert => Some(&icons::SHIELD),
        Mood::Focused => Some(&icons::CLOCK),
        Mood::Happy => Some(&icons::CHECK),
        Mood::Sleeping => Some(&icons::MOON),
    }
}

/// Red: "I need you", or "this removes something". Nothing else is red.
pub fn danger() -> Accent {
    accent(Mood::Alert)
}

/// Green: done, on, allowed.
pub fn good() -> Accent {
    accent(Mood::Happy)
}

/// Yellow, always with a triangle: something is not as it should be.
pub fn warning() -> Color {
    pick(0x7A5B00, 0xF2CE5B)
}

/// The auto-approve pill: (ground, words).
pub fn amber_pill() -> (Color, Color) {
    if dark() { (c(0x4A3610), c(0xFFD899)) } else { (c(0xFFEFCF), c(0x7A4A00)) }
}

/// Parses a `#rrggbb` (or `rrggbb`) colour from a space's persona, if valid.
pub fn parse_hex(hex: &str) -> Option<u32> {
    let h = hex.trim().trim_start_matches('#');
    (h.len() == 6).then(|| u32::from_str_radix(h, 16).ok()).flatten()
}

fn channels(rgb: u32) -> [f32; 3] {
    [(rgb >> 16) & 0xFF, (rgb >> 8) & 0xFF, rgb & 0xFF].map(|v| v as f32 / 255.0)
}

fn luminance(rgb: u32) -> f32 {
    let [r, g, b] = channels(rgb).map(|v| if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) });
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

/// The contrast ratio between two opaque colours, as WCAG counts it.
pub fn contrast(a: u32, b: u32) -> f32 {
    let (la, lb) = (luminance(a), luminance(b));
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

/// `rgb` moved towards black (`towards_white` false) or white until it stands 4.5:1 against
/// `ground`, keeping its hue. A colour that already does is returned as it is.
fn readable(rgb: u32, ground: u32, towards_white: bool) -> u32 {
    let from = channels(rgb);
    let to = if towards_white { 1.0 } else { 0.0 };
    for step in 0..=20 {
        let t = step as f32 / 20.0;
        let mixed = from.map(|v| ((v + (to - v) * t) * 255.0).round() as u32);
        let out = (mixed[0] << 16) | (mixed[1] << 8) | mixed[2];
        if contrast(out, ground) >= 4.5 {
            return out;
        }
    }
    if towards_white { 0xFFFFFF } else { 0x000000 }
}

/// A space's own colour as an accent: its hue, made dark or light enough to read in this theme,
/// and dark enough to carry white text as a fill.
fn custom_accent(rgb: u32) -> Accent {
    let tint = if dark() { readable(rgb, 0x29292D, true) } else { readable(rgb, 0xF6F6F8, false) };
    Accent { tint: c(tint), solid: c(readable(rgb, 0xFFFFFF, false)) }
}

/// The accent for a mood, with the current space's own colour taking over the everyday moods.
/// Waiting and Sleeping ignore it, so they always look the same.
pub fn accent_for(mood: Mood, custom: Option<u32>) -> Accent {
    match (mood, custom) {
        (Mood::Alert | Mood::Sleeping, _) | (_, None) => accent(mood),
        (_, Some(rgb)) => custom_accent(rgb),
    }
}

// Type: the system font, in sentence case, never smaller than 13. Monospace is only for
// commands, file paths and code.

pub const TITLE: TextStyle = TextStyle::new(22.0, 700.0);
pub const HEADING: TextStyle = TextStyle::new(17.0, 700.0);
pub const NAME: TextStyle = TextStyle::new(17.0, 700.0);
pub const INPUT: TextStyle = TextStyle::new(16.0, 400.0);
pub const BODY: TextStyle = TextStyle::new(15.0, 400.0);
pub const STRONG: TextStyle = TextStyle::new(15.0, 600.0);
pub const SMALL: TextStyle = TextStyle::new(13.0, 400.0);
pub const SMALL_STRONG: TextStyle = TextStyle::new(13.0, 500.0);
pub const CODE: TextStyle = TextStyle::new(13.0, 400.0).mono();
/// Clocks, money and counts: fixed-width figures, so they do not jump as they change.
pub const FIGURES: TextStyle = TextStyle::new(13.0, 500.0).features("\"tnum\"");
pub const CLOCK: TextStyle = TextStyle::new(15.0, 600.0).features("\"tnum\"");

// Shape and space. Spacing steps are 4, 8, 12, 16, 24 and 40.

pub const RADIUS_BAR: f32 = 24.0;
pub const RADIUS_CARD: f32 = 16.0;
pub const RADIUS_FIELD: f32 = 10.0;
pub const BUTTON_H: f32 = 36.0;
pub const BUTTON_SMALL_H: f32 = 32.0;
pub const ROW_H: f32 = 48.0;
/// The widest a column of reading text gets in the console.
pub const CONTENT_W: f32 = 720.0;
pub const SIDEBAR_W: f32 = 236.0;

// Motion: quick and slightly springy, and it says where a thing came from.

/// How the quest bar, a bubble or a card appears: from 95% and 8 points lower, in about 320 ms.
pub fn appear() -> Transition {
    Transition::scale(0.95).combined(Transition::offset(0.0, 8.0)).springs(SpringPair::with_exit_ratio(Spring::new(0.32, 0.18), 0.75))
}

/// How a banner or toast arrives: from the side it will leave by.
pub fn slide_in() -> Transition {
    Transition::offset(24.0, 0.0).combined(Transition::opacity()).springs(SpringPair::with_exit_ratio(Spring::new(0.4, 0.12), 0.75))
}

// Components. One vocabulary on every screen: the same button, field and row everywhere.

/// What a button is for, which decides how loud it is. A view has one `Primary`.
#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    /// The one obvious next step: filled in the accent.
    Primary(Accent),
    /// Everything else that is a button: grey.
    Neutral,
    /// The least of them: words alone, grey until the pointer is on them.
    Plain,
    /// It removes something: red words on grey.
    Remove,
}

impl PartialEq for Accent {
    fn eq(&self, _: &Accent) -> bool {
        true
    }
}

fn button_sized(key: String, caption: &str, kind: Kind, height: f32) -> El {
    let (ground, hover, words) = match kind {
        Kind::Primary(accent) => (accent.solid, accent.solid.alpha(0.88), on_solid()),
        Kind::Neutral => (fill_strong(), veil(0.13, 0.2), ink()),
        Kind::Plain => (fill().alpha(0.0), fill(), sub()),
        Kind::Remove => (fill_strong(), veil(0.13, 0.2), danger().tint),
    };
    el().key(key)
        .role("button")
        .label(caption.to_owned())
        .focusable(true)
        .h(height)
        .px(if kind == Kind::Plain { 12.0 } else { 16.0 })
        .center()
        .radius(height / 2.0)
        .fill(ground)
        .hover_fill(hover)
        .press_scale(0.96)
        .focus_ring(2.0, 2.0, ink().alpha(0.55))
        .child(text(caption.to_owned()).font(if matches!(kind, Kind::Primary(_)) { STRONG } else { BODY }).color(words).truncate())
}

/// A button, fully round, 36 high. The caller adds the press.
pub fn button(key: impl Into<String>, caption: &str, kind: Kind) -> El {
    button_sized(key.into(), caption, kind, BUTTON_H)
}

/// A button for inside a row or a card, 32 high.
pub fn small_button(key: impl Into<String>, caption: &str, kind: Kind) -> El {
    button_sized(key.into(), caption, kind, BUTTON_SMALL_H)
}

/// A round button that is an icon alone; `what` is said for it and shown as its tooltip.
pub fn icon_button(key: impl Into<String>, glyph: &'static Icon, what: &str) -> El {
    el().key(key.into())
        .role("button")
        .label(what.to_owned())
        .help(what.to_owned())
        .focusable(true)
        .size(BUTTON_SMALL_H, BUTTON_SMALL_H)
        .center()
        .radius(BUTTON_SMALL_H / 2.0)
        .hover_fill(fill_strong())
        .press_scale(0.96)
        .focus_ring(2.0, 2.0, ink().alpha(0.55))
        .child(icon(glyph, 16.0).color(sub()))
}

/// A choice among a few, round: grey when it is the one chosen.
pub fn chip(key: impl Into<String>, caption: &str, active: bool) -> El {
    el().key(key.into())
        .role("button")
        .label(if active { format!("{caption}, chosen") } else { caption.to_owned() })
        .focusable(true)
        .h(BUTTON_SMALL_H)
        .px(12.0)
        .center()
        .radius(BUTTON_SMALL_H / 2.0)
        .fill(if active { fill_strong() } else { fill().alpha(0.0) })
        .hover_fill(if active { fill_strong() } else { fill() })
        .press_scale(0.96)
        .focus_ring(2.0, 2.0, ink().alpha(0.55))
        .child(text(caption.to_owned()).font(if active { SMALL_STRONG } else { SMALL }).color(if active { ink() } else { sub() }))
}

/// A panel that floats over the desktop: glass, one soft shadow, children top to bottom. Glass
/// is only for these; everything inside a window is solid.
pub fn floating(radius: f32) -> El {
    col().fill(glass())
        .radius(radius)
        .backdrop_blur(36.0)
        .border(1.0, line())
        .box_shadow(rune::Shadow { x: 0.0, y: 12.0, blur: 40.0, spread: 0.0, color: c(0x000000).alpha(if dark() { 0.45 } else { 0.18 }), inset: false })
        .transition(appear())
}

/// A group inside a window: a shared ground, no shadow and no border.
pub fn group() -> El {
    col().w_full().fill(card()).radius(RADIUS_CARD)
}

/// The hairline between two rows of a list.
pub fn hairline() -> El {
    el().w_full().h(1.0).fill(line())
}

/// A small icon and a few words in one colour: how a state is said. Colour never works alone.
pub fn stated(glyph: Option<&'static Icon>, words: impl Into<String>, color: Color, style: TextStyle) -> El {
    let mut all = row().gap(6.0).items_center();
    if let Some(glyph) = glyph {
        let mut mark = icon(glyph, 14.0).color(color);
        if std::ptr::eq(glyph, &icons::SPINNER) {
            mark = mark.sequence(rune::Sequence::new(&icons::SPIN).repeating().fps(30.0));
        }
        all = all.child(mark);
    }
    all.child(text(words.into()).font(style).color(color).truncate().shrink())
}

/// A code box: the exact command or path, on a quiet ground.
pub fn code_box(code: String) -> El {
    el().w_full().px(12.0).py(8.0).radius(RADIUS_FIELD).fill(fill()).child(text(code).font(CODE).color(ink()).wrap().wrap_anywhere().selectable(true).grow(1.0).shrink())
}

/// An empty state: one icon, one sentence, and whatever the caller adds as an example to try.
pub fn empty(glyph: &'static Icon, sentence: &str) -> El {
    col().w_full().py(40.0).gap(12.0).items_center().child(icon(glyph, 28.0).color(sub().alpha(0.7))).child(text(sentence.to_owned()).font(BODY).color(sub()).wrap().align(rune::Align::Center).max_w(420.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every text colour against every ground it is set on, in both themes, at 4.5:1 or better.
    #[test]
    fn text_reads_on_every_ground_in_both_themes() {
        let moods = [Mood::Calm, Mood::Thinking, Mood::Alert, Mood::Focused, Mood::Happy, Mood::Sleeping];
        for (window, card, ink, sub, dark_theme) in [(0xFFFFFF, 0xF6F6F8, 0x1D1D1F, 0x5C5C63, false), (0x1E1E21, 0x29292D, 0xF5F5F7, 0xADADB5, true)] {
            for ground in [window, card] {
                assert!(contrast(ink, ground) >= 4.5 && contrast(sub, ground) >= 4.5, "text on {ground:06X}");
                for mood in moods {
                    let (light, dark_rgb, solid) = mood_rgb(mood);
                    let tint = if dark_theme { dark_rgb } else { light };
                    assert!(contrast(tint, ground) >= 4.5, "{mood:?} tint {tint:06X} on {ground:06X}: {}", contrast(tint, ground));
                    assert!(contrast(0xFFFFFF, solid) >= 4.5, "white on {mood:?} fill");
                }
            }
        }
    }

    /// A space may choose any colour; what is drawn from it still reads.
    #[test]
    fn a_spaces_own_colour_is_made_readable() {
        for rgb in [0xFF8800, 0xFFFF00, 0x000000, 0xFFFFFF, 0x3366FF, 0x00FF66] {
            for dark_theme in [false, true] {
                DARK.set(dark_theme);
                let ground = if dark_theme { 0x29292D } else { 0xF6F6F8 };
                let tint = if dark_theme { readable(rgb, ground, true) } else { readable(rgb, ground, false) };
                assert!(contrast(tint, ground) >= 4.5, "{rgb:06X} in {}", if dark_theme { "dark" } else { "light" });
                assert!(contrast(0xFFFFFF, readable(rgb, 0xFFFFFF, false)) >= 4.5);
            }
        }
    }
}
