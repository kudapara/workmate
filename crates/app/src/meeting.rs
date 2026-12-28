//! Listening to meetings: notice a call, hear both sides of it, and write down what is said.
//!
//! Workmate does not join the call. It listens on this computer, the way OpenWhispr does: the
//! microphone is the user, the computer's own sound is everyone else. Both are turned into text
//! here by Whisper as the meeting goes; no audio is kept. When it ends the transcript goes into
//! the journal and a Markdown file, and the agent is asked for notes.
//!
//! Built only with the `voice` feature. Without it every entry point explains that this build
//! cannot listen.

use std::sync::Arc;

use workmate_core::meeting::MeetingAction;
use workmate_core::session::Session;

use crate::hub::Hub;

#[cfg(feature = "voice")]
pub use built::State;

#[cfg(not(feature = "voice"))]
#[derive(Default)]
pub struct State;

/// The words for the status line while a meeting is being listened to.
pub fn status(s: &Session, now: i64) -> Option<String> {
    let live = s.meeting.as_ref()?;
    Some(format!("Listening {} · {} lines", workmate_core::meeting::clock(now - live.started_at), live.lines))
}

#[cfg(not(feature = "voice"))]
pub fn act(hub: &Arc<Hub>, _: MeetingAction) {
    hub.note("This build cannot listen. Rebuild with: cargo build --release -p workmate --features voice");
}

#[cfg(not(feature = "voice"))]
pub fn watch(_: &Arc<Hub>) {}

/// What Setup says about reading the calendar, and whether it can be switched on here.
#[cfg(not(feature = "voice"))]
pub fn calendar_note(_: bool) -> String {
    String::new()
}

#[cfg(not(feature = "voice"))]
pub fn ask_for_calendar() {}

#[cfg(feature = "voice")]
pub fn calendar_note(on: bool) -> String {
    use workmate_voice::calendar::{Access, access};
    match (on, access()) {
        (_, Access::Unavailable) => "Reading the calendar needs the Workmate app on macOS (scripts/bundle-macos.sh), not a terminal build.".into(),
        (false, _) => "With the calendar on, I offer to listen as a meeting on it starts, with a button that opens its link, and a noticed call takes the meeting's name. I read the calendars the Calendar app shows, and change nothing.".into(),
        (true, Access::Granted) => "I read the calendars the Calendar app shows, and offer to listen as a meeting starts. Type \"meetings\" to see what is next.".into(),
        (true, Access::NotAsked) => "Allow the calendar when macOS asks.".into(),
        (true, Access::Denied) => "Workmate is not allowed to read the calendar. Give it full access under System Settings, Privacy & Security, Calendars.".into(),
    }
}

/// Asks macOS for the calendar, if the user has not answered yet.
#[cfg(feature = "voice")]
pub fn ask_for_calendar() {
    workmate_voice::calendar::request();
}

#[cfg(feature = "voice")]
pub fn act(hub: &Arc<Hub>, action: MeetingAction) {
    match action {
        MeetingAction::Start(title) => built::start(hub, &title, false),
        MeetingAction::Stop => built::stop(hub),
        MeetingAction::Status => built::say_status(hub),
        MeetingAction::Accept { join } => built::accept(hub, join),
        MeetingAction::Decline => {
            hub.session().meeting_offer = None;
            hub.nudge();
        }
        MeetingAction::Upcoming => built::say_upcoming(hub),
    }
}

/// Starts noticing calls: when a calling app keeps the microphone, offer to listen in (or just
/// do, if the user chose that), and stop by itself when the call is over.
#[cfg(feature = "voice")]
pub fn watch(hub: &Arc<Hub>) {
    if hub.headless {
        return;
    }
    let hub = hub.clone();
    std::thread::Builder::new().name("meeting-watch".into()).spawn(move || built::watch(&hub)).ok();
}

#[cfg(feature = "voice")]
mod built {
    use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
    use std::sync::{Arc, Mutex, MutexGuard};
    use std::time::Duration;

