//! Meetings: the parts of listening to a call that need no microphone and no model.
//!
//! Workmate does not join a call as a participant. It sits on this computer and hears both
//! sides: the microphone is the user ("Me") and the computer's own sound is everyone else
//! ("Them"). Each side is cut into utterances at its pauses, turned into text on this machine by
//! Whisper, and kept as one timeline. No audio is saved, only the words.
//!
//! Here: noticing that a call has started ([`Detector`]), cutting a stream of sound into
//! utterances ([`Chunker`]), and the transcript itself ([`Transcript`]).

use crate::voice::RATE;

/// Whose words a line holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Speaker {
    /// The microphone: the user.
    Me,
    /// The computer's sound: everyone else on the call, mixed together.
    Them,
}

impl Speaker {
    pub fn label(self) -> &'static str {
        match self {
            Speaker::Me => "Me",
            Speaker::Them => "Them",
        }
    }
}

/// What the user asked about meetings.
#[derive(Clone, Debug, PartialEq)]
pub enum MeetingAction {
    /// Start listening; the string is a title, or empty.
    Start(String),
    Stop,
    Status,
    /// Take up the offer on screen; `join` also opens the meeting's link.
    Accept { join: bool },
    /// Turn the offer on screen down.
    Decline,
    /// Say which meetings the calendar holds next.
    Upcoming,
}

/// Something on screen offering to listen: a call was noticed, or the calendar says a meeting
/// is starting. The user answers with a button.
#[derive(Clone, Debug, PartialEq)]
pub struct Offer {
    /// What the meeting will be called if the offer is taken.
    pub title: String,
    /// One sentence saying why the offer is made.
    pub why: String,
    /// The link that joins the meeting, when the calendar had one.
    pub url: Option<String>,
    /// The calling app this offer stands for, if a call was noticed: it goes when the call does.
    pub app: Option<&'static str>,
    /// After this the offer is withdrawn unanswered.
    pub until_ms: i64,
}

/// A calendar event that looks like a meeting: it has a link to join or other people in it.
#[derive(Clone, Debug, PartialEq)]
pub struct Event {
    pub id: String,
    pub title: String,
    pub start_ms: i64,
    pub end_ms: i64,
    pub url: Option<String>,
}

/// The first link in `text` that joins a video call. Invitations carry it in the event's URL,
/// its location or somewhere in its notes.
pub fn join_url(text: &str) -> Option<String> {
    let mut rest = text;
    while let Some(at) = rest.find("https://") {
        let tail = &rest[at..];
        let end = tail.find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '<' | '>' | '\\')).unwrap_or(tail.len());
        let link = tail[..end].trim_end_matches(|c: char| matches!(c, ')' | ']' | '}' | '.' | ',' | ';' | ':' | '!' | '?' | '*'));
        let after = &link["https://".len()..];
        let (host, path) = after.split_at(after.find(['/', '?', '#']).unwrap_or(after.len()));
        let host = host.to_lowercase();
        let is = |name: &str| host == name || host.ends_with(&format!(".{name}"));
        let under = |prefixes: &[&str]| prefixes.iter().any(|p| path.starts_with(p) && path.len() > p.len());
        let joins = (is("zoom.us") && under(&["/j/", "/w/", "/my/"]))
            || (host == "meet.google.com" && under(&["/"]))
            || (host == "teams.microsoft.com" && under(&["/l/meetup-join/", "/meet/"]))
            || (host == "teams.live.com" && under(&["/meet/"]))
            || (is("webex.com") && under(&["/"]))
            || (host == "chime.aws" && under(&["/"]))
            || (host == "whereby.com" && under(&["/"]))
            || (host == "facetime.apple.com" && under(&["/join"]));
        if joins {
            return Some(link.to_owned());
        }
        rest = &tail[end.max("https://".len())..];
    }
    None
}

/// A meeting is offered from this long before it starts...
const OFFER_BEFORE_MS: i64 = 60_000;
/// ...until this long after: later than that, the user has decided not to go.
const OFFER_AFTER_MS: i64 = 10 * 60_000;
/// A call noticed this close to an event's start is that event.
const NEAR_START_MS: i64 = 5 * 60_000;

/// The meetings the calendar holds for the next day or so, and which have been offered.
#[derive(Default)]
pub struct Agenda {
    events: Vec<Event>,
    /// Occurrences already offered, as `id@start`: a repeating event keeps one id.
    offered: Vec<String>,
}

