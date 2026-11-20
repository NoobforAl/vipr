//! ViPr engine library.
//!
//! Phase 1 contains the model registry and the downloader. Audio, ASR, diarization,
//! refine, translate and export stages are added in later phases (see PLAN.md).

mod ai;
mod media;
mod models;
mod store;
mod subs;
mod text;

// The folders above only organise the files. Every module is still reached as `engine::<module>`
// (and `crate::<module>` inside this crate), so the groups can change without touching callers.
pub use ai::{chapters, compare, openrouter, prompts, translate};
pub use media::{audio, cuts, diar};
pub use models::{download, registry, tools};
pub use store::{fsio, history, marks, profiles, project, settings, voices, workspace};
pub use subs::{style, subalign, subparse, subtitles};
pub use text::{diff, lang, sanitize, transcript};

/// Folder name under the per-user data / config dirs (`%LOCALAPPDATA%\ViPr`, ...).
pub const APP_DIR_NAME: &str = "ViPr";

pub use gpu_detect;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("io error on {path}: {source}")]
    Io {
        path: String,
        source: std::io::Error,
    },
    #[error("invalid registry {path}: {msg}")]
    Registry { path: String, msg: String },
    #[error("invalid data in {path}: {msg}")]
    Json { path: String, msg: String },
    #[error("audio: {0}")]
    Audio(String),
    #[error("unknown model id '{0}'")]
    UnknownModel(String),
    #[error("model '{0}' is a local file and cannot be downloaded")]
    NotDownloadable(String),
    #[error("download failed: {0}")]
    Http(String),
    #[error("sha256 mismatch for {id}: expected {expected}, got {actual}")]
    HashMismatch {
        id: String,
        expected: String,
        actual: String,
    },
}

pub type Result<T> = std::result::Result<T, Error>;

pub(crate) fn io_err(path: &std::path::Path) -> impl FnOnce(std::io::Error) -> Error + '_ {
    move |source| Error::Io {
        path: path.display().to_string(),
        source,
    }
}
