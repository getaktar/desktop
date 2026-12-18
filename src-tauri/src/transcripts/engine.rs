//! whisper.cpp through whisper-rs (docs/local-transcripts.md, "Engines"):
//! the model in the app's data folder, on the CPU, at most half the cores
//! so the PC stays usable. Built with the `local-transcripts` feature.

use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use super::vtt::Segment;

/// What the engine heard: segments and the language (whisper's code).
pub struct Heard {
    pub segments: Vec<Segment>,
    pub language: String,
}

/// Whether this build and CPU can run the model: built with the feature
/// and, on x86-64, a CPU with the SSE4.2, AVX2, BMI2, FMA and F16C the
/// library is built for (GGML_NATIVE=OFF, see .cargo/config.toml).
pub fn available() -> bool {
    #[cfg(target_arch = "x86_64")]
    {
        cfg!(feature = "local-transcripts")
            && std::arch::is_x86_feature_detected!("sse4.2")
            && std::arch::is_x86_feature_detected!("avx2")
            && std::arch::is_x86_feature_detected!("bmi2")
            && std::arch::is_x86_feature_detected!("fma")
            && std::arch::is_x86_feature_detected!("f16c")
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        cfg!(feature = "local-transcripts")
    }
}

#[cfg_attr(not(feature = "local-transcripts"), allow(dead_code))]
fn threads() -> i32 {
    let cores = std::thread::available_parallelism().map_or(2, |count| count.get());
    (cores / 2).clamp(1, 8) as i32
}

/// Transcribes 16 kHz mono samples. `language`: a whisper code, none for
/// Automatic. `progress` gets 0 to 100.
#[cfg(feature = "local-transcripts")]
pub fn transcribe(model: &Path, samples: &[f32], language: Option<&str>, cancel: Arc<AtomicBool>, progress: impl FnMut(i32) + 'static) -> Result<Heard, String> {
    use whisper_rs::{FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters};
    whisper_rs::install_logging_hooks();
    let context = WhisperContext::new_with_params(model, WhisperContextParameters::default()).map_err(|error| error.to_string())?;
    let mut state = context.create_state().map_err(|error| error.to_string())?;
    let mut params = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
    params.set_n_threads(threads());
    params.set_language(Some(language.unwrap_or("auto")));
    params.set_print_progress(false);
    params.set_print_realtime(false);
    params.set_print_timestamps(false);
    params.set_print_special(false);
    params.set_suppress_blank(true);
    params.set_progress_callback_safe(progress);
    let aborted = cancel.clone();
    // Boxed on purpose: whisper-rs 0.16's trampoline reads the user data
    // as the closure's own type while it stores a `Box<dyn FnMut>`, so a
    // plain closure is read wrongly (whisper_full then aborts with -6). With
    // the closure type being that box, both agree.
    let abort: Box<dyn FnMut() -> bool> = Box::new(move || aborted.load(std::sync::atomic::Ordering::Relaxed));
    params.set_abort_callback_safe(abort);
    let result = state.full(params, samples);
    if cancel.load(std::sync::atomic::Ordering::Relaxed) {
        return Err("cancelled".into());
    }
    result.map_err(|error| error.to_string())?;
    let detected = whisper_rs::get_lang_str(state.full_lang_id_from_state()).unwrap_or("en").to_string();
    let segments = state
        .as_iter()
        .filter_map(|segment| {
            let text = segment.to_str_lossy().ok()?.trim().to_string();
            // Centiseconds.
            Some(Segment { start: segment.start_timestamp() as f64 / 100.0, end: segment.end_timestamp() as f64 / 100.0, text })
        })
        .filter(|segment| !is_marker(&segment.text))
        .collect();
    Ok(Heard { segments, language: language.map_or(detected, str::to_string) })
}

#[cfg(not(feature = "local-transcripts"))]
pub fn transcribe(_model: &Path, _samples: &[f32], _language: Option<&str>, _cancel: Arc<AtomicBool>, _progress: impl FnMut(i32) + 'static) -> Result<Heard, String> {
    Err("This build has no speech model".into())
}

/// Whisper's own markers for silence and noise ("[BLANK_AUDIO]",
/// "(music)"), which aren't captions.
#[cfg_attr(not(feature = "local-transcripts"), allow(dead_code))]
pub fn is_marker(text: &str) -> bool {
    let text = text.trim();
    text.is_empty() || ((text.starts_with('[') && text.ends_with(']')) || (text.starts_with('(') && text.ends_with(')'))) && !text[1..text.len() - 1].contains(['[', '('])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markers_are_not_captions() {
        assert!(is_marker("[BLANK_AUDIO]") && is_marker(" (music) ") && is_marker(""));
        assert!(!is_marker("Hello [world]") && !is_marker("(a) and (b)"));
    }

    /// End to end: downloads the model (checked against its pin) into
    /// AKTAR_TEST_MODEL_DIR, decodes AKTAR_TEST_SPEECH and prints the VTT.
    /// `cargo test --lib speech_end_to_end -- --ignored --nocapture`.
    #[test]
    #[ignore]
    #[cfg(feature = "local-transcripts")]
    fn speech_end_to_end() {
        let folder = std::path::PathBuf::from(std::env::var("AKTAR_TEST_MODEL_DIR").expect("AKTAR_TEST_MODEL_DIR"));
        let speech = std::path::PathBuf::from(std::env::var("AKTAR_TEST_SPEECH").expect("AKTAR_TEST_SPEECH"));
        if !super::super::model::is_ready(&folder) {
            let cancel = AtomicBool::new(false);
            tauri::async_runtime::block_on(super::super::model::download(&folder, &cancel, |_| {})).expect("the model downloads");
        }
        assert!(super::super::model::is_ready(&folder));
        let samples = super::super::audio::decode(&speech, &AtomicBool::new(false)).expect("the speech decodes");
        let started = std::time::Instant::now();
        let heard = transcribe(&super::super::model::path(&folder), &samples, None, Arc::default(), |_| {}).expect("it transcribes");
        let file = super::super::vtt::write(&heard.segments);
        println!("{} in {:?}, language {}\n{file}", speech.display(), started.elapsed(), heard.language);
        assert!(!heard.segments.is_empty());
    }
}
