//! Voice input: the microphone, and speech to text on this machine.
//!
//! The parts, each usable on its own:
//!
//! - [`Recording`]: the microphone, open from [`Recording::start`] until [`Recording::finish`],
//!   which returns what was heard as Whisper wants it (one channel, 16 kHz).
//! - [`Capture`]: both sides of a call, for as long as it lasts: the microphone and the sound
//!   the computer is playing, handed over a piece at a time.
//! - [`microphone_users`]: which other apps have the microphone open, to notice a call.
//! - [`calendar`]: the meetings the user's calendar says are about to start.
//! - [`Listener`]: Whisper. Loads the model once, then turns recordings into text.
//! - [`download_model`]: fetches the model file, on the user's say-so.
//!
//! Nothing is written to disk but the model, and nothing is sent anywhere: the only network
//! use is that one download.

pub mod calendar;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, mpsc};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use workmate_core::voice;

/// Stop recording after this long whatever the key is doing: a stuck key must not fill memory.
const LONGEST: std::time::Duration = std::time::Duration::from_secs(120);

/// An open microphone. Audio is kept in memory only.
pub struct Recording {
    stop: mpsc::Sender<()>,
    heard: std::thread::JoinHandle<Result<Vec<f32>, String>>,
}

impl Recording {
    /// Opens the default microphone and starts keeping what it hears. Returns once the stream
    /// is running, or with the reason it could not be opened.
    pub fn start() -> Result<Recording, String> {
        let (stop, stopped) = mpsc::channel::<()>();
        let (ready, is_ready) = mpsc::channel::<Result<(), String>>();
        // The stream cannot move between threads on every platform, so it lives and dies here.
        let heard = std::thread::Builder::new()
            .name("microphone".into())
            .spawn(move || {
                let samples = Arc::new(Mutex::new(Vec::<f32>::new()));
                let (stream, channels, rate) = match open(samples.clone()) {
                    Ok(opened) => opened,
                    Err(why) => {
                        ready.send(Err(why.clone())).ok();
                        return Err(why);
                    }
                };
                ready.send(Ok(())).ok();
                stopped.recv_timeout(LONGEST).ok();
                drop(stream);
                let samples = std::mem::take(&mut *samples.lock().unwrap_or_else(|e| e.into_inner()));
                Ok(voice::for_whisper(&samples, channels, rate))
            })
            .map_err(|e| e.to_string())?;
        match is_ready.recv_timeout(std::time::Duration::from_secs(5)) {
            Ok(Ok(())) => Ok(Recording { stop, heard }),
            Ok(Err(why)) => Err(why),
            Err(_) => Err("the microphone did not start in time".into()),
        }
    }

    /// Closes the microphone and returns what was heard, at 16 kHz in one channel.
    pub fn finish(self) -> Result<Vec<f32>, String> {
        self.stop.send(()).ok();
        self.heard.join().map_err(|_| "the microphone thread failed".to_owned())?
    }
}

fn open(samples: Arc<Mutex<Vec<f32>>>) -> Result<(cpal::Stream, u16, u32), String> {
    let device = cpal::default_host().default_input_device().ok_or("no microphone was found")?;
    let supported = device.default_input_config().map_err(|e| format!("the microphone could not be read: {e}"))?;
    open_on(&device, supported, samples, "the microphone")
}

