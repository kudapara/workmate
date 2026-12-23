//! Talking to the pet: the parts of voice input that need no microphone and no model.
//!
//! The user holds a key, speaks, and lets go. The app records while the key is down, turns the
//! recording into text on this machine with Whisper, and hands the text to the session exactly
//! as if it had been typed. Audio never leaves the computer and is never written to disk.
//!
//! Here: preparing a recording for Whisper, deciding whether it is worth transcribing at all,
//! tidying what Whisper returns, and where the model file lives.

use std::path::{Path, PathBuf};

/// Whisper takes one channel at this rate.
pub const RATE: u32 = 16_000;

/// The speech model: multilingual "base", a balance of speed and accuracy for short commands.
pub const MODEL_FILE: &str = "ggml-base.bin";
pub const MODEL_URL: &str = "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-base.bin";
/// Roughly, for the download prompt and the progress line.
pub const MODEL_MEGABYTES: u64 = 148;
/// A file smaller than this is not the model, whatever it is called.
const MODEL_LEAST_BYTES: u64 = 100_000_000;

pub fn model_path(data_dir: &Path) -> PathBuf {
    data_dir.join("voice").join(MODEL_FILE)
}

/// Whether the model is there and looks whole: a ggml file of about the right size.
pub fn model_ready(path: &Path) -> bool {
    use std::io::Read;
    let Ok(mut file) = std::fs::File::open(path) else { return false };
    let mut magic = [0u8; 4];
    let big_enough = file.metadata().is_ok_and(|m| m.len() >= MODEL_LEAST_BYTES);
    big_enough && file.read_exact(&mut magic).is_ok() && is_ggml(&magic)
}

/// whisper.cpp model files start with the number 0x67676d6c ("ggml"), stored low byte first.
pub fn is_ggml(first_four: &[u8; 4]) -> bool {
    u32::from_le_bytes(*first_four) == 0x6767_6d6c
}

/// What the pet's ear is doing, for the status line.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Ear {
    #[default]
    Idle,
    /// The talk key is down and the microphone is open.
    Listening,
    /// The key is up; the recording is being turned into text.
    Transcribing,
    /// Fetching the speech model: megabytes so far.
    Downloading(u64),
}

/// Mixes a recording down to one channel and resamples it to [`RATE`].
///
/// `samples` holds frames of `channels` interleaved values at `rate`. Linear interpolation is
/// enough here: speech sits far below the frequencies where it would matter.
pub fn for_whisper(samples: &[f32], channels: u16, rate: u32) -> Vec<f32> {
    let channels = usize::from(channels.max(1));
    let mono: Vec<f32> = samples.chunks_exact(channels).map(|frame| frame.iter().sum::<f32>() / channels as f32).collect();
    if rate == RATE || rate == 0 || mono.is_empty() {
        return mono;
    }
    let step = f64::from(rate) / f64::from(RATE);
    let length = (mono.len() as f64 / step).floor() as usize;
    (0..length)
        .map(|i| {
            let at = i as f64 * step;
            let (low, part) = (at.floor() as usize, (at - at.floor()) as f32);
            let high = (low + 1).min(mono.len() - 1);
            mono[low] * (1.0 - part) + mono[high] * part
        })
        .collect()
}

/// Why a recording should not be transcribed, if it should not. Whisper invents words for
/// silence and for a slip of the finger, so those are stopped here.
pub fn unusable(samples: &[f32]) -> Option<&'static str> {
    if samples.len() < RATE as usize * 3 / 10 {
        return Some("That was too short. Hold the key while you speak.");
    }
    (loudness(samples) < 0.003).then_some("I heard nothing. Check the microphone, and that Workmate is allowed to use it.")
}

/// The root-mean-square level of a recording: about 0.05 to 0.3 for speech near a microphone.
pub fn loudness(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    (samples.iter().map(|s| s * s).sum::<f32>() / samples.len() as f32).sqrt()
}