    use workmate_core::meeting::{Agenda, Chunker, Detected, Detector, Live, Offer, Speaker, Transcript};
    use workmate_core::{now_ms, paths, voice};

    use crate::hub::Hub;

    /// A meeting nobody stopped is stopped here.
    const LONGEST_MS: i64 = 4 * 3_600_000;
    /// After the calling app lets go of the microphone, the others must also have been silent
    /// this long before the meeting is taken to be over.
    const QUIET_BEFORE_END_MS: i64 = 30_000;

    #[derive(Default)]
    pub struct State {
        /// The meeting being listened to.
        live: Mutex<Option<Arc<Run>>>,
        /// The calling app that has the microphone right now, as the watcher last saw it.
        call: Mutex<Option<&'static str>>,
        /// The meetings on the calendar, as last read.
        agenda: Mutex<Agenda>,
    }

    struct Run {
        stop: AtomicBool,
        /// The call this meeting is: when that app lets go of the microphone, it is over. A
        /// meeting started ahead of its call (from the calendar) is given it when it shows up.
        app: Mutex<Option<&'static str>>,
        /// When the others were last heard.
        them_heard_at: AtomicI64,
    }

    fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
        mutex.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn say_status(hub: &Arc<Hub>) {
        let now = now_ms();
        let said = match hub.session().meeting.clone() {
            Some(live) => format!("Listening to \"{}\" for {}: {} lines so far. Type \"meeting stop\" when it is over.", live.title, workmate_core::meeting::clock(now - live.started_at), live.lines),
            None => "I'm not listening to a meeting. Type \"meeting\" to start.".to_owned(),
        };
        hub.note(said);
    }

    /// Takes up the offer on screen: listens under its title, and opens its link if asked to.
    pub fn accept(hub: &Arc<Hub>, join: bool) {
        let Some(offer) = hub.session().meeting_offer.clone() else { return };
        if let Some(url) = offer.url.as_deref().filter(|_| join) {
            // Only ever a link `join_url` recognised as a video call's.
            let opener = if cfg!(target_os = "macos") { "open" } else if cfg!(target_os = "windows") { "explorer" } else { "xdg-open" };
            if let Err(e) = std::process::Command::new(opener).arg(url).spawn() {
                hub.note(format!("I could not open the meeting's link ({e}): {url}"));
            }
        }
        start(hub, &offer.title, false);
    }

    pub fn say_upcoming(hub: &Arc<Hub>) {
        use workmate_voice::calendar::{Access, access};
        if !hub.session().settings.meeting_calendar || access() != Access::Granted {
            return hub.note(format!("I'm not reading your calendar. {} Switch it on in the console, under Setup, Meetings.", crate::meeting::calendar_note(false)));
        }
        let (now, offset) = (now_ms(), hub.session().utc_offset_secs);
        read_calendar(hub, now);
        let agenda = lock(&hub.meeting.agenda);
        let lines: Vec<String> = agenda
            .upcoming(now, 8)
            .iter()
            .map(|e| {
                let when = workmate_core::format_stamp(e.start_ms, offset);
                let today = when[..10] == workmate_core::format_stamp(now, offset)[..10];
                format!("{} {}{}{}", if today { &when[11..] } else { &when[5..] }, e.title, if e.start_ms <= now { " (now)" } else { "" }, if e.url.is_some() { " · has a link" } else { "" })
            })
            .collect();
        drop(agenda);
        hub.note(if lines.is_empty() { "No meetings on your calendar in the next day.".to_owned() } else { format!("Coming up:\n{}", lines.join("\n")) });
    }

    /// Reads the next day of the calendar into the agenda.
    fn read_calendar(hub: &Arc<Hub>, now: i64) {
        let events = workmate_voice::calendar::events(now - 2 * 3_600_000, now + 24 * 3_600_000);
        lock(&hub.meeting.agenda).set(events);
    }