/// Starts reading `device` into `samples`. `what` names it in an error.
fn open_on(device: &cpal::Device, supported: cpal::SupportedStreamConfig, samples: Arc<Mutex<Vec<f32>>>, what: &'static str) -> Result<(cpal::Stream, u16, u32), String> {
    let format = supported.sample_format();
    let config: cpal::StreamConfig = supported.config();
    let (channels, rate) = (config.channels as u16, u32::from(config.sample_rate));
    let failed = move |e| eprintln!("workmate: {what}: {e}");
    fn keep<T: cpal::SizedSample>(samples: Arc<Mutex<Vec<f32>>>) -> impl FnMut(&[T], &cpal::InputCallbackInfo) + Send + 'static
    where
        f32: cpal::FromSample<T>,
    {
        move |data, _| {
            if let Ok(mut kept) = samples.lock() {
                kept.extend(data.iter().map(|s| <f32 as cpal::FromSample<T>>::from_sample_(*s)));
            }
        }
    }
    let stream = match format {
        cpal::SampleFormat::F32 => device.build_input_stream(config, keep::<f32>(samples), failed, None),
        cpal::SampleFormat::I16 => device.build_input_stream(config, keep::<i16>(samples), failed, None),
        cpal::SampleFormat::U16 => device.build_input_stream(config, keep::<u16>(samples), failed, None),
        cpal::SampleFormat::I32 => device.build_input_stream(config, keep::<i32>(samples), failed, None),
        other => return Err(format!("the sample format of {what} ({other}) is not supported")),
    }
    .map_err(|e| format!("{what} could not be opened: {e}"))?;
    stream.play().map_err(|e| format!("{what} could not be started: {e}"))?;
    Ok((stream, channels, rate))
}

/// One side of a call as it arrives: raw frames, and the shape they come in.
#[derive(Clone, Default)]
struct Side {
    samples: Arc<Mutex<Vec<f32>>>,
    channels: u16,
    rate: u32,
}

impl Side {
    /// What has arrived since the last call, as Whisper wants it.
    fn drain(&self) -> Vec<f32> {
        let raw = std::mem::take(&mut *self.samples.lock().unwrap_or_else(|e| e.into_inner()));
        voice::for_whisper(&raw, self.channels, self.rate)
    }
}

/// Both sides of a call, open until dropped: the microphone, and the sound this computer is
/// playing (everyone else). Audio is handed over in pieces by [`Capture::drain`] and kept
/// nowhere.
///
/// The computer's sound is read the way OpenWhispr reads it: on macOS 14.6 and later through a
/// Core Audio process tap on the output device, on Windows through WASAPI loopback. Where that
/// cannot be done the capture still opens, with the microphone alone, and
/// [`Capture::system_problem`] says why.
pub struct Capture {
    stop: mpsc::Sender<()>,
    thread: Option<std::thread::JoinHandle<()>>,
    microphone: Side,
    system: Option<Side>,
    /// Why the other side of the call cannot be heard, if it cannot.
    pub system_problem: Option<String>,
}

impl Capture {
    pub fn start() -> Result<Capture, String> {
        let (stop, stopped) = mpsc::channel::<()>();
        type Opened = Result<(Side, Result<Side, String>), String>;
        let (ready, is_ready) = mpsc::channel::<Opened>();
        // The streams cannot move between threads on every platform, so they live and die here.
        let thread = std::thread::Builder::new()
            .name("meeting-audio".into())
            .spawn(move || {
                let mut microphone = Side::default();
                let mic_stream = match open(microphone.samples.clone()) {
                    Ok((stream, channels, rate)) => {
                        (microphone.channels, microphone.rate) = (channels, rate);
                        stream
                    }
                    Err(why) => return drop(ready.send(Err(why))),
                };
                let mut system = Side::default();
                let system_stream = open_system(system.samples.clone()).map(|(stream, channels, rate)| {
                    (system.channels, system.rate) = (channels, rate);
                    stream
                });
                let (system_stream, system) = match system_stream {
                    Ok(stream) => (Some(stream), Ok(system)),
                    Err(why) => (None, Err(why)),
                };
                ready.send(Ok((microphone, system))).ok();
                stopped.recv().ok();
                drop((mic_stream, system_stream));
            })
            .map_err(|e| e.to_string())?;
        // The first time, macOS asks the user twice here (the microphone, then system audio),
        // and waits for the answers.
        match is_ready.recv_timeout(std::time::Duration::from_secs(90)) {
            Ok(Ok((microphone, system))) => {
                let (system, system_problem) = match system {
                    Ok(side) => (Some(side), None),
                    Err(why) => (None, Some(why)),
                };
                Ok(Capture { stop, thread: Some(thread), microphone, system, system_problem })
            }
            Ok(Err(why)) => Err(why),
            Err(_) => Err("the microphone did not start in time".into()),
        }
    }