fn occurrence(event: &Event) -> String {
    format!("{}@{}", event.id, event.start_ms)
}

impl Agenda {
    /// Replaces the events with a fresh reading of the calendar.
    pub fn set(&mut self, mut events: Vec<Event>) {
        events.sort_by_key(|e| e.start_ms);
        self.offered.retain(|key| events.iter().any(|e| occurrence(e) == *key));
        self.events = events;
    }

    /// The meeting the calendar says is on now, or about to be: what a call noticed at this
    /// moment most likely is. Of several, the one that started last.
    pub fn current(&self, now_ms: i64) -> Option<&Event> {
        self.events.iter().filter(|e| e.start_ms - NEAR_START_MS <= now_ms && now_ms < e.end_ms).max_by_key(|e| e.start_ms)
    }

    /// A meeting to offer now. Each occurrence is given once.
    pub fn due(&mut self, now_ms: i64) -> Option<Event> {
        let event = self.events.iter().find(|e| e.start_ms - OFFER_BEFORE_MS <= now_ms && now_ms < (e.start_ms + OFFER_AFTER_MS).min(e.end_ms) && !self.offered.contains(&occurrence(e)))?.clone();
        self.offered.push(occurrence(&event));
        Some(event)
    }

    /// Notes that this occurrence needs no offer: it was offered another way, or is being listened to.
    pub fn mark(&mut self, event: &Event) {
        if !self.offered.contains(&occurrence(event)) {
            self.offered.push(occurrence(event));
        }
    }

    /// Until when an offer for `event` stands.
    pub fn offer_until(event: &Event) -> i64 {
        (event.start_ms + OFFER_AFTER_MS).min(event.end_ms)
    }

    /// Meetings that have not ended yet, soonest first.
    pub fn upcoming(&self, now_ms: i64, limit: usize) -> Vec<&Event> {
        self.events.iter().filter(|e| e.end_ms > now_ms).take(limit).collect()
    }
}

/// A meeting being listened to, for the status line.
#[derive(Clone, Debug, PartialEq)]
pub struct Live {
    pub title: String,
    pub started_at: i64,
    /// Lines written so far.
    pub lines: usize,
}

/// The app a process using the microphone belongs to, if it is one people hold calls in.
/// `bundle_id` is what macOS reports for the process, often a helper inside the app.
pub fn meeting_app(bundle_id: &str) -> Option<&'static str> {
    let id = bundle_id.to_lowercase();
    const APPS: &[(&str, &str)] = &[
        ("us.zoom.", "Zoom"),
        ("com.microsoft.teams", "Microsoft Teams"),
        ("com.cisco.webex", "Webex"),
        ("cisco-systems.spark", "Webex"),
        ("com.apple.facetime", "FaceTime"),
        ("com.apple.avconferenced", "FaceTime"),
        ("com.tinyspeck.slackmacgap", "Slack"),
        ("com.hnc.discord", "Discord"),
        ("net.whatsapp.whatsapp", "WhatsApp"),
        ("com.google.chrome", "Chrome"),
        ("com.apple.safari", "Safari"),
        // Safari, and every app that shows a web page, captures through WebKit's GPU process.
        ("com.apple.webkit.gpu", "Safari"),
        ("company.thebrowser.browser", "Arc"),
        ("org.mozilla.firefox", "Firefox"),
        ("com.microsoft.edgemac", "Edge"),
        ("com.brave.browser", "Brave"),
    ];
    APPS.iter().find(|(prefix, _)| id.starts_with(prefix)).map(|(_, name)| *name)
}

/// A calling app must hold the microphone this long before it counts as a call: a permission
/// check or a voice search opens it for a moment.
const CONFIRM_MS: i64 = 6_000;
/// And must have let go of it for this long before the call counts as over.
const GONE_MS: i64 = 45_000;