    /// Puts an offer on screen, and in a notification for when nobody is looking at the pet.
    fn offer(hub: &Arc<Hub>, offer: Offer) {
        crate::hub::notify("Workmate", &format!("{} Open Workmate to have notes taken.", offer.why));
        hub.session().meeting_offer = Some(offer);
        hub.nudge();
    }

    pub fn stop(hub: &Arc<Hub>) {
        match lock(&hub.meeting.live).as_ref() {
            Some(run) if !run.stop.swap(true, Ordering::SeqCst) => hub.note("Wrapping up the meeting…"),
            Some(_) => {}
            None => hub.note("I'm not listening to a meeting."),
        }
    }

    /// Starts listening. `noticed` means nobody asked: the watcher saw a call begin.
    pub fn start(hub: &Arc<Hub>, title: &str, noticed: bool) {
        use rune::privacy::{Permission, PermissionStatus, request, status};
        if !voice::model_ready(&crate::ear::model()) {
            return hub.note(format!(
                "I can't listen yet: the speech model is not downloaded (about {} MB, once). Open the console, then Setup, then Voice.",
                voice::MODEL_MEGABYTES
            ));
        }
        match status(Permission::Microphone) {
            PermissionStatus::Granted | PermissionStatus::Unsupported => {}
            PermissionStatus::NotDetermined => {
                request(Permission::Microphone, |_| {});
                return hub.note("Allow the microphone when macOS asks, then type \"meeting\" again.");
            }
            _ => return hub.note("Workmate is not allowed to use the microphone. Switch it on under System Settings, Privacy & Security, Microphone."),
        }
        let app = *lock(&hub.meeting.call);
        let now = now_ms();
        // Asked for by name, it has that name. Otherwise it is the meeting on offer, or the one
        // the calendar says is on, or the call that was noticed.
        let offered = hub.session().meeting_offer.take();
        let on_calendar = lock(&hub.meeting.agenda).current(now).cloned();
        if let Some(event) = &on_calendar {
            lock(&hub.meeting.agenda).mark(event);
        }
        let title = match (title.trim(), offered, on_calendar, app) {
            ("", Some(offer), ..) => offer.title,
            ("", None, Some(event), _) => event.title,
            ("", None, None, Some(app)) => format!("{app} call"),
            ("", None, None, None) => "Meeting".to_owned(),
            (title, ..) => title.to_owned(),
        };
        let started_at = now_ms();
        let run = Arc::new(Run { stop: AtomicBool::new(false), app: Mutex::new(app), them_heard_at: AtomicI64::new(started_at) });
        {
            let mut live = lock(&hub.meeting.live);
            if live.is_some() {
                drop(live);
                if !noticed {
                    hub.note("I'm already listening. Type \"meeting stop\" when it is over.");
                }
                return;
            }
            *live = Some(run.clone());
        }
        hub.session().meeting = Some(Live { title: title.clone(), started_at, lines: 0 });
        let how_it_ends = if app.is_some() { "I'll stop when the call ends, or when you type \"meeting stop\"" } else { "Type \"meeting stop\" when it is over" };
        hub.note(format!("Listening to \"{title}\" and writing down what is said. {how_it_ends}. Do tell the others that notes are being taken."));
        let hub = hub.clone();
        std::thread::Builder::new()
            .name("meeting".into())
            .spawn(move || {
                let outcome = listen(&hub, &run, started_at);
                *lock(&hub.meeting.live) = None;
                finish(&hub, &title, started_at, outcome);
            })
            .ok();
    }

    /// What a meeting came to.
    struct Heard {
        transcript: Transcript,
        /// Why the other side could not be heard, or that it never made a sound.
        one_sided: Option<String>,
    }