    /// What has been heard since the last call: (the microphone, the computer's sound), each at
    /// 16 kHz in one channel.
    pub fn drain(&self) -> (Vec<f32>, Vec<f32>) {
        (self.microphone.drain(), self.system.as_ref().map(Side::drain).unwrap_or_default())
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        self.stop.send(()).ok();
        if let Some(thread) = self.thread.take() {
            thread.join().ok();
        }
    }
}

/// Opens the sound this computer is playing as if it were a microphone.
fn open_system(samples: Arc<Mutex<Vec<f32>>>) -> Result<(cpal::Stream, u16, u32), String> {
    if !cfg!(any(target_os = "macos", target_os = "windows")) {
        return Err("hearing the computer's own sound is not built for this system yet".into());
    }
    let device = cpal::default_host().default_output_device().ok_or("no loudspeaker or headphones were found")?;
    // cpal records an output device through a tap, but only one that is not a microphone as
    // well: a headset that is both would be opened as its microphone, and the user heard twice.
    if cfg!(target_os = "macos") && device.supports_input() {
        return Err("the headset in use is one device for both sound and microphone, and its sound cannot be tapped. Play the call through the Mac's speakers or other headphones".into());
    }
    let supported = device.default_output_config().map_err(|e| format!("the computer's sound could not be read: {e}"))?;
    open_on(&device, supported, samples, "the computer's sound")
}

/// The bundle id of every other process that has a microphone open right now. A calling app
/// among them means a call is under way. Empty where the system cannot say (before macOS 14.2,
/// and off macOS for now).
pub fn microphone_users() -> Vec<String> {
    mic_users::list()
}

#[cfg(not(target_os = "macos"))]
mod mic_users {
    pub fn list() -> Vec<String> {
        Vec::new()
    }
}

/// Core Audio keeps an object for each process that uses sound, and says of each whether it is
/// recording. This is how OpenWhispr's `macos-mic-listener` tells that a call has started.
#[cfg(target_os = "macos")]
mod mic_users {
    use std::ffi::c_void;
    use std::ptr::NonNull;

    use objc2_core_audio::{
        AudioObjectGetPropertyData, AudioObjectGetPropertyDataSize, AudioObjectID, AudioObjectPropertyAddress, kAudioHardwarePropertyProcessObjectList,
        kAudioObjectPropertyElementMain, kAudioObjectPropertyScopeGlobal, kAudioObjectSystemObject, kAudioProcessPropertyBundleID,
        kAudioProcessPropertyIsRunningInput, kAudioProcessPropertyPID,
    };
    use objc2_core_foundation::{CFRetained, CFString};

    fn address(selector: u32) -> AudioObjectPropertyAddress {
        AudioObjectPropertyAddress { mSelector: selector, mScope: kAudioObjectPropertyScopeGlobal, mElement: kAudioObjectPropertyElementMain }
    }

    /// Reads a fixed-size property into `value`. `false` if the object has no such property.
    fn read<T>(object: AudioObjectID, selector: u32, value: &mut T) -> bool {
        let (address, mut size) = (address(selector), size_of::<T>() as u32);
        // SAFETY: every pointer is to a live local, and `size` is the size of what `value` points at.
        let status = unsafe { AudioObjectGetPropertyData(object, NonNull::from(&address), 0, std::ptr::null(), NonNull::from(&mut size), NonNull::from(value).cast::<c_void>()) };
        status == 0 && size as usize == size_of::<T>()
    }