/// Whether a transcript is one of the things Whisper writes when nobody spoke. Its training
/// data ends many silent stretches this way, so a quiet recording that "says" only this said
/// nothing.
pub fn phantom(transcript: &str) -> bool {
    let said: String = transcript.to_lowercase().chars().filter(|c| c.is_alphanumeric() || *c == ' ').collect();
    matches!(said.trim(), "you" | "thank you" | "thanks" | "thanks for watching" | "thank you for watching" | "bye" | "okay" | "so" | "the")
}

/// Whisper needs at least a second of audio; a short clip is padded with silence to get there.
pub fn padded(mut samples: Vec<f32>) -> Vec<f32> {
    let least = RATE as usize * 11 / 10;
    if samples.len() < least {
        samples.resize(least, 0.0);
    }
    samples
}

/// Puts a spoken sentence the way it would have been typed, so the built-in commands hear it:
/// "Note, call Tariro." becomes "note: call Tariro", "To do, send the report." becomes
/// "todo: send the report", and "Start a pomodoro for 25 minutes." loses its article and full
/// stop. Anything that is not a command comes back as it was said.
pub fn as_typed(said: &str) -> String {
    let said = said.trim();
    let bare = said.trim_end_matches(['.', '!']).trim_end();
    let lower = bare.to_lowercase();
    for (spoken, typed) in [("to do", "todo"), ("to-do", "todo"), ("note", "note"), ("sticky", "sticky"), ("todo", "todo"), ("done", "done"), ("find", "find"), ("search", "search")] {
        if let Some(rest) = lower.strip_prefix(spoken) {
            // Whisper writes the pause after the keyword as a comma, a colon or nothing.
            let body = bare[bare.len() - rest.len()..].trim_start_matches([',', ':', ' ']);
            if !body.is_empty() && rest.starts_with([',', ':', ' ']) {
                return format!("{typed}: {body}");
            }
        }
    }
    for (spoken, typed) in [("start a ", "start "), ("start the ", "start "), ("take a break", "break"), ("stop the ", "stop ")] {
        if let Some(rest) = lower.strip_prefix(spoken) {
            return format!("{typed}{}", &bare[bare.len() - rest.len()..]);
        }
    }
    if matches!(lower.as_str(), "today" | "yesterday" | "todos" | "help" | "stop" | "cancel" | "never mind") {
        return bare.to_owned();
    }
    said.to_owned()
}

