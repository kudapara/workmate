//! The interface's icons: one small set, drawn on a 16-point grid with a 1.5-point round stroke,
//! in whatever colour their element has. Pixels belong to the animals only; these stay smooth.

use rune::{Beat, Icon};

macro_rules! stroked {
    ($name:ident, $id:literal, $body:literal) => {
        pub static $name: Icon = Icon {
            name: $id,
            view: 16.0,
            body: concat!(r#"<g fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round">"#, $body, "</g>"),
        };
    };
}

// States.
stroked!(SHIELD, "wm-shield", r#"<path d="M8 1.75 13 3.6v4.1c0 3-2 5.3-5 6.55-3-1.25-5-3.55-5-6.55V3.6L8 1.75Z"/>"#);
stroked!(CLOCK, "wm-clock", r#"<circle cx="8" cy="8" r="6"/><path d="M8 4.75V8l2.25 1.5"/>"#);
stroked!(CHECK, "wm-check", r#"<path d="M3.25 8.5 6.5 11.5l6.25-7"/>"#);
stroked!(MOON, "wm-moon", r#"<path d="M13.25 9.6A5.6 5.6 0 0 1 6.4 2.75a5.6 5.6 0 1 0 6.85 6.85Z"/>"#);
stroked!(WARNING, "wm-warning", r#"<path d="M8 2.25 14.25 13H1.75L8 2.25Z"/><path d="M8 6.5v3"/><path d="M8 11.4v.1"/>"#);
// Three quarters of a ring; turned by `SPIN`.
stroked!(SPINNER, "wm-spinner", r#"<path d="M8 2a6 6 0 1 1-6 6"/>"#);

// The input.
stroked!(SLASH, "wm-slash", r#"<rect x="2" y="2" width="12" height="12" rx="3.5"/><path d="M9.5 5 6.5 11"/>"#);
stroked!(MIC, "wm-mic", r#"<rect x="6" y="1.75" width="4" height="7.5" rx="2"/><path d="M3.5 7.75a4.5 4.5 0 0 0 9 0"/><path d="M8 12.25v2"/>"#);
stroked!(SEND, "wm-send", r#"<path d="M8 13V3.25"/><path d="M3.75 7.25 8 3l4.25 4.25"/>"#);
pub static STOP: Icon = Icon { name: "wm-stop", view: 16.0, body: r#"<rect x="4.25" y="4.25" width="7.5" height="7.5" rx="1.75" fill="currentColor"/>"# };

// Small moves.
stroked!(CHEVRON_RIGHT, "wm-chevron-right", r#"<path d="M6 3.5 10.5 8 6 12.5"/>"#);
stroked!(CHEVRON_DOWN, "wm-chevron-down", r#"<path d="M3.5 6 8 10.5 12.5 6"/>"#);
stroked!(CHEVRON_LEFT, "wm-chevron-left", r#"<path d="M10 3.5 5.5 8 10 12.5"/>"#);
stroked!(CLOSE, "wm-close", r#"<path d="M4 4l8 8"/><path d="M12 4l-8 8"/>"#);
stroked!(PLUS, "wm-plus", r#"<path d="M8 3.25v9.5"/><path d="M3.25 8h9.5"/>"#);
stroked!(MINUS, "wm-minus", r#"<path d="M3.25 8h9.5"/>"#);
stroked!(SEARCH, "wm-search", r#"<circle cx="7" cy="7" r="4.5"/><path d="M10.5 10.5 13.75 13.75"/>"#);
stroked!(GRIP, "wm-grip", r#"<path d="M13 7 7 13"/><path d="M13 11l-2 2"/>"#);

// Places in the console.
stroked!(CHAT, "wm-chat", r#"<path d="M2.25 4.5a2 2 0 0 1 2-2h7.5a2 2 0 0 1 2 2v4.75a2 2 0 0 1-2 2H7l-3.25 2.5v-2.5a2 2 0 0 1-1.5-2V4.5Z"/>"#);
stroked!(ACTIVITY, "wm-activity", r#"<path d="M1.75 8.5h2.75l2-5 3 9 2-4h2.75"/>"#);
stroked!(JOURNAL, "wm-journal", r#"<path d="M3.25 2.25h8a1.5 1.5 0 0 1 1.5 1.5v10H4.75a1.5 1.5 0 0 1-1.5-1.5v-10Z"/><path d="M6 5.5h4"/><path d="M6 8.25h4"/>"#);
stroked!(CONVERSATIONS, "wm-conversations", r#"<path d="M2 8a6 6 0 1 0 1.9-4.4"/><path d="M2 2.5v3h3"/><path d="M8 5v3.25l2 1.25"/>"#);
stroked!(SPACES, "wm-spaces", r#"<rect x="2.25" y="2.25" width="4.75" height="4.75" rx="1.25"/><rect x="9" y="2.25" width="4.75" height="4.75" rx="1.25"/><rect x="2.25" y="9" width="4.75" height="4.75" rx="1.25"/><rect x="9" y="9" width="4.75" height="4.75" rx="1.25"/>"#);
stroked!(SKILLS, "wm-skills", r#"<path d="M8 1.75 9.6 6.4l4.65 1.6-4.65 1.6L8 14.25 6.4 9.6 1.75 8 6.4 6.4 8 1.75Z"/>"#);
stroked!(SETTINGS, "wm-settings", r#"<path d="M2 4.75h7"/><path d="M12.5 4.75H14"/><circle cx="10.75" cy="4.75" r="1.75"/><path d="M2 11.25h1.5"/><path d="M7 11.25h7"/><circle cx="5.25" cy="11.25" r="1.75"/>"#);
stroked!(CONSOLE, "wm-console", r#"<rect x="1.75" y="2.75" width="12.5" height="10.5" rx="2.25"/><path d="M6 2.75v10.5"/>"#);
stroked!(WORKER, "wm-worker", r#"<circle cx="8" cy="5.25" r="2.75"/><path d="M2.75 13.75a5.25 5.25 0 0 1 10.5 0"/>"#);

/// One turn of [`SPINNER`] a second, at an even pace.
pub static SPIN: [Beat; 2] = [Beat::new(0.0), Beat::new(1.0).rotate(std::f32::consts::TAU)];

/// The breathing of the glow under the pet while it waits or thinks: a 1.4 second loop. A sequence and
/// not an opacity loop: an opacity loop redraws at the display's full rate whatever `fps` it is given.
pub static BREATHE: [Beat; 3] = [Beat::new(0.0), Beat::new(0.7).opacity(0.45), Beat::new(1.4)];