    pub fn list() -> Vec<String> {
        let system = kAudioObjectSystemObject as AudioObjectID;
        let (listing, mut size) = (address(kAudioHardwarePropertyProcessObjectList), 0u32);
        // SAFETY: the pointers are to live locals.
        if unsafe { AudioObjectGetPropertyDataSize(system, NonNull::from(&listing), 0, std::ptr::null(), NonNull::from(&mut size)) } != 0 || size == 0 {
            return Vec::new();
        }
        let mut processes = vec![0 as AudioObjectID; size as usize / size_of::<AudioObjectID>()];
        let Some(into) = NonNull::new(processes.as_mut_ptr()) else { return Vec::new() };
        // SAFETY: `processes` has room for `size` bytes, and Core Audio writes back how many it used.
        if unsafe { AudioObjectGetPropertyData(system, NonNull::from(&listing), 0, std::ptr::null(), NonNull::from(&mut size), into.cast::<c_void>()) } != 0 {
            return Vec::new();
        }
        processes.truncate(size as usize / size_of::<AudioObjectID>());
        let me = std::process::id() as i32;
        let mut using = Vec::new();
        for process in processes {
            let (mut recording, mut pid) = (0u32, 0i32);
            if !read(process, kAudioProcessPropertyIsRunningInput, &mut recording) || recording == 0 {
                continue;
            }
            if !read(process, kAudioProcessPropertyPID, &mut pid) || pid == me {
                continue;
            }
            let mut name: *const CFString = std::ptr::null();
            if !read(process, kAudioProcessPropertyBundleID, &mut name) {
                continue;
            }
            // SAFETY: Core Audio hands back a string the caller owns (the "get" rule does not
            // apply to audio object properties), so taking it over here releases it once.
            if let Some(name) = NonNull::new(name.cast_mut()).map(|name| unsafe { CFRetained::from_raw(name) }) {
                let name = name.to_string();
                if !name.is_empty() {
                    using.push(name);
                }
            }
        }
        using
    }
}

/// Below this level a recording is background, not someone speaking into the microphone.
const QUIET: f32 = 0.02;

/// A segment Whisper thinks is this likely to hold no speech is dropped.
const NOBODY_SPOKE: f32 = 0.6;

/// Whisper, with its model loaded. Loading takes a moment, so keep one for the app's life.
pub struct Listener {
    context: whisper_rs::WhisperContext,
}

impl Listener {
    pub fn load(model: &Path) -> Result<Listener, String> {
        if !voice::model_ready(model) {
            return Err("the speech model is missing or incomplete".into());
        }
        // whisper.cpp prints a great deal to stderr unless told to route it through hooks.
        whisper_rs::install_logging_hooks();
        let context = whisper_rs::WhisperContext::new_with_params(model, whisper_rs::WhisperContextParameters::default())
            .map_err(|e| format!("the speech model could not be loaded: {e}"))?;
        Ok(Listener { context })
    }

    /// Turns a 16 kHz, one-channel recording into text. `Ok(None)` means no words were heard.
    pub fn transcribe(&self, samples: &[f32]) -> Result<Option<String>, String> {
        if voice::unusable(samples).is_some() {
            return Ok(None);
        }
        let quiet = voice::loudness(samples) < QUIET;
        let samples = voice::padded(samples.to_vec());
        let mut state = self.context.create_state().map_err(|e| e.to_string())?;
        let mut params = whisper_rs::FullParams::new(whisper_rs::SamplingStrategy::Greedy { best_of: 1 });
        params.set_language(Some("en"));
        params.set_no_context(true);
        params.set_no_timestamps(true);
        params.set_suppress_blank(true);
        params.set_suppress_nst(true);
        params.set_print_special(false);
        params.set_print_progress(false);
        params.set_print_realtime(false);
        params.set_print_timestamps(false);
        let threads = std::thread::available_parallelism().map_or(4, |n| n.get().min(8));
        params.set_n_threads(threads as i32);
        state.full(params, &samples).map_err(|e| format!("transcription failed: {e}"))?;
        // Given noise or silence Whisper still writes something ("you", "Thank you."), but it
        // also says how likely it is that nobody spoke. Those segments are left out.
        let text: String = state
            .as_iter()
            .filter(|segment| segment.no_speech_probability() < NOBODY_SPOKE)
            .filter_map(|segment| segment.to_str_lossy().ok().map(|s| s.into_owned()))
            .collect::<Vec<_>>()
            .join(" ");
        Ok(voice::clean(&text).filter(|text| !(quiet && voice::phantom(text))))
    }
}

