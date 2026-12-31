//! The long work, described as data so it can be handed to a process of its own.
//!
//! The app writes a [`Job`] as JSON and starts itself as `vipr --media-job <job.json>`, which calls
//! [`run_job_file`]. That keeps what running ffmpeg.exe gave: cancel by killing the process, a crash that
//! doesn't close the window, and stderr as the export's log.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use ffmpeg_next::ffi;
use serde::{Deserialize, Serialize};

use crate::{Cancel, Error, Result, audio, transcode};

/// How often progress is printed.
const PROGRESS_EVERY: Duration = Duration::from_millis(500);

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[expect(clippy::large_enum_variant, reason = "one is made per export")]
pub enum Job {
    /// Make a video or sound file from one recording, or from several joined.
    Export(Export),
    /// Decode a recording's first audio track to a mono 16 kHz float WAV, for the speech recognition workers.
    Wav { input: PathBuf, output: PathBuf },
}

/// An encoder and its options, as `-c:v libx264 -preset veryfast -crf 21` names them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EncoderSettings {
    pub name: String,
    pub options: Vec<(String, String)>,
}

impl EncoderSettings {
    pub fn new(name: &str) -> Self {
        Self {
            name: name.to_string(),
            options: Vec::new(),
        }
    }

    /// Add an option by its ffmpeg name, without the dash: `preset`, `crf`, `cq`, `b` (bit rate, `192k`), `q`
    /// (quality scale, as `-q:a`), `tag`, ...
    pub fn option(mut self, key: &str, value: impl ToString) -> Self {
        self.options.push((key.to_string(), value.to_string()));
        self
    }

    /// Read ffmpeg's own spelling: `["-c:v", "libx264", "-preset", "veryfast", "-crf", "21"]`. A stream
    /// specifier on an option (`-b:a`, `-tag:v`) is dropped.
    pub fn from_args<S: AsRef<str>>(args: &[S]) -> Result<Self> {
        let bad = || {
            let all: Vec<&str> = args.iter().map(AsRef::as_ref).collect();
            Error::Ffmpeg(format!("not encoder options: {}", all.join(" ")))
        };
        let mut out = Self::new("");
        if args.len() % 2 != 0 {
            return Err(bad());
        }
        for pair in args.as_chunks::<2>().0 {
            let key = pair[0].as_ref().strip_prefix('-').ok_or_else(bad)?;
            let value = pair[1].as_ref();
            match key.split(':').next().unwrap_or(key) {
                "c" | "codec" => out.name = value.to_string(),
                key => out = out.option(key, value),
            }
        }
        if out.name.is_empty() {
            return Err(bad());
        }
        Ok(out)
    }
}

/// Which sound goes along when nothing is cut.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AudioTracks {
    /// Every track, as `-map 0:a?`. A recording without sound gives a file without sound.
    All,
    /// The first track, as `-map 0:a:0`; a recording without one is an error.
    First,
}

/// How the recordings become what is encoded.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Filters {
    /// One recording as it is: its first video stream (not cover art) through `video`, a `-vf` chain.
    Direct {
        video: Option<String>,
        audio: AudioTracks,
    },
    /// One recording with cuts: [`engine::cuts::filter_complex`] over the kept `parts`, `video` running on the
    /// whole picture first. The sound is left out when the recording has none. Chapters move with the cuts.
    Cuts {
        video: Option<String>,
        parts: Vec<(f64, Option<f64>)>,
    },
    /// A whole `-filter_complex` graph, with inputs such as `[0:v:0]` and `[1:a:0]` and outputs `[v]` and/or
    /// `[a]`. `[n:v:0]` is the n-th input's first video stream that isn't cover art.
    Complex(String),
}

/// A subtitle track to put in the file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SubtitleTrack {
    /// An `.ass` or `.srt` file.
    pub file: PathBuf,
    /// `mov_text` (MP4, MOV), `ass` (MKV) or `webvtt` (WebM).
    pub codec: String,
}

