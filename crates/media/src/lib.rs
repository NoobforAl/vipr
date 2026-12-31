//! Everything ViPr does with video and sound beyond its built-in audio decoders, through FFmpeg's libraries
//! linked into the program. There is no `ffmpeg.exe` to find or start.
//!
//! | Need | Call |
//! |---|---|
//! | What a file holds | [`probe`] |
//! | Can it be transcribed | [`can_read_audio`] |
//! | Its sound for speech recognition | [`decode_to_mono_16k`], or a [`Job::Wav`] |
//! | Playback | [`VideoReader`], [`AudioReader`] |
//! | A subtitled still | [`preview_frame`] |
//! | Export | [`Job::Export`], run by [`run_job_file`] in a process of its own |
//!
//! **Where each runs.** Probing, playback and the preview run inside the app. Exports and WAV decoding are
//! [`Job`]s: the app writes one as JSON and starts itself (`vipr --media-job <job.json>`), so cancelling is
//! killing that process, a crash does not take the window with it, stderr is the log and stdout the progress.
//!
//! **Times** are seconds (or microseconds in the job's progress) from where the file starts, whatever its own
//! clock says, as for `ffmpeg -ss`.
//!
//! **Building.** FFmpeg comes from vcpkg as static libraries: `scripts/setup-ffmpeg.ps1` once.

mod audio;
mod ff;
mod graph;
mod job;
mod mux;
mod preview;
mod probe;
mod reader;
mod source;
mod transcode;

#[cfg(test)]
mod tests;

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Once;
use std::sync::atomic::{AtomicBool, Ordering};

use ffmpeg_next::ffi;

pub use audio::{can_read_audio, decode_to_mono_16k};
pub use job::{
    AudioTracks, EncoderSettings, Export, Filters, Job, SubtitleTrack, run_job, run_job_file,
    run_job_with,
};
pub use preview::preview_frame;
pub use probe::{AudioTrack, Probe, probe};
pub use reader::{AudioReader, VideoFormat, VideoReader};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The file could not be opened or is not media. The reason is FFmpeg's (`No such file or directory`,
    /// `Invalid data found when processing input`, ...).
    #[error("Error opening input file {}: {reason}", path.display())]
    Open { path: PathBuf, reason: String },
    #[error("Stream map '0:v:0' matches no streams. {} has no picture", .0.display())]
    NoVideo(PathBuf),
    #[error("Stream map '0:a:0' matches no streams. {} has no sound", .0.display())]
    NoAudio(PathBuf),
    #[error("Cancelled")]
    Cancelled,
    #[error("{0}")]
    Ffmpeg(String),
}

pub type Result<T> = std::result::Result<T, Error>;

/// Tells readers and jobs in other threads to stop. Clones share the flag.
#[derive(Debug, Clone, Default)]
pub struct Cancel(Arc<AtomicBool>);

impl Cancel {
    pub fn new() -> Self {
        Self::default()
    }

    /// Stop whatever holds this, a read that is waiting on the disk or network included.
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Relaxed);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }

    fn flag(&self) -> &AtomicBool {
        &self.0
    }
}

impl From<Arc<AtomicBool>> for Cancel {
    fn from(flag: Arc<AtomicBool>) -> Self {
        Self(flag)
    }
}

/// Set FFmpeg up once: only its errors are printed. [`run_job`] turns the log up for its own process.
fn init() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        // SAFETY: sets one number
        unsafe { ffi::av_log_set_level(ffi::AV_LOG_ERROR) };
    });
}

/// For the app's own process, which has nowhere to print: not even FFmpeg's errors, which a damaged file repeats for
/// every packet. Callers still get what went wrong as a value. A job's process turns its log up again.
pub fn quiet_log() {
    init();
    // SAFETY: sets one number
    unsafe { ffi::av_log_set_level(ffi::AV_LOG_FATAL) };
}

/// Is this encoder part of the build? A hardware one can be and still not open on this computer.
pub fn has_encoder(name: &str) -> bool {
    mux::find_encoder(name).is_ok()
}

/// The FFmpeg build that is linked in, e.g. `9.1`.
pub fn ffmpeg_version() -> String {
    // SAFETY: a static string
    unsafe { ff::string(ffi::av_version_info()) }.unwrap_or_default()
}