/// Tidies a transcript: drops Whisper's notes about non-speech ("[BLANK_AUDIO]", "(music)"),
/// joins the lines, and returns `None` when no words are left.
pub fn clean(transcript: &str) -> Option<String> {
    let mut out = String::new();
    let mut depth = 0u32;
    for c in transcript.chars() {
        match c {
            '[' | '(' => depth += 1,
            ']' | ')' => depth = depth.saturating_sub(1),
            _ if depth == 0 => out.push(c),
            _ => {}
        }
    }
    let text = out.split_whitespace().collect::<Vec<_>>().join(" ");
    text.chars().any(char::is_alphanumeric).then_some(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recordings_become_one_channel_at_whispers_rate() {
        // Stereo at 48 kHz, one second, left and right opposite: they cancel to silence.
        let stereo: Vec<f32> = (0..48_000).flat_map(|_| [0.5, -0.5]).collect();
        let out = for_whisper(&stereo, 2, 48_000);
        assert_eq!(out.len(), 16_000);
        assert!(out.iter().all(|s| s.abs() < 1e-6));
        // 44.1 kHz mono keeps its duration and its level.
        let mono = vec![0.25f32; 44_100];
        let out = for_whisper(&mono, 1, 44_100);
        assert!((out.len() as i64 - 16_000).abs() <= 1, "{}", out.len());
        assert!(out.iter().all(|s| (s - 0.25).abs() < 1e-6));
        // Already right: untouched. Nothing in: nothing out.
        assert_eq!(for_whisper(&[0.1, 0.2], 1, RATE), [0.1, 0.2]);
        assert!(for_whisper(&[], 2, 48_000).is_empty());
    }

    #[test]
    fn a_tone_keeps_its_pitch_when_resampled() {
        // 440 Hz at 48 kHz: after resampling, zero crossings still come 880 times a second.
        let tone: Vec<f32> = (0..48_000).map(|i| (i as f32 * 440.0 * std::f32::consts::TAU / 48_000.0).sin()).collect();
        let out = for_whisper(&tone, 1, 48_000);
        let crossings = out.windows(2).filter(|w| (w[0] < 0.0) != (w[1] < 0.0)).count();
        assert!((878..=882).contains(&crossings), "{crossings}");
    }

    #[test]
    fn silence_and_slips_are_not_transcribed() {
        assert!(unusable(&vec![0.2; 1_000]).unwrap().contains("too short"));
        assert!(unusable(&vec![0.0005; 32_000]).unwrap().contains("heard nothing"));
        let speech: Vec<f32> = (0..32_000).map(|i| (i as f32 * 0.05).sin() * 0.1).collect();
        assert_eq!(unusable(&speech), None);
        assert_eq!(padded(vec![0.1; 8_000]).len(), 17_600);
        assert_eq!(padded(vec![0.1; 40_000]).len(), 40_000);
    }

    #[test]
    fn what_whisper_writes_for_silence_is_known() {
        assert!(phantom("you") && phantom(" Thank you. ") && phantom("Thanks for watching!"));
        assert!(!phantom("thank you, now start a timer") && !phantom("note: call Tariro"));
        assert_eq!(loudness(&[]), 0.0);
        assert!((loudness(&[0.5, -0.5, 0.5, -0.5]) - 0.5).abs() < 1e-6);
    }

    #[test]
    fn spoken_commands_are_heard_as_typed_ones() {
        use crate::command::{Command, parse};
        assert_eq!(parse(&as_typed("Note, call Tariro about the invoice.")), Command::Note("call Tariro about the invoice".into()));
        assert_eq!(parse(&as_typed("To do, send the report.")), Command::Todo("send the report".into()));
        assert_eq!(parse(&as_typed("Sticky: standup at ten")), Command::Sticky("standup at ten".into()));
        assert!(matches!(parse(&as_typed("Start a Pomodoro for 25 minutes.")), Command::Focus { minutes: 25, .. }), "{:?}", parse(&as_typed("Start a Pomodoro for 25 minutes.")));
        assert_eq!(parse(&as_typed("Stop.")), Command::StopTimer);
        // Not a command: said as it was, question mark and all, for the agent.
        assert_eq!(as_typed("Notes on the invoice, where are they?"), "Notes on the invoice, where are they?");
        assert!(matches!(parse(&as_typed("What should I work on next?")), Command::Ask(_)));
    }

    #[test]
    fn transcripts_are_tidied() {
        assert_eq!(clean(" Start a pomodoro\n for 25 minutes. ").as_deref(), Some("Start a pomodoro for 25 minutes."));
        assert_eq!(clean("[BLANK_AUDIO]"), None);
        assert_eq!(clean(" (music) [inaudible] ... "), None);
        assert_eq!(clean("[noise] note: call Tariro (laughs)").as_deref(), Some("note: call Tariro"));
    }

    #[test]
    fn the_model_file_is_checked_before_use() {
        assert!(is_ggml(b"lmgg") && !is_ggml(b"<htm"));
        let dir = std::env::temp_dir().join(format!("workmate-voice-{}", std::process::id()));
        let path = model_path(&dir);
        assert!(path.ends_with("voice/ggml-base.bin"));
        assert!(!model_ready(&path), "not there yet");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"lmgg and then far too little").unwrap();
        assert!(!model_ready(&path), "a cut-off download is not a model");
        std::fs::remove_dir_all(&dir).ok();
    }
}