#[derive(Clone, Debug, PartialEq)]
pub enum Detected {
    Started(&'static str),
    Ended(&'static str),
}

/// Decides when a call starts and ends from who is using the microphone, asked every few seconds.
#[derive(Default)]
pub struct Detector {
    /// An app seen on the microphone, and since when, not yet counted as a call.
    seen: Option<(&'static str, i64)>,
    live: Option<&'static str>,
    gone_since: Option<i64>,
}

impl Detector {
    /// The app whose call is under way.
    pub fn live(&self) -> Option<&'static str> {
        self.live
    }

    /// `using` is the bundle id of every other process with the microphone open right now.
    pub fn poll<S: AsRef<str>>(&mut self, using: &[S], now_ms: i64) -> Option<Detected> {
        let apps: Vec<&'static str> = using.iter().filter_map(|id| meeting_app(id.as_ref())).collect();
        if let Some(live) = self.live {
            if apps.contains(&live) {
                self.gone_since = None;
            } else if now_ms - *self.gone_since.get_or_insert(now_ms) >= GONE_MS {
                (self.live, self.gone_since, self.seen) = (None, None, None);
                return Some(Detected::Ended(live));
            }
            return None;
        }
        let Some(&app) = apps.first() else {
            self.seen = None;
            return None;
        };
        match self.seen {
            Some((seen, since)) if apps.contains(&seen) => {
                if now_ms - since >= CONFIRM_MS {
                    (self.live, self.seen) = (Some(seen), None);
                    return Some(Detected::Started(seen));
                }
            }
            _ => self.seen = Some((app, now_ms)),
        }
        None
    }
}

/// One utterance cut from a stream: where it began, in milliseconds from the stream's start,
/// and its sound at [`RATE`] in one channel.
#[derive(Clone, Debug, PartialEq)]
pub struct Chunk {
    pub at_ms: i64,
    pub samples: Vec<f32>,
}

/// The stream is judged a tenth of a second at a time.
const FRAME: usize = RATE as usize / 10;
/// A frame quieter than this holds no speech.
const QUIET: f32 = 0.008;
/// A pause this long ends an utterance.
const PAUSE_FRAMES: usize = 9;
/// Less speech than this before a pause is a click or a cough, not an utterance.
const LEAST_FRAMES: usize = 3;
/// Someone who never pauses is cut here: Whisper takes half a minute at most.
const MOST_FRAMES: usize = 250;

/// Cuts a stream of sound into utterances at its pauses. Feed it whatever has arrived; it gives
/// back the utterances that are complete.
#[derive(Default)]
pub struct Chunker {
    pending: Vec<f32>,
    /// How many samples came before `pending`.
    before: usize,
}

fn quiet(frame: &[f32]) -> bool {
    crate::voice::loudness(frame) < QUIET
}

impl Chunker {
    pub fn push(&mut self, samples: &[f32]) -> Vec<Chunk> {
        self.pending.extend_from_slice(samples);
        let mut out = Vec::new();
        loop {
            // Silence before anyone speaks is dropped, but for the last frame of it: a word's
            // first consonant is often no louder than the room.
            let silent = self.pending.chunks_exact(FRAME).take_while(|f| quiet(f)).count();
            self.drop_front(silent.saturating_sub(1) * FRAME);
            let frames = self.pending.len() / FRAME;
            let trailing = self.pending[..frames * FRAME].rchunks_exact(FRAME).take_while(|f| quiet(f)).count();
            let cut = if trailing >= PAUSE_FRAMES && frames >= trailing + LEAST_FRAMES {
                frames
            } else if trailing >= PAUSE_FRAMES && frames > trailing {
                // Too little before the pause to be words.
                self.drop_front((frames - 1) * FRAME);
                continue;
            } else if frames >= MOST_FRAMES {
                // No pause: cut at the quietest moment of the last few seconds.
                let from = MOST_FRAMES * 3 / 4;
                (from..MOST_FRAMES)
                    .min_by(|a, b| {
                        let level = |i: &usize| crate::voice::loudness(&self.pending[i * FRAME..(i + 1) * FRAME]);
                        level(a).total_cmp(&level(b))
                    })
                    .unwrap_or(MOST_FRAMES)
                    + 1
            } else {
                break;
            };
            out.extend(self.take(cut * FRAME));
        }
        out
    }

    /// What is left when the stream ends.
    pub fn flush(&mut self) -> Option<Chunk> {
        let all = self.pending.len();
        self.take(all)
    }

    fn drop_front(&mut self, samples: usize) {
        self.pending.drain(..samples);
        self.before += samples;
    }

    fn take(&mut self, samples: usize) -> Option<Chunk> {
        let at_ms = (self.before as i64) * 1000 / i64::from(RATE);
        let samples: Vec<f32> = self.pending.drain(..samples).collect();
        self.before += samples.len();
        let spoken = samples.chunks(FRAME).filter(|f| !quiet(f)).count();
        (spoken >= LEAST_FRAMES).then_some(Chunk { at_ms, samples })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    /// Milliseconds from the start of the meeting.
    pub at_ms: i64,
    pub speaker: Speaker,
    pub text: String,
}

/// Without headphones the microphone hears the loudspeakers, so what the others say arrives
/// twice. A line of the user's is an echo when one of theirs this close in time holds its words.
const ECHO_WINDOW_MS: i64 = 30_000;
/// Short lines ("Yes.", "Okay, thanks.") are said by both sides all the time; they are never
/// taken for an echo.
const ECHO_LEAST_WORDS: usize = 4;

fn words(text: &str) -> Vec<String> {
    text.to_lowercase().split(|c: char| !c.is_alphanumeric() && c != '\'').filter(|w| !w.is_empty()).map(str::to_owned).collect()
}

/// Whether `mine` is the loudspeakers heard by the microphone: most of its words are in `theirs`.
fn echoes(mine: &str, theirs: &[String]) -> bool {
    let mine = words(mine);
    if mine.len() < ECHO_LEAST_WORDS {
        return false;
    }
    let shared = mine.iter().filter(|w| theirs.contains(w)).count();
    shared * 10 >= mine.len() * 7
}

/// A meeting's words in the order they were said.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Transcript {
    pub lines: Vec<Line>,
}

impl Transcript {
    /// Adds a line in its place. Returns `false` if it was left out as an echo of the other side.
    pub fn add(&mut self, at_ms: i64, speaker: Speaker, text: &str) -> bool {
        let near = |line: &Line| (line.at_ms - at_ms).abs() <= ECHO_WINDOW_MS;
        match speaker {
            Speaker::Me => {
                let theirs: Vec<String> = self.lines.iter().filter(|l| l.speaker == Speaker::Them && near(l)).flat_map(|l| words(&l.text)).collect();
                if echoes(text, &theirs) {
                    return false;
                }
            }
            Speaker::Them => {
                // The two sides are transcribed in turn, so the echo may have arrived first.
                let theirs: Vec<String> = self.lines.iter().filter(|l| l.speaker == Speaker::Them && near(l)).flat_map(|l| words(&l.text)).chain(words(text)).collect();
                self.lines.retain(|l| !(l.speaker == Speaker::Me && near(l) && echoes(&l.text, &theirs)));
            }
        }
        let at = self.lines.partition_point(|l| l.at_ms <= at_ms);
        self.lines.insert(at, Line { at_ms, speaker, text: text.trim().to_owned() });
        true
    }

    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }

    /// Lines of one speaker with no more than a short gap between them read as one paragraph.
    fn turns(&self) -> Vec<Line> {
        let mut turns: Vec<Line> = Vec::new();
        let mut last_at = 0;
        for line in &self.lines {
            match turns.last_mut() {
                Some(turn) if turn.speaker == line.speaker && line.at_ms - last_at < 20_000 => {
                    turn.text.push(' ');
                    turn.text.push_str(&line.text);
                }
                _ => turns.push(line.clone()),
            }
            last_at = line.at_ms;
        }
        turns
    }

    /// The transcript as plain text, one turn a line: `[04:12] Them: ...`.
    pub fn text(&self) -> String {
        self.turns().iter().map(|t| format!("[{}] {}: {}", clock(t.at_ms), t.speaker.label(), t.text)).collect::<Vec<_>>().join("\n")
    }

    /// The transcript as a Markdown document.
    pub fn markdown(&self, title: &str, started: &str, minutes: i64) -> String {
        let turns = self.turns().iter().map(|t| format!("**[{}] {}:** {}", clock(t.at_ms), t.speaker.label(), t.text)).collect::<Vec<_>>().join("\n\n");
        format!("# {title}\n\n{started} · {minutes} min · transcribed on this computer by Workmate; it may have misheard.\n\"Me\" is the microphone, \"Them\" is everyone else on the call.\n\n{turns}\n")
    }
}

/// `MM:SS`, or `H:MM:SS` past the hour.
pub fn clock(ms: i64) -> String {
    let secs = ms.max(0) / 1000;
    if secs >= 3600 { format!("{}:{:02}:{:02}", secs / 3600, secs % 3600 / 60, secs % 60) } else { format!("{:02}:{:02}", secs / 60, secs % 60) }
}

/// A file name for a meeting's transcript: `2026-12-23 1405 Zoom.md`.
pub fn file_name(title: &str, stamp: &str) -> String {
    let title: String = title.chars().map(|c| if c.is_alphanumeric() || matches!(c, ' ' | '-' | '_') { c } else { ' ' }).collect();
    let title = title.split_whitespace().collect::<Vec<_>>().join(" ");
    format!("{} {}.md", stamp.replace(':', ""), if title.is_empty() { "Meeting" } else { &title }).chars().take(120).collect()
}

/// The most transcript handed to the agent for notes; a longer one keeps its start and its end.
const MOST_FOR_NOTES: usize = 80_000;

/// What the agent is asked once a meeting is over.
pub fn notes_prompt(title: &str, minutes: i64, transcript: &str, file: &str) -> String {
    let transcript = if transcript.len() > MOST_FOR_NOTES {
        let (mut head, mut tail) = (MOST_FOR_NOTES / 2, transcript.len() - MOST_FOR_NOTES / 2);
        while !transcript.is_char_boundary(head) {
            head -= 1;
        }
        while !transcript.is_char_boundary(tail) {
            tail += 1;
        }
        format!("{}\n[... the middle is left out here; the whole transcript is in the file ...]\n{}", &transcript[..head], &transcript[tail..])
    } else {
        transcript.to_owned()
    };
    format!(
        "I was just in a meeting ({title}, {minutes} min) and you listened in. Below is the transcript. \"Me\" is my microphone; \"Them\" is everyone else on the call, mixed together, so you cannot tell them apart except by what they say. It was transcribed automatically and will have misheard some words and names.\n\n\
         Write my meeting notes: a summary in a few sentences, the decisions made, action items (mine first, then other people's, with who and by when if it was said), and open questions. Leave out a heading that has nothing under it, and say so plainly if the transcript is too thin to tell. Do not create todos or change anything unless I ask; answer with the notes only.\n\n\
         The full transcript is saved at {file}.\n\n<transcript>\n{transcript}\n</transcript>"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(seconds: f32, level: f32) -> Vec<f32> {
        (0..(seconds * RATE as f32) as usize).map(|i| (i as f32 * 0.3).sin() * level).collect()
    }

    fn event(id: &str, title: &str, start_min: i64, minutes: i64) -> Event {
        Event { id: id.into(), title: title.into(), start_ms: start_min * 60_000, end_ms: (start_min + minutes) * 60_000, url: None }
    }

    #[test]
    fn the_link_that_joins_a_call_is_found_in_an_invitation() {
        assert_eq!(join_url("Join: https://acme.zoom.us/j/123456789?pwd=abc.1 (passcode 42)").as_deref(), Some("https://acme.zoom.us/j/123456789?pwd=abc.1"));
        assert_eq!(join_url("Agenda https://docs.google.com/document/d/1 then <https://meet.google.com/abc-defg-hij>.").as_deref(), Some("https://meet.google.com/abc-defg-hij"));
        assert_eq!(join_url("https://teams.microsoft.com/l/meetup-join/19%3ameeting_x/0?context=%7b%7d").as_deref(), Some("https://teams.microsoft.com/l/meetup-join/19%3ameeting_x/0?context=%7b%7d"));
        assert_eq!(join_url("See https://zoom.us/pricing and https://meet.google.com/ and https://notzoom.us/j/1"), None);
        assert_eq!(join_url("Room 4, second floor"), None);
    }

    #[test]
    fn a_meeting_is_offered_once_as_it_starts() {
        let mut a = Agenda::default();
        a.set(vec![event("standup", "Standup", 600, 15), event("review", "Design review", 540, 60)]);
        assert_eq!(a.upcoming(0, 5).iter().map(|e| e.title.as_str()).collect::<Vec<_>>(), ["Design review", "Standup"]);
        assert_eq!(a.due(530 * 60_000), None, "ten minutes early is too early");
        assert_eq!(a.due(539 * 60_000 + 5_000).map(|e| e.title), Some("Design review".into()));
        assert_eq!(a.due(541 * 60_000), None, "offered once");
        // The calendar is read again and again; that does not bring the offer back.
        a.set(vec![event("review", "Design review", 540, 60), event("standup", "Standup", 600, 15)]);
        assert_eq!(a.due(542 * 60_000), None);
        // A call noticed during the review is the review; just before stand-up it is stand-up.
        assert_eq!(a.current(550 * 60_000).map(|e| e.title.as_str()), Some("Design review"));
        assert_eq!(a.current(597 * 60_000).map(|e| e.title.as_str()), Some("Standup"));
        assert_eq!(a.current(700 * 60_000), None);
        // Marked (a call was noticed and offered under its name): no second offer.
        let standup = a.current(597 * 60_000).cloned().unwrap();
        a.mark(&standup);
        assert_eq!(a.due(600 * 60_000), None);
        // Tomorrow's occurrence of the same repeating event is a new one.
        a.set(vec![event("standup", "Standup", 600 + 1440, 15)]);
        assert_eq!(a.due((600 + 1440) * 60_000).map(|e| e.title), Some("Standup".into()));
        // Found twenty minutes late, a meeting is not offered.
        a.set(vec![event("late", "Late", 100, 60)]);
        assert_eq!(a.due(120 * 60_000), None);
    }

    #[test]
    fn calling_apps_are_known_by_their_helpers_too() {
        assert_eq!(meeting_app("us.zoom.xos"), Some("Zoom"));
        assert_eq!(meeting_app("com.google.Chrome.helper"), Some("Chrome"));
        assert_eq!(meeting_app("com.microsoft.teams2.modulehost"), Some("Microsoft Teams"));
        assert_eq!(meeting_app("com.apple.WebKit.GPU"), Some("Safari"));
        assert_eq!(meeting_app("com.openwhispr.app"), None);
        assert_eq!(meeting_app(""), None);
    }

    #[test]
    fn a_call_starts_when_an_app_keeps_the_microphone_and_ends_when_it_lets_go() {
        let mut d = Detector::default();
        let (zoom, none): (&[&str], &[&str]) = (&["us.zoom.xos", "com.apple.dictation"], &[]);
        assert_eq!(d.poll(zoom, 0), None);
        assert_eq!(d.poll(zoom, 3_000), None);
        assert_eq!(d.poll(zoom, 6_000), Some(Detected::Started("Zoom")));
        assert_eq!(d.live(), Some("Zoom"));
        assert_eq!(d.poll(zoom, 9_000), None, "said once");
        // A short gap (the app reopening the device) is not the end.
        assert_eq!(d.poll(none, 12_000), None);
        assert_eq!(d.poll(zoom, 15_000), None);
        assert_eq!(d.poll(none, 20_000), None);
        assert_eq!(d.poll(none, 50_000), None);
        assert_eq!(d.poll(none, 65_000), Some(Detected::Ended("Zoom")));
        assert_eq!(d.live(), None);
    }

    #[test]
    fn a_moment_on_the_microphone_is_not_a_call() {
        let mut d = Detector::default();
        assert_eq!(d.poll(&["com.google.Chrome.helper"], 0), None);
        assert_eq!(d.poll::<&str>(&[], 3_000), None);
        assert_eq!(d.poll(&["com.google.Chrome.helper"], 9_000), None, "the wait starts again");
        assert_eq!(d.poll(&["com.openwhispr.app"], 30_000), None, "not a calling app");
        assert_eq!(d.live(), None);
    }

    #[test]
    fn sound_is_cut_into_utterances_at_its_pauses() {
        let mut c = Chunker::default();
        let mut stream = tone(2.0, 0.0);
        stream.extend(tone(3.0, 0.2));
        stream.extend(tone(1.5, 0.0));
        stream.extend(tone(1.0, 0.2));
        // Fed in half-second pieces, as it would arrive.
        let mut chunks: Vec<Chunk> = stream.chunks(RATE as usize / 2).flat_map(|piece| c.push(piece)).collect();
        assert_eq!(chunks.len(), 1, "the second utterance has not paused yet");
        assert!((1_800..=2_000).contains(&chunks[0].at_ms), "{}", chunks[0].at_ms);
        let seconds = chunks[0].samples.len() as f32 / RATE as f32;
        assert!((3.5..=4.2).contains(&seconds), "{seconds}");
        chunks.extend(c.flush());
        assert_eq!(chunks.len(), 2);
        assert!((6_300..=6_500).contains(&chunks[1].at_ms), "{}", chunks[1].at_ms);
        assert_eq!(c.flush(), None);
    }

    #[test]
    fn silence_and_clicks_are_not_utterances() {
        let mut c = Chunker::default();
        assert!(c.push(&tone(60.0, 0.0)).is_empty());
        assert!(c.pending.len() <= FRAME, "silence is not kept");
        let mut click = tone(0.1, 0.5);
        click.extend(tone(3.0, 0.0));
        assert!(c.push(&click).is_empty());
        assert_eq!(c.flush(), None);
    }

    #[test]
    fn someone_who_never_pauses_is_still_cut() {
        let mut c = Chunker::default();
        let chunks = c.push(&tone(60.0, 0.2));
        assert_eq!(chunks.len(), 2, "two full pieces, the rest still pending");
        assert!(chunks.iter().all(|chunk| chunk.samples.len() <= (MOST_FRAMES + 1) * FRAME));
        assert_eq!(chunks[1].at_ms, chunks[0].samples.len() as i64 * 1000 / i64::from(RATE));
    }

    #[test]
    fn the_loudspeakers_heard_by_the_microphone_are_left_out() {
        let mut t = Transcript::default();
        assert!(t.add(10_000, Speaker::Them, "Let's move the launch to the second week of January."));
        assert!(!t.add(10_400, Speaker::Me, "Let's move the launch to the second week of January"), "an echo");
        assert!(t.add(15_000, Speaker::Me, "That works for me, I will tell the design team today."));
        // The echo can be transcribed before the line it echoes.
        assert!(t.add(40_100, Speaker::Me, "and who is going to own the migration plan"));
        assert!(t.add(40_000, Speaker::Them, "And who is going to own the migration plan?"));
        // Short agreements are kept whoever said them.
        assert!(t.add(41_000, Speaker::Them, "Yes."));
        assert!(t.add(41_500, Speaker::Me, "Yes."));
        // The same words much later are not an echo.
        assert!(t.add(400_000, Speaker::Me, "Let's move the launch to the second week of January."));
        let said: Vec<(Speaker, &str)> = t.lines.iter().map(|l| (l.speaker, l.text.as_str())).collect();
        assert_eq!(
            said,
            [
                (Speaker::Them, "Let's move the launch to the second week of January."),
                (Speaker::Me, "That works for me, I will tell the design team today."),
                (Speaker::Them, "And who is going to own the migration plan?"),
                (Speaker::Them, "Yes."),
                (Speaker::Me, "Yes."),
                (Speaker::Me, "Let's move the launch to the second week of January."),
            ]
        );
    }

    #[test]
    fn a_transcript_reads_as_turns() {
        let mut t = Transcript::default();
        t.add(5_000, Speaker::Them, "Morning everyone.");
        t.add(9_000, Speaker::Them, "Shall we start?");
        t.add(12_000, Speaker::Me, "Go ahead.");
        t.add(3_700_000, Speaker::Them, "That's time.");
        assert_eq!(t.text(), "[00:05] Them: Morning everyone. Shall we start?\n[00:12] Me: Go ahead.\n[1:01:40] Them: That's time.");
        let doc = t.markdown("Zoom", "2026-12-23 14:05", 62);
        assert!(doc.starts_with("# Zoom\n\n2026-12-23 14:05 · 62 min"), "{doc}");
        assert!(doc.contains("**[00:12] Me:** Go ahead."));
        assert_eq!(file_name("Design: review / Q1", "2026-12-23 14:05"), "2026-12-23 1405 Design review Q1.md");
        assert_eq!(file_name("", "2026-12-23 14:05"), "2026-12-23 1405 Meeting.md");
    }

    #[test]
    fn a_long_transcript_keeps_its_start_and_end_for_the_notes() {
        let long = "é".repeat(MOST_FOR_NOTES);
        let prompt = notes_prompt("Zoom", 90, &long, "/tmp/m.md");
        assert!(prompt.len() < MOST_FOR_NOTES + 2_000);
        assert!(prompt.contains("the middle is left out") && prompt.contains("/tmp/m.md"));
        assert!(!notes_prompt("Zoom", 5, "[00:01] Me: hello", "/tmp/m.md").contains("left out"));
    }
}