/// One output file. Relative paths, also those inside filter strings (`subtitles=name.ass`), are relative to the
/// folder the process runs in.
///
/// Done without asking: pictures are turned upright, video is made `yuv420p` (an odd width or height loses its
/// last column or row), one recording keeps its stored size and pixel shape while joined ones are made of square
/// pixels, subtitles burned in are drawn in proportion either way, sound is converted to what the encoder takes and
/// silence fills its gaps (a stream claiming more than an hour of them has the rest closed up), the first input's
/// metadata (and, with one input, its chapters) are copied, MP4 and MOV start with their index (`faststart`) and
/// tag H.265 as `hvc1`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Export {
    /// The recordings, in the order `[0:...]`, `[1:...]` name them.
    pub inputs: Vec<PathBuf>,
    pub filters: Filters,
    /// `None` makes a sound-only file.
    pub video: Option<EncoderSettings>,
    /// Ignored when there is no sound to encode.
    pub audio: EncoderSettings,
    pub subtitles: Option<SubtitleTrack>,
    /// The container as `-f` names it: `mp4`, `matroska`, `mov`, `webm`, `mp3`, `ipod` (M4A), `wav`, `flac`.
    pub format: String,
    pub output: PathBuf,
}

/// Do a job, reporting the seconds of output written so far. Errors are returned, not printed.
pub fn run_job_with(job: &Job, cancel: &Cancel, progress: &mut dyn FnMut(f64)) -> Result<()> {
    crate::init();
    match job {
        Job::Export(export) => transcode::export(export, cancel, progress),
        Job::Wav { input, output } => {
            let samples = audio::decode_to_mono_16k(input, cancel)
                .map_err(|e| Error::Ffmpeg(e.to_string()))?;
            if cancel.is_cancelled() {
                return Err(Error::Cancelled);
            }
            engine::audio::write_wav_f32_16k(output, &samples)
                .map_err(|e| Error::Ffmpeg(e.to_string()))?;
            progress(samples.len() as f64 / 16_000.0);
            Ok(())
        }
    }
}

/// Do a job as the whole work of a process: `out_time_us=N` lines on stdout for the progress, FFmpeg's log
/// and the reason of a failure on stderr.
pub fn run_job(job: &Job) -> Result<()> {
    crate::init();
    // SAFETY: sets two numbers
    unsafe {
        ffi::av_log_set_flags(ffi::AV_LOG_SKIP_REPEATED);
        ffi::av_log_set_level(ffi::AV_LOG_INFO);
    }
    let mut last: Option<Instant> = None;
    let mut seconds = 0.0;
    let report = |seconds: f64, state: &str| {
        let mut out = std::io::stdout().lock();
        // nobody listening is no reason to stop working
        let _ = writeln!(
            out,
            "out_time_us={}\nprogress={state}",
            (seconds * 1e6).round() as i64
        );
        let _ = out.flush();
    };
    let result = run_job_with(job, &Cancel::new(), &mut |done| {
        seconds = done;
        if last.is_none_or(|at| at.elapsed() >= PROGRESS_EVERY) {
            last = Some(Instant::now());
            report(done, "continue");
        }
    });
    match &result {
        Ok(()) => report(seconds, "end"),
        Err(e) => eprintln!("{e}"),
    }
    result
}

/// What `vipr --media-job <file>` does: run the job written in `file` and give the process's exit code.
pub fn run_job_file(file: &Path) -> i32 {
    let job = std::fs::read(file)
        .map_err(|e| format!("cannot read {}: {e}", file.display()))
        .and_then(|bytes| {
            serde_json::from_slice::<Job>(&bytes)
                .map_err(|e| format!("cannot read {}: {e}", file.display()))
        });
    match job {
        Ok(job) => i32::from(run_job(&job).is_err()),
        Err(e) => {
            eprintln!("{e}");
            1
        }
    }
}
