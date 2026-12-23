//! Voice input: the microphone, and speech to text on this machine.
//!
//! Three parts, each usable on its own:
//!
//! - [`Recording`]: the microphone, open from [`Recording::start`] until [`Recording::finish`],
//!   which returns what was heard as Whisper wants it (one channel, 16 kHz).
//! - [`Listener`]: Whisper. Loads the model once, then turns recordings into text.
//! - [`download_model`]: fetches the model file, on the user's say-so.
//!
//! Nothing is written to disk but the model, and nothing is sent anywhere: the only network
//! use is that one download.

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
    let format = supported.sample_format();
    let config: cpal::StreamConfig = supported.config();
    let (channels, rate) = (config.channels as u16, u32::from(config.sample_rate));
    let failed = |e| eprintln!("workmate: microphone: {e}");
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
        other => return Err(format!("the microphone's sample format ({other}) is not supported")),
    }
    .map_err(|e| format!("the microphone could not be opened: {e}"))?;
    stream.play().map_err(|e| format!("the microphone could not be started: {e}"))?;
    Ok((stream, channels, rate))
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