    /// Hears the meeting out: returns when it is stopped, with what was said.
    fn listen(hub: &Arc<Hub>, run: &Run, started_at: i64) -> Result<Heard, String> {
        // The first time, macOS asks here whether Workmate may record system audio.
        let capture = workmate_voice::Capture::start()?;
        if let Some(why) = &capture.system_problem {
            hub.note(format!("I can only hear your side of this call: {why}."));
        }
        let listener = crate::ear::listener(hub)?;
        let (mut mine, mut theirs) = (Chunker::default(), Chunker::default());
        let mut transcript = Transcript::default();
        let mut they_made_a_sound = false;
        let mut stopping = false;
        loop {
            if !stopping {
                std::thread::sleep(Duration::from_millis(500));
            }
            let (me, them) = capture.drain();
            if them.iter().any(|s| *s != 0.0) {
                they_made_a_sound = true;
            }
            if voice::loudness(&them) > 0.003 {
                run.them_heard_at.store(now_ms(), Ordering::Relaxed);
            }
            let mut chunks: Vec<(Speaker, workmate_core::meeting::Chunk)> = Vec::new();
            chunks.extend(mine.push(&me).into_iter().map(|c| (Speaker::Me, c)));
            chunks.extend(theirs.push(&them).into_iter().map(|c| (Speaker::Them, c)));
            if stopping {
                chunks.extend(mine.flush().map(|c| (Speaker::Me, c)));
                chunks.extend(theirs.flush().map(|c| (Speaker::Them, c)));
            }
            chunks.sort_by_key(|(_, chunk)| chunk.at_ms);
            for (speaker, chunk) in chunks {
                // One utterance that will not transcribe is not worth the meeting.
                if let Ok(Some(text)) = listener.transcribe(&chunk.samples) {
                    transcript.add(chunk.at_ms, speaker, &text);
                    if let Some(live) = hub.session().meeting.as_mut() {
                        live.lines = transcript.lines.len();
                    }
                    hub.nudge();
                }
            }
            if stopping {
                break;
            }
            // Once more round the loop after the stop, for what arrived while transcribing.
            stopping = run.stop.load(Ordering::SeqCst) || now_ms() - started_at > LONGEST_MS;
        }
        let one_sided = match &capture.system_problem {
            Some(why) => Some(why.clone()),
            None if !they_made_a_sound => Some(
                "the computer's sound stayed silent. If the others did speak, allow Workmate under System Settings, Privacy & Security, Screen & System Audio Recording, System Audio Recording Only (this needs the Workmate app, not a terminal build)".to_owned(),
            ),
            None => None,
        };
        Ok(Heard { transcript, one_sided })
    }

    /// Saves the transcript and hands it on.
    fn finish(hub: &Arc<Hub>, title: &str, started_at: i64, outcome: Result<Heard, String>) {
        let heard = match outcome {
            Ok(heard) => heard,
            Err(why) => {
                hub.session().meeting = None;
                return hub.note(format!("I could not listen to the meeting: {why}."));
            }
        };
        let minutes = ((now_ms() - started_at + 30_000) / 60_000).max(1);
        if heard.transcript.is_empty() {
            hub.session().meeting = None;
            let why = heard.one_sided.map(|why| format!(" Of the other side: {why}.")).unwrap_or_default();
            return hub.note(format!("The meeting is over, but I heard no words in {minutes} min, so there is nothing to save.{why}"));
        }
        let offset = hub.session().utc_offset_secs;
        let stamp = workmate_core::format_stamp(started_at, offset);
        let folder = paths::meetings_dir();
        let file = folder.join(workmate_core::meeting::file_name(title, &stamp));
        let written = std::fs::create_dir_all(&folder).and_then(|()| std::fs::write(&file, heard.transcript.markdown(title, &stamp, minutes)));
        if let Err(e) = written {
            hub.note(format!("The transcript could not be written to {}: {e}. It is still in the journal.", file.display()));
        }
        hub.meeting_ended(title, minutes, &heard.transcript.text(), &file.display().to_string());
        if let Some(why) = heard.one_sided {
            hub.note(format!("I only had your side of that call: {why}."));
        }
    }