/// Downloads the speech model to `to`, reporting megabytes received as it goes. The file
/// appears under its real name only when it is complete and looks like a model.
pub fn download_model(to: &Path, mut progress: impl FnMut(u64)) -> Result<(), String> {
    use std::io::{Read, Write};
    let folder = to.parent().ok_or("the model has nowhere to go")?;
    std::fs::create_dir_all(folder).map_err(|e| e.to_string())?;
    let part: PathBuf = to.with_extension("part");
    let response = ureq::get(voice::MODEL_URL).timeout(std::time::Duration::from_secs(1800)).call().map_err(|e| format!("the download could not start: {e}"))?;
    let mut body = response.into_reader();
    let mut file = std::fs::File::create(&part).map_err(|e| e.to_string())?;
    let (mut buffer, mut received, mut reported) = (vec![0u8; 1 << 16], 0u64, 0u64);
    loop {
        let read = body.read(&mut buffer).map_err(|e| format!("the download was cut off: {e}"))?;
        if read == 0 {
            break;
        }
        file.write_all(&buffer[..read]).map_err(|e| e.to_string())?;
        received += read as u64;
        if received / 4_000_000 != reported {
            reported = received / 4_000_000;
            progress(received / 1_000_000);
        }
    }
    file.sync_all().map_err(|e| e.to_string())?;
    drop(file);
    if !voice::model_ready(&part) {
        std::fs::remove_file(&part).ok();
        return Err("what was downloaded is not the speech model. Try again.".into());
    }
    std::fs::rename(&part, to).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Reads a 16-bit PCM WAV file: (samples, channels, rate).
    fn wav(path: &Path) -> (Vec<f32>, u16, u32) {
        let bytes = std::fs::read(path).expect("the wav file");
        let word = |at: usize| u16::from_le_bytes([bytes[at], bytes[at + 1]]);
        let long = |at: usize| u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]]);
        let (mut at, mut channels, mut rate) = (12, 1, voice::RATE);
        loop {
            let (name, size) = (&bytes[at..at + 4], long(at + 4) as usize);
            if name == b"fmt " {
                (channels, rate) = (word(at + 10), long(at + 12));
                assert_eq!((word(at + 8), word(at + 22)), (1, 16), "16-bit PCM");
            } else if name == b"data" {
                let data = &bytes[at + 8..(at + 8 + size).min(bytes.len())];
                return (data.chunks_exact(2).map(|b| f32::from(i16::from_le_bytes([b[0], b[1]])) / 32768.0).collect(), channels, rate);
            }
            at += 8 + size + size % 2;
        }
    }

    /// Asking who has the microphone open needs no permission and must never fail loudly.
    #[test]
    fn microphone_users_can_be_listed() {
        let using = microphone_users();
        println!("on the microphone: {using:?}");
        assert!(using.iter().all(|id| !id.is_empty()));
    }

    /// Both sides of a call for a few seconds: play something while this runs and the second
    /// level rises. Needs microphone permission, and on macOS system audio permission.
    #[test]
    #[ignore = "opens the microphone and taps the computer's sound"]
    fn both_sides_of_a_call_are_heard() {
        let capture = Capture::start().expect("the microphone opens");
        println!("system: {:?}", capture.system_problem);
        std::thread::sleep(std::time::Duration::from_secs(4));
        let (me, them) = capture.drain();
        println!("me: {} samples at level {:.4}; them: {} samples at level {:.4}", me.len(), voice::loudness(&me), them.len(), voice::loudness(&them));
        assert!((48_000..80_000).contains(&me.len()), "{}", me.len());
        if capture.system_problem.is_none() {
            assert!((48_000..80_000).contains(&them.len()), "{}", them.len());
        }
    }

    /// A meeting's path but the capture: a recording with pauses in it is cut into utterances
    /// as it arrives, and each becomes a line. Set WORKMATE_VOICE_MODEL and WORKMATE_VOICE_WAV
    /// (a 16-bit WAV of several sentences with pauses between them).
    #[test]
    #[ignore = "needs the speech model and a recording"]
    fn a_recorded_conversation_becomes_a_transcript() {
        use workmate_core::meeting::{Chunker, Speaker, Transcript};
        let listener = Listener::load(Path::new(&std::env::var("WORKMATE_VOICE_MODEL").expect("WORKMATE_VOICE_MODEL"))).expect("the model loads");
        let (samples, channels, rate) = wav(Path::new(&std::env::var("WORKMATE_VOICE_WAV").expect("WORKMATE_VOICE_WAV")));
        let samples = voice::for_whisper(&samples, channels, rate);
        let (mut chunker, mut transcript) = (Chunker::default(), Transcript::default());
        let mut chunks: Vec<_> = samples.chunks(voice::RATE as usize / 2).flat_map(|piece| chunker.push(piece)).collect();
        chunks.extend(chunker.flush());
        for chunk in &chunks {
            if let Some(text) = listener.transcribe(&chunk.samples).expect("it transcribes") {
                transcript.add(chunk.at_ms, Speaker::Them, &text);
            }
        }
        println!("{} utterances:\n{}", chunks.len(), transcript.text());
        assert!(chunks.len() >= 2, "cut at the pauses");
        let heard = transcript.text().to_lowercase();
        if let Ok(expected) = std::env::var("WORKMATE_VOICE_EXPECT") {
            assert!(expected.to_lowercase().split(',').all(|word| heard.contains(word.trim())), "{heard}");
        }
    }

    /// The whole path but the microphone: fetch the model if it is missing, then transcribe a
    /// recording of a sentence. Set WORKMATE_VOICE_MODEL (where the model is or should go) and
    /// WORKMATE_VOICE_WAV (a 16-bit WAV of speech), and optionally WORKMATE_VOICE_EXPECT (words the
    /// transcript must contain, comma separated).
    #[test]
    #[ignore = "downloads the speech model (about 148 MB) and needs a recording"]
    fn a_spoken_sentence_becomes_its_words() {
        let model = PathBuf::from(std::env::var("WORKMATE_VOICE_MODEL").expect("WORKMATE_VOICE_MODEL"));
        if !voice::model_ready(&model) {
            download_model(&model, |megabytes| println!("{megabytes} MB")).expect("the model downloads");
        }
        let (samples, channels, rate) = wav(Path::new(&std::env::var("WORKMATE_VOICE_WAV").expect("WORKMATE_VOICE_WAV")));
        let samples = voice::for_whisper(&samples, channels, rate);
        assert_eq!(voice::unusable(&samples), None);
        let listener = Listener::load(&model).expect("the model loads");
        let started = std::time::Instant::now();
        let heard = listener.transcribe(&samples).expect("it transcribes").expect("some words");
        println!("heard in {:?}: {heard}", started.elapsed());
        let heard = heard.to_lowercase();
        if let Ok(expected) = std::env::var("WORKMATE_VOICE_EXPECT") {
            assert!(expected.to_lowercase().split(',').all(|word| heard.contains(word.trim())), "{heard}");
        }
        // Silence is not turned into words.
        assert_eq!(listener.transcribe(&vec![0.0; 32_000]).expect("it runs"), None);
        // Nor is room noise.
        let mut seed = 7u32;
        let hiss: Vec<f32> = (0..48_000).map(|_| { seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223); (seed >> 8) as f32 / 8_388_608.0 * 0.01 - 0.01 }).collect();
        assert_eq!(listener.transcribe(&hiss).expect("it runs"), None);
    }
}