    pub fn watch(hub: &Arc<Hub>) {
        let mut detector = Detector::default();
        // A call that has ended, whose meeting is waiting for the others to fall silent.
        let mut ended: Option<&'static str> = None;
        let mut calendar_read_at = 0;
        loop {
            std::thread::sleep(Duration::from_secs(3));
            let now = now_ms();
            let (detect, auto, calendar) = {
                let session = hub.session();
                (session.settings.meeting_detect, session.settings.meeting_auto, session.settings.meeting_calendar)
            };
            // An offer nobody answered goes away by itself.
            if hub.session().meeting_offer.as_ref().is_some_and(|offer| offer.until_ms <= now) {
                hub.session().meeting_offer = None;
                hub.nudge();
            }
            let listening = lock(&hub.meeting.live).is_some();

            // The calendar: read once a minute, and a meeting offered as it starts.
            if !calendar {
                lock(&hub.meeting.agenda).set(Vec::new());
            } else if now - calendar_read_at >= 60_000 {
                calendar_read_at = now;
                read_calendar(hub, now);
            }
            let due = lock(&hub.meeting.agenda).due(now);
            if let Some(event) = due.filter(|_| !listening && hub.session().meeting_offer.is_none()) {
                let when = if event.start_ms > now { "is about to start" } else { "has started" };
                offer(hub, Offer { title: event.title.clone(), why: format!("\"{}\" {when}.", event.title), until_ms: Agenda::offer_until(&event), url: event.url, app: None });
            }

            // The microphone: a calling app that keeps it is a call.
            if !detect {
                (detector, ended) = (Detector::default(), None);
                *lock(&hub.meeting.call) = None;
                continue;
            }
            let event = detector.poll(&workmate_voice::microphone_users(), now);
            *lock(&hub.meeting.call) = detector.live();
            match event {
                Some(Detected::Started(app)) => {
                    ended = None;
                    let on_calendar = lock(&hub.meeting.agenda).current(now).cloned();
                    if let Some(event) = &on_calendar {
                        lock(&hub.meeting.agenda).mark(event);
                    }
                    let run = lock(&hub.meeting.live).clone();
                    if let Some(run) = run {
                        // Already listening: if it was started ahead of its call, this is the call.
                        lock(&run.app).get_or_insert(app);
                    } else if auto {
                        start(hub, "", true);
                    } else {
                        // An offer made from the calendar a moment ago keeps its title and its link.
                        let standing = hub.session().meeting_offer.clone();
                        let (title, why) = match (&standing, &on_calendar) {
                            (Some(offer), _) => (offer.title.clone(), format!("{} {app} is on the microphone.", offer.why)),
                            (None, Some(event)) => (event.title.clone(), format!("{app} is on the microphone, and \"{}\" is on your calendar now.", event.title)),
                            (None, None) => (format!("{app} call"), format!("{app} is on the microphone: that looks like a call.")),
                        };
                        // It stands for as long as the call does.
                        offer(hub, Offer { title, why, url: standing.and_then(|o| o.url), app: Some(app), until_ms: now + LONGEST_MS });
                    }
                }
                Some(Detected::Ended(app)) => {
                    ended = Some(app);
                    if hub.session().meeting_offer.as_ref().is_some_and(|offer| offer.app == Some(app)) {
                        hub.session().meeting_offer = None;
                        hub.nudge();
                    }
                }
                None => {}
            }
            if let Some(app) = ended {
                let run = lock(&hub.meeting.live).clone();
                match run {
                    // Muting can make an app let go of the microphone, so the others must be quiet too.
                    Some(run) if *lock(&run.app) == Some(app) => {
                        if now - run.them_heard_at.load(Ordering::Relaxed) > QUIET_BEFORE_END_MS {
                            ended = None;
                            if !run.stop.swap(true, Ordering::SeqCst) {
                                hub.note(format!("The {app} call looks over. Wrapping up the meeting…"));
                            }
                        }
                    }
                    _ => ended = None,
                }
            }
        }
    }
}
