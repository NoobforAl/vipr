//! Runs one recording through the worker processes and writes the results.
//!
//!   asr-worker + (diar-worker, alongside)  ->  merge  ->  (llm-worker)  ->  .json / .txt / .srt / .vtt
//!
//! Speaker detection runs beside speech recognition (that one is mostly the GPU, this the CPU), starting as soon as
//! asr-worker has decoded the recording and saved it as 16 kHz audio, which it reads instead of decoding the video
//! again.
//!
//! Speaker detection and the AI cleanup are optional: when their model or worker is missing, or they
//! fail, the job continues without them and says so. Speech recognition is required.

use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, mpsc};

use super::backends::{self, Candidate};
use super::worker_exit;
use crate::export::{Encoder, ExportOptions, SubtitleFormat};
use crate::i18n::{tr, trn};
use engine::cuts::Cut;
use engine::diar::DiarResult;
use engine::fsio;
use engine::profiles::{GlossaryTerm, Profile};
use engine::project::{CueStatus, ProjectMeta, ProjectPaths, TimedText, TranslationFile};
use engine::style::SubtitleStyle;
use engine::subtitles::{
    Cue, SubtitleOptions, build_cues, mark_rtl, mark_rtl_text, to_srt, to_vtt, wrap,
};
use engine::transcript::{AsrResult, SpeakerTurn, Transcript};
use engine::voices::VoiceLibrary;
use engine::workspace::same_path;
use media::{EncoderSettings, Job};
use serde_json::{Value, json};

#[derive(Clone, Debug, Default)]
pub struct About {
    pub description: String,
    pub category: String,
    /// Display name per speaker index; empty = "Speaker N".
    pub speaker_names: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct JobInput {
    pub path: PathBuf,
    pub out_dir: PathBuf,
    pub about: About,
    pub num_speakers: usize,
    pub asr_model: PathBuf,
    /// The language spoken (a code or `auto`): the speech model's own if it is made for one, else the chosen one.
    /// `None` leaves the worker's default (English).
    pub asr_language: Option<String>,
    pub vad_model: PathBuf,
    pub diar_models: Option<(PathBuf, PathBuf)>,
    /// The cleanup engine; `None` skips the cleanup.
    pub llm_model: Option<LlmEngine>,
    pub glossary: Option<PathBuf>,
    /// The open project's known voices; `None` for an unsaved project, which has none.
    pub known_voices: Option<VoiceLibrary>,
}

/// Fills the empty entries of `names` with the known voices that clearly match the speakers in the diarization
/// result at `diar_out`. Names typed by the user stay. Returns the names it filled in.
fn known_names(library: &VoiceLibrary, diar_out: &Path, names: &mut Vec<String>) -> Vec<String> {
    let Ok(result) = DiarResult::load(diar_out) else {
        return Vec::new();
    };
    let mut filled = Vec::new();
    for (i, found) in library
        .match_speakers(&result.speakers, &result.embedding_model)
        .into_iter()
        .enumerate()
    {
        let Some(name) = found else { continue };
        if names.len() <= i {
            names.resize(i + 1, String::new());
        }
        // a name the user typed is never replaced, nor used twice
        if names[i].trim().is_empty() && !names.iter().any(|n| n.trim() == name) {
            names[i] = name.clone();
            filled.push(name);
        }
    }
    filled
}

/// What a step of a run does, so that it can be drawn without going by its name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    Transcribe,
    Speakers,
    Cleanup,
    Save,
}

#[derive(Debug, Clone)]
pub enum Event {
    /// All steps of this run, in order (known before the first one starts).
    Plan(Vec<(Stage, String)>),
    /// Step `index` (0-based) has started.
    Step(usize),
    /// What the current step is doing right now, in plain words.
    Detail(String),
    /// Progress inside the current step and over the whole run, both 0..1.
    Progress {
        step: f32,
        overall: f32,
    },
    /// Something the user should know (a step was skipped, ...).
    Note(String),
    Done {
        transcript: Box<Transcript>,
        outputs: Vec<PathBuf>,
        /// Where the results went, with the real stem (see [`result_stem`]).
        paths: ProjectPaths,
    },
    Failed(String),
}

/// The worker `name` to start first: next to the app, in `workers/<backend>/`, or in a build folder (development).
/// [`run_worker`] tries the other builds of it when this one cannot run (see [`backends`]).
pub fn find_worker(name: &str) -> Option<PathBuf> {
    backends::candidates(name).into_iter().next().map(|c| c.exe)
}

/// `glossary.txt` next to `models.json` (the project folder), else in the config folder.
pub fn find_glossary() -> Option<PathBuf> {
    let beside = engine::registry::locate_registry()
        .and_then(|p| p.parent().map(|d| d.join("glossary.txt")));
    let config = dirs::config_dir().map(|d| d.join(engine::APP_DIR_NAME).join("glossary.txt"));
    [beside, config].into_iter().flatten().find(|p| p.is_file())
}

pub fn open_in_file_manager(path: &Path) {
    #[cfg(windows)]
    let cmd = ("explorer", path.as_os_str().to_owned());
    #[cfg(target_os = "macos")]
    let cmd = ("open", path.as_os_str().to_owned());
    #[cfg(all(unix, not(target_os = "macos")))]
    let cmd = ("xdg-open", path.as_os_str().to_owned());
    let _ = Command::new(cmd.0).arg(cmd.1).spawn();
}

/// Worker processes running now: usually one, two while speaker detection runs beside transcription.
static RUNNING_WORKERS: Mutex<Vec<u32>> = Mutex::new(Vec::new());
static CANCELLED: AtomicBool = AtomicBool::new(false);

/// Forget an earlier cancel; call before a job starts.
pub fn reset_cancel() {
    CANCELLED.store(false, Ordering::SeqCst);
}

/// Stop the worker that is running now (if any) and make the rest of the job give up.
pub fn request_cancel() {
    CANCELLED.store(true, Ordering::SeqCst);
    kill_running_worker();
}

/// Keeps a worker in `RUNNING_WORKERS` until dropped, so an early return cannot leave a stale process id behind
/// (one a later Cancel would kill after the system has reused it).
struct Tracked(u32);

impl Tracked {
    fn new(pid: u32) -> Self {
        if let Ok(mut g) = RUNNING_WORKERS.lock() {
            g.push(pid);
        }
        Self(pid)
    }
}

impl Drop for Tracked {
    fn drop(&mut self) {
        if let Ok(mut g) = RUNNING_WORKERS.lock() {
            g.retain(|&p| p != self.0);
        }
    }
}

/// Lists a just-started child for Cancel. A Cancel that arrived while it was starting could not see it, so the flag is
/// read again once it is listed: then the child is killed and `None` is returned.
fn track(child: &mut Child, cancelled: &AtomicBool) -> Option<Tracked> {
    let tracked = Tracked::new(child.id());
    if cancelled.load(Ordering::SeqCst) {
        let _ = child.kill();
        let _ = child.wait();
        return None;
    }
    Some(tracked)
}

/// Kill the running worker processes (used by Cancel and when the app closes, so nothing keeps the GPU busy).
pub fn kill_running_worker() {
    let pids = RUNNING_WORKERS
        .lock()
        .map(|g| g.clone())
        .unwrap_or_default();
    for pid in pids {
        kill_pid(pid);
    }
}

fn kill_pid(pid: u32) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let _ = Command::new("taskkill")
            .args(["/F", "/T", "/PID", &pid.to_string()])
            .creation_flags(0x0800_0000)
            .status();
    }
    #[cfg(unix)]
    {
        let _ = Command::new("kill").args(["-9", &pid.to_string()]).status();
    }
}

/// Start a worker, feed every JSON event line to `on_event`, and return its `done` event.
pub(crate) fn run_worker(
    exe: &Path,
    args: &[String],
    log: &Path,
    on_event: &mut dyn FnMut(&Value),
) -> Result<Value, String> {
    run_worker_with_env(exe, args, &[], log, on_event)
}

/// [`run_worker`] with extra environment variables, for what must not go on a command line (a key).
///
/// Starts `exe`. When it cannot run (a library is missing, the driver is too old, the card is out of memory) the other
/// builds of the same worker take over one after the other, the CPU build last, and `on_event` gets a
/// `{"event":"fallback","message":..}` each time so the user is told. A build that failed is tried last from then on.
pub(crate) fn run_worker_with_env(
    exe: &Path,
    args: &[String],
    env: &[(&str, String)],
    log: &Path,
    on_event: &mut dyn FnMut(&Value),
) -> Result<Value, String> {
    run_chain(&backends::chain_from(exe), args, env, log, on_event)
}

fn run_chain(
    chain: &[Candidate],
    args: &[String],
    env: &[(&str, String)],
    log: &Path,
    on_event: &mut dyn FnMut(&Value),
) -> Result<Value, String> {
    let mut failed: Vec<&Path> = Vec::new();
    for (i, build) in chain.iter().enumerate() {
        match run_once(&build.exe, args, env, log, on_event) {
            Ok(done) => {
                // the earlier failures belong to those builds, not to the job: remember them for the next one
                for exe in failed {
                    backends::mark_failed(exe);
                }
                backends::mark_worked(&build.exe);
                return Ok(done);
            }
            Err(f) => {
                let next = chain
                    .get(i + 1)
                    .filter(|_| f.retry && !CANCELLED.load(Ordering::SeqCst));
                let Some(next) = next else {
                    return Err(f.message);
                };
                failed.push(&build.exe);
                let (from, to, reason) = (build.label(), next.label(), f.brief);
                on_event(&json!({
                    "event": "fallback",
                    "message": tr!("{from} did not work on this computer ({reason}). Trying {to} instead."),
                }));
            }
        }
    }
    Err(tr!("no worker program was found to run").to_string())
}

/// A run that ended without a result.
struct Failure {
    message: String,
    /// Another build of the program may do better.
    retry: bool,
    /// In a few words, for the note about switching builds.
    brief: String,
}

impl Failure {
    /// A failure another build cannot help with.
    fn stop(message: String) -> Self {
        Self {
            brief: message.clone(),
            message,
            retry: false,
        }
    }
}

/// The first line of a worker's own error report, cut to fit in a sentence.
fn clip(text: &str) -> String {
    let line = text.lines().next().unwrap_or("").trim();
    match line.char_indices().nth(100) {
        Some((cut, _)) => format!("{}...", &line[..cut]),
        None => line.to_string(),
    }
}

fn run_once(
    exe: &Path,
    args: &[String],
    env: &[(&str, String)],
    log: &Path,
    on_event: &mut dyn FnMut(&Value),
) -> Result<Value, Failure> {
    let name = exe
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut cmd = Command::new(exe);
    cmd.args(args).stdout(Stdio::piped());
    for (k, v) in env {
        cmd.env(k, v);
    }
    match File::create(log) {
        Ok(f) => cmd.stderr(Stdio::from(f)),
        Err(_) => cmd.stderr(Stdio::null()),
    };
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // no console window
    }
    if CANCELLED.load(Ordering::SeqCst) {
        return Err(Failure::stop("Cancelled".into()));
    }
    let mut child = cmd.spawn().map_err(|e| Failure {
        message: match e.kind() {
            std::io::ErrorKind::NotFound => tr!(
                "ViPr cannot find {name}. It belongs in the same folder as the app: reinstall ViPr to put it back."
            ),
            std::io::ErrorKind::PermissionDenied => tr!(
                "Windows or your antivirus did not let {name} start. Allow ViPr's folder in your antivirus and try again."
            ),
            _ => tr!("could not start {name}: {e}"),
        },
        retry: true,
        brief: tr!("it could not start").to_string(),
    })?;
    let Some(tracked) = track(&mut child, &CANCELLED) else {
        return Err(Failure::stop("Cancelled".into()));
    };
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| Failure::stop(tr!("no worker output").to_string()))?;

    let mut done: Option<Value> = None;
    let mut error: Option<String> = None;
    for line in BufReader::new(stdout).lines().map_while(Result::ok) {
        let Ok(v) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        match v.get("event").and_then(Value::as_str) {
            Some("error") => {
                error = Some(
                    v.get("message")
                        .and_then(Value::as_str)
                        .unwrap_or(tr!("unknown error"))
                        .to_string(),
                )
            }
            Some("done") => done = Some(v.clone()),
            _ => {}
        }
        on_event(&v);
    }
    let status = child.wait().map_err(|e| Failure::stop(e.to_string()))?;
    drop(tracked);
    if CANCELLED.load(Ordering::SeqCst) {
        return Err(Failure::stop("Cancelled".into()));
    }
    if let Some(e) = error {
        let retry = worker_exit::worth_retrying(None, Some(&e), &worker_exit::read_tail(log));
        return Err(Failure {
            brief: clip(&e),
            message: e,
            retry,
        });
    }
    if !status.success() {
        let found = worker_exit::diagnose(&name, exe, status, log);
        return Err(Failure {
            retry: worker_exit::worth_retrying(Some(found.cause), None, ""),
            brief: found.brief,
            message: found.message,
        });
    }
    done.ok_or_else(|| Failure::stop(tr!("{name} finished without a result")))
}

/// Which model an AI job runs on.
#[derive(Debug, Clone, PartialEq)]
pub enum LlmEngine {
    /// A GGUF file on this computer.
    Local(PathBuf),
    /// A model on OpenRouter, by id. The key is read from the credential store as the worker starts.
    OpenRouter { model: String, no_training: bool },
}

/// `llm-worker` arguments, and environment variables to start it with.
pub type WorkerSetup = (Vec<String>, Vec<(&'static str, String)>);

/// The context `llm-worker` assumes for an OpenRouter model: a ceiling for its chunks, which stay as small as the
/// local model's; a model with less room refuses an oversized chunk, which is then split.
const REMOTE_CTX: u32 = 32_768;

impl LlmEngine {
    /// `llm-worker` arguments that choose this engine, and the environment it needs (the key, never in arguments).
    pub fn worker_setup(&self) -> Result<WorkerSetup, String> {
        match self {
            LlmEngine::Local(path) => Ok((vec!["--model".into(), s(path)], Vec::new())),
            LlmEngine::OpenRouter { model, no_training } => {
                let key = crate::secret::load()?.ok_or(
                    tr!("no OpenRouter key is saved. Add one in Settings > Cloud AI, or move this job back to this computer."),
                )?;
                let args = vec![
                    "--engine".into(),
                    "openrouter".into(),
                    "--remote-model".into(),
                    model.clone(),
                    "--ctx".into(),
                    REMOTE_CTX.to_string(),
                ];
                let flag = if *no_training { "1" } else { "0" };
                let env = vec![
                    (engine::openrouter::ENV_KEY, key),
                    (engine::openrouter::ENV_NO_TRAINING, flag.to_string()),
                ];
                Ok((args, env))
            }
        }
    }

    /// What the step says while the engine gets ready.
    pub fn loading_text(&self) -> String {
        match self {
            LlmEngine::Local(_) => tr!("Loading the AI model").to_string(),
            LlmEngine::OpenRouter { model, .. } => {
                tr!("Sending the text to {model} on OpenRouter")
            }
        }
    }
}

/// "OpenRouter: 14 requests, 52,300 tokens, $0.0123" from a `done` event, `None` for a local run.
pub fn remote_spend(done: &Value) -> Option<String> {
    let r = done.get("remote")?;
    let tokens =
        r["prompt_tokens"].as_u64().unwrap_or(0) + r["completion_tokens"].as_u64().unwrap_or(0);
    let calls = r["calls"].as_u64().unwrap_or(0);
    let cost = r["cost"].as_f64().unwrap_or(0.0);
    let model = r["model"].as_str().unwrap_or("OpenRouter");
    Some(trn!(
        calls,
        "{model} on OpenRouter: {n} request, {tokens} tokens, about ${cost:.4}",
        "{model} on OpenRouter: {n} requests, {tokens} tokens, about ${cost:.4}"
    ))
}

pub(crate) fn s(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

/// Turn the engine's technical audio errors into something a person can act on (no paths, no jargon).
fn friendly_error(file: &str, raw: &str) -> String {
    let lower = raw.to_lowercase();
    if lower.contains("ffmpeg could not read") {
        tr!(
            "ffmpeg could not read the sound in \"{file}\". The file may be damaged or have no audio."
        )
    } else if lower.contains("unsupported audio codec") {
        tr!(
            "ViPr cannot read the audio in \"{file}\": this audio format is not supported yet. \
             Convert it to MP3, WAV or M4A and add it again."
        )
    } else if lower.contains("no audio track") {
        tr!("\"{file}\" has no audio track, so there is nothing to transcribe.")
    } else if lower.contains("unsupported or damaged file") || lower.contains("too many damaged") {
        tr!(
            "ViPr cannot open \"{file}\". The file may be damaged, or it is in a format that is not supported."
        )
    } else if lower.contains("no audio could be decoded") {
        tr!("No sound could be read from \"{file}\".")
    } else {
        raw.to_string()
    }
}

/// The sentence of a `fallback` event: which build gave up, why, and which one is next.
pub(crate) fn fallback_note(v: &Value) -> String {
    v.get("message")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

pub(crate) fn pct_of(v: &Value) -> f32 {
    v.get("percent").and_then(Value::as_f64).unwrap_or(0.0) as f32 / 100.0
}

/// Progress over the whole run, 0..1: the steps before `step` are finished, and `step` itself is
/// `fraction` done. `steps` holds each step's name and weight.
fn overall_progress(steps: &[(&str, f32)], step: usize, fraction: f32) -> f32 {
    let total: f32 = steps.iter().map(|s| s.1).sum();
    let finished: f32 = steps.iter().take(step).map(|s| s.1).sum();
    let current = steps.get(step).map_or(0.0, |s| s.1);
    (finished + current * fraction.clamp(0.0, 1.0)) / total
}

/// The `n`th name to try for a recording's results, from 0: "meeting", "meeting (mp3)", "meeting (mp3 2)", ...
/// meeting.mp4, meeting.mp3 and a meeting.mp3 from another folder must not overwrite each other's results.
fn result_stem(path: &Path, n: usize) -> String {
    let stem = path
        .file_stem()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "recording".into());
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().into_owned())
        .unwrap_or_default();
    match n {
        0 => stem,
        _ if ext.is_empty() => format!("{stem} ({0})", n + 1),
        1 => format!("{stem} ({ext})"),
        _ => format!("{stem} ({ext} {n})"),
    }
}

/// Whose results a result folder holds.
enum Owner {
    Nobody,
    This,
    Other,
}

fn result_owner(paths: &ProjectPaths, media: &Path) -> Owner {
    if let Ok(meta) = ProjectMeta::load(&paths.project()) {
        return if same_path(&meta.media_path, media) {
            Owner::This
        } else {
            Owner::Other
        };
    }
    let transcript = paths.transcript();
    if !transcript.exists() {
        return Owner::Nobody;
    }
    // results saved without the link to their media know only the file's name
    let source = std::fs::read_to_string(&transcript)
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .and_then(|v| v.get("source").and_then(Value::as_str).map(str::to_string));
    match (source, media.file_name()) {
        (Some(source), Some(name)) if same_path(Path::new(&source), Path::new(name)) => Owner::This,
        // what cannot be told apart is not written over
        _ => Owner::Other,
    }
}

/// Where a recording's results go: `<out_dir>/<stem>/`. The folder that already holds this recording's results, else
/// the first free name from [`result_stem`].
fn result_paths(path: &Path, out_dir: &Path) -> ProjectPaths {
    let mut free: Option<ProjectPaths> = None;
    let mut n = 0;
    loop {
        let stem = result_stem(path, n);
        let paths = ProjectPaths::new(out_dir.join(&stem), stem);
        match result_owner(&paths, path) {
            Owner::This => return paths,
            Owner::Other => {}
            Owner::Nobody => {
                // past the plain and "(ext)" names, a folder that is not there ends the series
                let last = n > 0 && !paths.dir.exists();
                let first = free.get_or_insert(paths);
                if last {
                    return first.clone();
                }
            }
        }
        n += 1;
    }
}

/// Terms of a glossary file: one per line or comma separated, `#` starts a comment.
fn parse_glossary_file(text: &str) -> Vec<String> {
    text.trim_start_matches('\u{feff}')
        .lines()
        .flat_map(|line| line.split('#').next().unwrap_or("").split(','))
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty())
        .collect()
}

/// A profile term as one glossary file entry: anything the file format gives a meaning to is removed,
/// so a term can't turn into several terms or a comment. Empty when nothing usable is left.
fn glossary_entry(term: &str) -> String {
    let cleaned: String = term
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, ',' | '#' | '=' | '\u{2028}' | '\u{2029}') {
                ' '
            } else {
                c
            }
        })
        .collect();
    cleaned.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The merged glossary: the terms of the `base` file, then the profile's. A term's `target` is not in
/// here: the translate worker gets those through its input.
pub(crate) fn merged_glossary(base: Option<&str>, terms: &[GlossaryTerm]) -> String {
    let from_base = base.map(parse_glossary_file).unwrap_or_default();
    let from_profile: Vec<String> = terms.iter().map(|t| glossary_entry(&t.source)).collect();
    let mut out =
        engine::prompts::merge_glossary([from_base.as_slice(), from_profile.as_slice()]).join("\n");
    if !out.is_empty() {
        out.push('\n');
    }
    out
}

/// Writes `<stem>.glossary.txt` from the `base` file and the profile's terms, and returns its path.
/// `None` when there are no terms at all.
pub(crate) fn write_merged_glossary(
    paths: &ProjectPaths,
    base: Option<&Path>,
    profile: Option<&Profile>,
) -> Result<Option<PathBuf>, String> {
    let base = match base {
        Some(p) => {
            Some(std::fs::read_to_string(p).map_err(|e| tr!("cannot read {0}: {e}", p.display()))?)
        }
        None => None,
    };
    let terms = profile.map_or(&[][..], |p| p.glossary.as_slice());
    let merged = merged_glossary(base.as_deref(), terms);
    if merged.is_empty() {
        return Ok(None);
    }
    let path = paths.glossary();
    fsio::write_atomic(&path, merged.as_bytes()).map_err(|e| e.to_string())?;
    Ok(Some(path))
}

/// Adds the profile's background to what the cleanup step is told about the recording. It stays marked
/// as background there, so the fixed rules still win.
fn with_background(description: &str, prompt: &str) -> String {
    match (description.trim(), prompt.trim()) {
        (d, "") => d.to_string(),
        ("", p) => p.to_string(),
        (d, p) => format!("{d} {p}"),
    }
}

/// Makes a job use the active profile: its glossary terms go into `<stem>.glossary.txt` and through
/// `--glossary`, and its prompt becomes background for the cleanup. Call just before [`run`]. On an
/// error the job is left as it was and can still run; tell the user.
pub fn apply_profile(input: &mut JobInput, profile: &Profile) -> Result<(), String> {
    if !profile.glossary.is_empty() {
        let paths = result_paths(&input.path, &input.out_dir);
        let base = input.glossary.as_deref();
        if let Some(path) = write_merged_glossary(&paths, base, Some(profile))? {
            input.glossary = Some(path);
        }
    }
    input.about.description = with_background(&input.about.description, &profile.prompt);
    Ok(())
}

/// Run the whole job. Blocking; call from a worker thread.
pub fn run(input: &JobInput, emit: &mut dyn FnMut(Event)) -> Result<(), String> {
    let file_name = input
        .path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let ProjectPaths { dir, stem } = result_paths(&input.path, &input.out_dir);
    std::fs::create_dir_all(&dir).map_err(|e| tr!("cannot create {0}: {e}", dir.display()))?;

    let asr_exe = find_worker("asr-worker").ok_or(tr!(
        "The speech engine (asr-worker) was not found next to the app."
    ))?;
    let diar_exe = input
        .diar_models
        .as_ref()
        .and_then(|_| find_worker("diar-worker"));
    // the cleanup's instructions are for English: none for speech known to be in another language
    let english = matches!(input.asr_language.as_deref(), None | Some("en" | "auto"));
    let llm_exe = input
        .llm_model
        .as_ref()
        .filter(|_| english)
        .and_then(|_| find_worker("llm-worker"));

    // The steps of this run, and each step's share of the overall progress, after the times of a 5 hour recording on a
    // 4 GB GPU: speakers are mostly found while the speech is transcribed, and the cleanup takes the longest.
    let mut steps: Vec<(&str, f32)> = vec![(tr!("Transcribing speech"), 0.40)];
    let mut stages = vec![Stage::Transcribe];
    if diar_exe.is_some() {
        steps.push((tr!("Detecting speakers"), 0.05));
        stages.push(Stage::Speakers);
    }
    if llm_exe.is_some() {
        steps.push((tr!("Cleaning up the text"), 0.53));
        stages.push(Stage::Cleanup);
    }
    steps.push((tr!("Saving files"), 0.02));
    stages.push(Stage::Save);
    let names = steps.iter().map(|s| s.0.to_string());
    emit(Event::Plan(stages.into_iter().zip(names).collect()));
    let mut step = 0usize;

    // 1. speech to text
    emit(Event::Step(step));
    emit(Event::Detail(tr!("Reading the audio from the file").into()));
    // the sound as 16 kHz audio, read once for both workers (they need no FFmpeg); removed when this run ends,
    // however it ends
    let audio = TempFile(dir.join(format!("{stem}.16k.wav")));
    let _partial = TempFile(audio.0.with_extension("wav.part"));
    decode_audio(&input.path, &audio.0, &dir.join("audio.log"))
        .map_err(|e| friendly_error(&file_name, &e))?;
    let asr_json = dir.join(format!("{stem}.asr.json"));
    let mut args = vec![
        "--model".into(),
        s(&input.asr_model),
        "--vad".into(),
        s(&input.vad_model),
        "--audio".into(),
        s(&audio.0),
        "--out".into(),
        s(&asr_json),
        "--beam".into(),
        "1".into(),
    ];
    if let Some(code) = &input.asr_language {
        args.extend(["--language".into(), code.into()]);
    }
    if let Some(g) = &input.glossary {
        args.extend(["--glossary".into(), s(g)]);
    }
    // the speaker worker; it runs beside transcription (that is mostly the GPU, this the CPU)
    let diar_out = dir.join(format!("{stem}.turns.json"));
    let diar = diar_exe
        .as_ref()
        .zip(input.diar_models.as_ref())
        .map(|(exe, (seg, emb))| {
            let mut args = vec![
                "--audio".into(),
                s(&audio.0),
                "--segmentation".into(),
                s(seg),
                "--embedding".into(),
                s(emb),
                "--out".into(),
                s(&diar_out),
            ];
            // 0 = Auto: the worker works out how many people are talking
            if input.num_speakers > 0 {
                args.extend(["--num-speakers".into(), input.num_speakers.to_string()]);
            }
            (exe.clone(), args)
        });
    let diar_log = dir.join("diar-worker.log");

    let (asr, turns) = std::thread::scope(|scope| -> Result<_, String> {
        let (diar_tx, diar_rx) = mpsc::channel::<Value>();
        let mut diar_tx = Some(diar_tx);
        let mut diar_run: Option<std::thread::ScopedJoinHandle<Result<Value, String>>> = None;
        // starts the speaker worker: once ASR is under way, so that an ASR which cannot run does not leave it going
        let mut start_diar = |diar_run: &mut Option<_>| {
            let (Some((exe, args)), Some(tx)) = (&diar, diar_tx.take()) else {
                return;
            };
            let args = args.clone();
            let log = &diar_log;
            *diar_run = Some(scope.spawn(move || {
                run_worker(exe, &args, log, &mut |v| {
                    let _ = tx.send(v.clone());
                })
            }));
        };

        let asr_run = run_worker(
            &asr_exe,
            &args,
            &dir.join("asr-worker.log"),
            &mut |v| match v.get("event").and_then(Value::as_str) {
                Some("audio") => {
                    let secs = v.get("seconds").and_then(Value::as_f64).unwrap_or(0.0);
                    emit(Event::Detail(tr!(
                        "Audio ready ({0}). Loading the speech model",
                        engine::transcript::clock(secs)
                    )));
                    start_diar(&mut diar_run);
                }
                Some("fallback") => emit(Event::Note(fallback_note(v))),
                Some("model_loaded") => emit(Event::Detail(
                    tr!("Looking for the parts with speech").into(),
                )),
                Some("vad") => {
                    let n = v.get("regions").and_then(Value::as_u64).unwrap_or(0);
                    let sp = v
                        .get("speech_seconds")
                        .and_then(Value::as_f64)
                        .unwrap_or(0.0);
                    emit(Event::Detail(tr!(
                        "Found {n} stretches of speech ({sp:.0} s). Writing down the words"
                    )));
                }
                Some("progress") => emit(Event::Progress {
                    step: pct_of(v),
                    overall: overall_progress(&steps, step, pct_of(v)),
                }),
                _ => {}
            },
        );
        if let Err(e) = asr_run {
            // the run is over: stop the speaker worker too rather than wait for it
            if diar_run.is_some() {
                kill_running_worker();
            }
            return Err(friendly_error(&file_name, &e));
        }
        step += 1;
        let asr = AsrResult::load(&asr_json).map_err(|e| e.to_string())?;

        // 2. who speaks when (optional); usually well under way by now
        let mut turns: Option<Vec<SpeakerTurn>> = None;
        if diar.is_none() {
            emit(Event::Note(
                tr!("Speaker detection is not available; all speech is labelled as one speaker.")
                    .into(),
            ));
            return Ok((asr, turns));
        }
        emit(Event::Step(step));
        emit(Event::Detail(tr!("Finding who is speaking when").into()));
        if diar_run.is_none() {
            start_diar(&mut diar_run);
        }
        drop(start_diar);
        // the sender lives in the speaker thread, so this ends when the worker does
        for v in diar_rx {
            if v.get("event").and_then(Value::as_str) == Some("progress") {
                emit(Event::Progress {
                    step: pct_of(&v),
                    overall: overall_progress(&steps, step, pct_of(&v)),
                });
            }
        }
        let res = diar_run
            .map(|h| {
                h.join()
                    .unwrap_or_else(|_| Err(tr!("speaker detection crashed").into()))
            })
            .unwrap_or_else(|| Err(tr!("speaker detection did not start").into()));
        match res.and_then(|_| std::fs::read_to_string(&diar_out).map_err(|e| e.to_string())) {
            Ok(text) => match serde_json::from_str::<Value>(&text)
                .ok()
                .and_then(|v| serde_json::from_value(v["turns"].clone()).ok())
            {
                Some(t) => turns = Some(t),
                None => emit(Event::Note(
                    tr!(
                        "Speaker detection gave an unreadable result; continuing without speakers."
                    )
                    .into(),
                )),
            },
            // a Cancel stops the whole run, not just this step
            Err(e) if CANCELLED.load(Ordering::SeqCst) => return Err(e),
            Err(e) => emit(Event::Note(tr!(
                "Speaker detection failed ({e}); continuing without speakers."
            ))),
        }
        step += 1;
        Ok((asr, turns))
    })?;
    drop(audio);

    // known voices of a saved project name the speakers the user left unnamed
    let mut speaker_names = input.about.speaker_names.clone();
    if let (Some(library), Some(_)) = (&input.known_voices, &turns) {
        let recognised = known_names(library, &diar_out, &mut speaker_names);
        if !recognised.is_empty() {
            emit(Event::Note(tr!(
                "Recognised known voices: {0}.",
                recognised.join(", ")
            )));
        }
    }

    let mut transcript = Transcript::build(
        &input
            .path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default(),
        &asr,
        turns.as_deref(),
        &speaker_names,
    );

    // 3. AI cleanup (optional)
    if llm_exe.is_some() && transcript.language != "en" {
        // only now known, when the language was told from the sound
        emit(Event::Note(
            tr!("Text cleanup works on English only, so it was skipped.").into(),
        ));
        step += 1;
    } else if let (Some(exe), Some(llm)) = (&llm_exe, &input.llm_model) {
        emit(Event::Step(step));
        emit(Event::Detail(llm.loading_text()));
        let llm_in = dir.join(format!("{stem}.llm-in.json"));
        let llm_out = dir.join(format!("{stem}.llm-out.json"));
        let names: serde_json::Map<String, Value> = speaker_names
            .iter()
            .enumerate()
            .filter(|(_, n)| !n.trim().is_empty())
            .map(|(i, n)| (format!("Speaker {0}", i + 1), json!(n.trim())))
            .collect();
        let payload = json!({
            "utterances": transcript.utterances.iter().map(|u| json!({
                "id": u.id, "start": u.start, "speaker": format!("Speaker {0}", u.speaker + 1), "text": u.raw_text,
            })).collect::<Vec<_>>(),
            "about": { "description": input.about.description, "speaker_names": names, "category": input.about.category },
        });
        std::fs::write(&llm_in, serde_json::to_string(&payload).unwrap_or_default())
            .map_err(|e| e.to_string())?;
        let res = llm.worker_setup().and_then(|(mut args, env)| {
            args.extend(["--input".into(), s(&llm_in), "--out".into(), s(&llm_out)]);
            if let Some(g) = &input.glossary {
                args.extend(["--glossary".into(), s(g)]);
            }
            run_worker_with_env(exe, &args, &env, &dir.join("llm-worker.log"), &mut |v| {
                match v.get("event").and_then(Value::as_str) {
                    Some("fallback") => emit(Event::Note(fallback_note(v))),
                    // said as soon as the model is ready: the first progress comes only after a whole batch of lines
                    Some("model_loaded") => emit(Event::Detail(
                        tr!("Fixing misheard words and punctuation, a few lines at a time").into(),
                    )),
                    Some("progress") => emit(Event::Progress {
                        step: pct_of(v),
                        overall: overall_progress(&steps, step, pct_of(v)),
                    }),
                    _ => {}
                }
            })
        });
        if let Some(spend) = res.as_ref().ok().and_then(remote_spend) {
            emit(Event::Note(tr!("Text cleanup used {spend}.")));
        }
        match res.and_then(|_| std::fs::read_to_string(&llm_out).map_err(|e| e.to_string())) {
            // a Cancel stops the whole run, not just this step
            Err(e) if CANCELLED.load(Ordering::SeqCst) => return Err(e),
            Ok(text) => {
                let v: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
                let refined: Vec<(usize, String, Option<usize>)> = v["utterances"]
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .filter_map(|u| {
                                let id = u["id"].as_u64()? as usize;
                                let text = u["text"].as_str()?.to_string();
                                let speaker = u["speaker"]
                                    .as_str()
                                    .and_then(|l| l.strip_prefix("Speaker "))
                                    .and_then(|n| n.trim().parse::<usize>().ok())
                                    .map(|n| n.saturating_sub(1));
                                Some((id, text, speaker))
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                if refined.is_empty() {
                    emit(Event::Note(
                        tr!("The text cleanup returned nothing; keeping the original text.").into(),
                    ));
                } else {
                    transcript.apply_refined(&refined);
                }
            }
            Err(e) => emit(Event::Note(tr!(
                "Text cleanup failed ({e}); keeping the original text."
            ))),
        }
        step += 1;
    }

    // 4. write the files
    emit(Event::Step(step));
    emit(Event::Detail(
        tr!("Writing .txt, .srt, .vtt and .json").into(),
    ));
    let outputs = write_outputs(&transcript, &dir, &stem)?;
    let paths = ProjectPaths::new(dir, stem);
    // only Open result needs this, and it can ask for the media instead
    if let Err(e) = ProjectMeta::new(&input.path, &paths.stem).save(&paths.project()) {
        emit(Event::Note(tr!(
            "Could not save the link to the media file ({e}); Open result will ask where it is."
        )));
    }
    emit(Event::Progress {
        step: 1.0,
        overall: 1.0,
    });
    emit(Event::Done {
        transcript: Box::new(transcript),
        outputs,
        paths,
    });
    Ok(())
}

/// Write `.json`, `.txt`, `.srt` and `.vtt` for a transcript into `dir`.
pub fn write_outputs(t: &Transcript, dir: &Path, stem: &str) -> Result<Vec<PathBuf>, String> {
    let cues = build_cues(t, &SubtitleOptions::default());
    let files = [
        (format!("{stem}.json"), None),
        (format!("{stem}.txt"), Some(t.to_txt())),
        (format!("{stem}.srt"), Some(to_srt(&cues))),
        (format!("{stem}.vtt"), Some(to_vtt(&cues))),
    ];
    let mut out = Vec::new();
    for (name, text) in files {
        let path = dir.join(name);
        match text {
            None => t.save(&path).map_err(|e| e.to_string())?,
            Some(body) => fsio::write_atomic(&path, body.as_bytes())
                .map_err(|e| tr!("cannot write {0}: {e}", path.display()))?,
        }
        out.push(path);
    }
    Ok(out)
}

/// The subtitles an export uses, on the original timeline: ViPr's own, or a translation's. With the language they are
/// in, for the marks a right-to-left language needs.
pub fn export_cues(t: &Transcript, translation: Option<&TranslationFile>) -> (Vec<Cue>, String) {
    match translation {
        Some(file) => (translated_cues(file), file.target.clone()),
        None => (
            build_cues(t, &SubtitleOptions::default()),
            t.language.clone(),
        ),
    }
}

/// The cues as they fall once `cuts` are left out. A cue inside a cut, or left too short by one, goes.
pub fn retime_cues(cues: &[Cue], cuts: &[Cut]) -> Vec<Cue> {
    cues.iter()
        .map(|c| Cue {
            start: engine::cuts::shift(cuts, c.start),
            end: engine::cuts::shift(cuts, c.end),
            ..c.clone()
        })
        .filter(|c| c.end - c.start >= 0.2)
        .collect()
}

/// A subtitle file's text: `srt`, `vtt` or `txt`.
pub fn subtitle_text(
    cues: &[Cue],
    lang: &str,
    format: SubtitleFormat,
    style: &SubtitleStyle,
) -> String {
    match format {
        SubtitleFormat::Ass => engine::style::to_ass(&mark_rtl(cues, lang), style),
        SubtitleFormat::Srt => to_srt(&mark_rtl(cues, lang)),
        SubtitleFormat::Vtt => to_vtt(&mark_rtl(cues, lang)),
        SubtitleFormat::Txt => {
            let txt: String = cues.iter().map(|c| txt_line(c.start, &c.text)).collect();
            mark_rtl_text(&txt, lang)
        }
    }
}

/// The subtitle file an export reads, without its ending. A fixed plain name in the folder the export runs in:
/// a full Windows path would need escaping in a filter, and a wrong escape is a broken export.
const EXPORT_SUBTITLES: &str = "vipr-export";

/// Runs an export: `srt` is the subtitle file it reads, if any. `dirs` is the folder to work in and the file to
/// write. Each of `options`' encoder attempts is tried in turn until one runs. Writes to a `.part` file and renames
/// it at the end, so a failed or cancelled export never leaves a broken file behind. `on_progress` gets 0..1.
pub fn run_export(
    (options, media, subtitles): (&ExportOptions, &Path, Option<(&str, &str)>),
    dirs: (&Path, &Path),
    (duration, cuts): (f64, &[Cut]),
    log: &Path,
    on_progress: &mut dyn FnMut(f32),
) -> Result<(), String> {
    export_with(
        (options, subtitles),
        dirs,
        duration - engine::cuts::removed(cuts),
        log,
        on_progress,
        &|video, name, part| options.job(media, name, (duration, cuts), video, part),
    )
}

/// The export for one attempt: the encoder settings, the subtitle file's name, and the file to write.
pub type ExportPlan<'a> =
    dyn Fn(Option<EncoderSettings>, Option<&str>, &Path) -> media::Export + 'a;

/// Runs an export: writes the subtitle file it reads (`(text, ending)`) into `work_dir`, tries each of the
/// options' encoders in turn with the job from `plan`, and moves the finished `<out>.part` into place.
/// `out_seconds` is the length of what comes out, for the progress.
pub fn export_with(
    (options, subtitles): (&ExportOptions, Option<(&str, &str)>),
    (work_dir, out): (&Path, &Path),
    out_seconds: f64,
    log: &Path,
    on_progress: &mut dyn FnMut(f32),
    plan: &ExportPlan<'_>,
) -> Result<(), String> {
    let name = subtitles.map(|(_, ext)| format!("{EXPORT_SUBTITLES}.{ext}"));
    let subs = work_dir.join(name.as_deref().unwrap_or(EXPORT_SUBTITLES));
    if let Some((text, _)) = subtitles {
        fsio::write_atomic(&subs, text.as_bytes())
            .map_err(|e| tr!("cannot write the subtitles: {e}"))?;
    }
    let part = out.with_extension(format!("{0}.part", options.extension()));
    let mut result = Err(tr!("no encoder could run").to_string());
    for video in options.video_attempts() {
        let job = Job::Export(plan(video, name.as_deref(), &part));
        result = run_export_job(&job, work_dir, out_seconds, log, on_progress);
        if result.is_ok() || CANCELLED.load(Ordering::SeqCst) {
            break;
        }
    }
    let _ = std::fs::remove_file(&subs);
    match result {
        Ok(()) => {
            std::fs::rename(&part, out).map_err(|e| tr!("could not save {0} ({e})", out.display()))
        }
        Err(e) if options.encoder == Encoder::Gpu && e != "Cancelled" => {
            let _ = std::fs::remove_file(&part);
            Err(tr!(
                "the graphics card could not make {0} video here. Choose Auto or Processor. ({e})",
                options.codec.label()
            ))
        }
        Err(e) => {
            let _ = std::fs::remove_file(&part);
            Err(e)
        }
    }
}

/// One frame of `media` at `at` seconds with the ASS subtitles `ass` drawn on, as PNG bytes 960 pixels wide.
/// Decodes in this process, so call it off the UI thread.
pub fn preview_frame(media: &Path, ass: &str, at: f64) -> Result<Vec<u8>, String> {
    let dir = std::env::temp_dir().join(format!("vipr-preview-{0}", std::process::id()));
    std::fs::create_dir_all(&dir).map_err(|e| tr!("cannot make a folder for the preview: {e}"))?;
    let subtitles = dir.join("preview.ass");
    fsio::write_atomic(&subtitles, ass.as_bytes())
        .map_err(|e| tr!("cannot write the preview subtitles: {e}"))?;
    let png = media::preview_frame(media, at, &subtitles, 960);
    let _ = std::fs::remove_dir_all(&dir);
    png.map_err(|e| match e {
        media::Error::NoVideo(_) => tr!("this recording has no picture to preview on.").into(),
        e => tr!(
            "ffmpeg could not make the preview ({0})",
            engine::lang::clean_separators(&e.to_string())
        ),
    })
}

/// This program again, told to do the job in `file` (see `main`).
#[cfg(not(test))]
fn media_job_command(file: &Path) -> std::io::Result<Command> {
    let mut cmd = Command::new(std::env::current_exe()?);
    cmd.arg("--media-job").arg(file);
    Ok(cmd)
}

/// In the tests this program is the test runner: it is told to run the one test that does the job and exits.
#[cfg(test)]
fn media_job_command(file: &Path) -> std::io::Result<Command> {
    let mut cmd = Command::new(std::env::current_exe()?);
    cmd.args([
        "--exact",
        "work::pipeline::tests::the_media_job_process",
        "--nocapture",
    ])
    .env("VIPR_TEST_MEDIA_JOB", file);
    Ok(cmd)
}

/// Does `job` in a process of its own, `vipr --media-job`, so that Cancel can kill it and a crash in it does not
/// close the window. The job is written to `file` for it, its stderr goes to `log`, and `on_seconds` gets how much
/// of the output is written. It runs in `work_dir`, when given: relative names in the job are relative to that.
fn run_media_job(
    job: &Job,
    file: &Path,
    work_dir: Option<&Path>,
    log: &Path,
    on_seconds: &mut dyn FnMut(f64),
) -> Result<ExitStatus, String> {
    let file = std::path::absolute(file).map_err(|e| e.to_string())?;
    let bytes = serde_json::to_vec(job).map_err(|e| e.to_string())?;
    std::fs::write(&file, bytes).map_err(|e| tr!("cannot write {0}: {e}", file.display()))?;
    let _job = TempFile(file.clone());
    let start_error = |e: std::io::Error| tr!("could not start the media process: {e}");
    let mut cmd = media_job_command(&file).map_err(start_error)?;
    if let Some(dir) = work_dir {
        cmd.current_dir(dir);
    }
    cmd.stdout(Stdio::piped());
    match File::create(log) {
        Ok(f) => cmd.stderr(Stdio::from(f)),
        Err(_) => cmd.stderr(Stdio::null()),
    };
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // no console window
    }
    if CANCELLED.load(Ordering::SeqCst) {
        return Err("Cancelled".into());
    }
    let mut child = cmd.spawn().map_err(start_error)?;
    let Some(tracked) = track(&mut child, &CANCELLED) else {
        return Err("Cancelled".into());
    };
    if let Some(stdout) = child.stdout.take() {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if let Some(done) = line
                .strip_prefix("out_time_us=")
                .and_then(|us| us.trim().parse::<f64>().ok())
            {
                on_seconds(done / 1e6);
            }
        }
    }
    let status = child.wait().map_err(|e| e.to_string())?;
    drop(tracked);
    if CANCELLED.load(Ordering::SeqCst) {
        return Err("Cancelled".into());
    }
    Ok(status)
}

/// Writes the recording's first sound track to `wav` as mono 16 kHz, what the speech workers read.
fn decode_audio(media: &Path, wav: &Path, log: &Path) -> Result<(), String> {
    let job = Job::Wav {
        input: media.to_path_buf(),
        output: wav.to_path_buf(),
    };
    let file = wav.with_extension("job.json");
    let status = run_media_job(&job, &file, None, log, &mut |_| {})?;
    if status.success() {
        return Ok(());
    }
    Err(worker_exit::explain_decode(status, log))
}

fn run_export_job(
    job: &Job,
    work_dir: &Path,
    duration: f64,
    log: &Path,
    on_progress: &mut dyn FnMut(f32),
) -> Result<(), String> {
    let file = work_dir.join("export.job.json");
    let status = run_media_job(job, &file, Some(work_dir), log, &mut |done| {
        if duration > 0.0 {
            on_progress((done / duration).clamp(0.0, 1.0) as f32);
        }
    })?;
    if status.success() {
        return Ok(());
    }
    let details = worker_exit::read_tail(log);
    if details.contains("matches no streams") || details.contains("does not contain any stream") {
        return Err(
            tr!("this recording has no picture or no sound for this kind of export.").into(),
        );
    }
    Err(worker_exit::explain_export(status, log))
}

/// ViPr's own subtitles as a worker or compare takes them. Ids are the position in `build_cues`, plus one.
pub(crate) fn transcript_cues(t: &Transcript) -> Vec<TimedText> {
    build_cues(t, &SubtitleOptions::default())
        .into_iter()
        .enumerate()
        .map(|(i, c)| TimedText {
            id: i as u64 + 1,
            start: c.start,
            end: c.end,
            text: c.text,
        })
        .collect()
}

/// Text as a subtitle block can hold it, however it was produced: one blank line would end the cue in a
/// player, and `-->` could be read as the start of another one.
fn cue_text(text: &str) -> String {
    let cleaned = engine::lang::clean_separators(text);
    let lines: Vec<&str> = cleaned
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    lines.join("\n").replace("-->", "->")
}

/// One line for a `.txt` file: `[HH:MM:SS] text`.
fn txt_line(start: f64, text: &str) -> String {
    let flat = text.split('\n').collect::<Vec<_>>().join(" ");
    format!("[{0}] {flat}\n", engine::transcript::clock(start))
}

/// A translation's cues as saved files show them. `[untranslated]` is added here and never stored. A
/// cue with no text is left out, as a blank subtitle block would break the file for some players.
fn translated_cues(file: &TranslationFile) -> Vec<Cue> {
    let opts = SubtitleOptions::default();
    file.cues
        .iter()
        .filter(|c| !cue_text(&c.text).is_empty())
        .map(|c| {
            let flat = cue_text(&c.text).replace('\n', " ");
            let text = match c.status {
                CueStatus::Untranslated => format!("[untranslated] {flat}"),
                CueStatus::Translated | CueStatus::Edited | CueStatus::Unknown => flat,
            };
            Cue {
                start: c.start,
                end: c.end,
                text: wrap(&text, opts.max_chars_per_line, opts.max_lines),
                speaker: 0,
                utterance: 0,
            }
        })
        .collect()
}

/// Writes `srt`, `vtt` and `txt` to `path_for(ext)`, with U+200F per line when `lang` is an RTL language.
fn write_subtitle_files(
    cues: &[Cue],
    lang: &str,
    path_for: impl Fn(&str) -> PathBuf,
) -> Result<Vec<PathBuf>, String> {
    let shown = mark_rtl(cues, lang);
    let txt: String = cues.iter().map(|c| txt_line(c.start, &c.text)).collect();
    let txt = mark_rtl_text(&txt, lang);
    let mut out = Vec::new();
    for (ext, body) in [
        ("srt", to_srt(&shown)),
        ("vtt", to_vtt(&shown)),
        ("txt", txt),
    ] {
        let path = path_for(ext);
        fsio::write_atomic(&path, body.as_bytes())
            .map_err(|e| tr!("cannot write {0}: {e}", path.display()))?;
        out.push(path);
    }
    Ok(out)
}

/// Writes `<stem>.<target>.{srt,vtt,txt}` from a translation. Also for use after a cue was edited by hand.
pub fn write_translated(
    file: &TranslationFile,
    paths: &ProjectPaths,
) -> Result<Vec<PathBuf>, String> {
    write_subtitle_files(&translated_cues(file), &file.target, |ext| {
        paths.translated(&file.target, ext)
    })
}

/// A file deleted when this goes out of scope.
struct TempFile(PathBuf);

impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use engine::project::TranslationCue;

    use super::*;

    const ALL_STEPS: [(&str, f32); 4] = [
        ("Transcribing speech", 0.55),
        ("Detecting speakers", 0.15),
        ("Cleaning up the text", 0.25),
        ("Saving files", 0.05),
    ];

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-5
    }

    #[test]
    fn a_step_after_cleanup_counts_the_cleanup_as_finished() {
        // the save step starts at 95%; it used to count from 70%, as if cleanup had not run
        assert!(close(overall_progress(&ALL_STEPS, 3, 0.0), 0.95));
        assert!(close(overall_progress(&ALL_STEPS, 3, 0.5), 0.975));
        assert!(close(overall_progress(&ALL_STEPS, 3, 1.0), 1.0));
    }

    #[test]
    fn progress_rises_through_the_steps() {
        assert!(close(overall_progress(&ALL_STEPS, 0, 0.0), 0.0));
        assert!(close(overall_progress(&ALL_STEPS, 0, 1.0), 0.55));
        assert!(close(overall_progress(&ALL_STEPS, 1, 0.0), 0.55));
        assert!(close(overall_progress(&ALL_STEPS, 2, 0.5), 0.825));
        let mut last = -1.0;
        for step in 0..ALL_STEPS.len() {
            for tenth in 0..=10 {
                let now = overall_progress(&ALL_STEPS, step, tenth as f32 / 10.0);
                assert!(now >= last - 1e-5, "went back at step {step}");
                last = now;
            }
        }
    }

    #[test]
    fn progress_scales_when_optional_steps_are_missing() {
        let steps = [("Transcribing speech", 0.55), ("Saving files", 0.05)];
        assert!(close(overall_progress(&steps, 1, 0.0), 0.55 / 0.60));
        assert!(close(overall_progress(&steps, 1, 1.0), 1.0));
    }

    #[test]
    fn progress_stays_in_range() {
        assert!(close(overall_progress(&ALL_STEPS, 0, -3.0), 0.0));
        assert!(close(overall_progress(&ALL_STEPS, 3, 7.0), 1.0));
        assert!(close(overall_progress(&ALL_STEPS, 99, 0.5), 1.0));
    }

    /// Writes the results of `media` where the pipeline would, and returns the stem.
    fn save_results(media: &Path, out: &Path, link: bool) -> String {
        let paths = result_paths(media, out);
        std::fs::create_dir_all(&paths.dir).unwrap();
        let name = media.file_name().unwrap().to_string_lossy().into_owned();
        let t = Transcript::build(&name, &empty_asr(), None, &[]);
        write_outputs(&t, &paths.dir, &paths.stem).unwrap();
        if link {
            ProjectMeta::new(media, &paths.stem)
                .save(&paths.project())
                .unwrap();
        }
        paths.stem
    }

    #[test]
    fn recordings_that_share_a_name_get_their_own_result_folders() {
        let out = TestDir::new("stems");
        let first = Path::new("C:/a/meeting.mp4");
        let second = Path::new("C:/b/meeting.mp4");
        let third = Path::new("C:/c/meeting.mp4");
        let audio = Path::new("C:/a/meeting.mp3");
        assert_eq!(save_results(first, &out.0, true), "meeting");
        assert_eq!(save_results(second, &out.0, true), "meeting (mp4)");
        assert_eq!(save_results(third, &out.0, true), "meeting (mp4 2)");
        assert_eq!(save_results(audio, &out.0, true), "meeting (mp3)");
        // and each finds its own again
        assert_eq!(result_paths(first, &out.0).stem, "meeting");
        assert_eq!(result_paths(second, &out.0).stem, "meeting (mp4)");
        assert_eq!(result_paths(third, &out.0).stem, "meeting (mp4 2)");
        assert_eq!(result_paths(audio, &out.0).stem, "meeting (mp3)");
        // also once an earlier folder is gone
        std::fs::remove_dir_all(out.0.join("meeting")).unwrap();
        assert_eq!(result_paths(second, &out.0).stem, "meeting (mp4)");
        assert_eq!(result_paths(first, &out.0).stem, "meeting");
    }

    #[test]
    fn results_without_a_media_link_are_known_by_the_file_name() {
        let out = TestDir::new("unlinked");
        assert_eq!(
            save_results(Path::new("C:/a/meeting.mp4"), &out.0, false),
            "meeting"
        );
        assert_eq!(
            result_paths(Path::new("C:/a/meeting.mp4"), &out.0).stem,
            "meeting"
        );
        assert_eq!(
            result_paths(Path::new("C:/a/meeting.mp3"), &out.0).stem,
            "meeting (mp3)"
        );
    }

    #[test]
    fn saving_again_with_the_stored_stem_rewrites_the_same_files() {
        let dir = std::env::temp_dir().join(format!("vipr-pipeline-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let media = Path::new("C:/media/meeting.mp3");
        let stem = result_stem(media, 1);
        let t = Transcript::build("meeting.mp3", &empty_asr(), None, &[]);
        let first = write_outputs(&t, &dir, &stem).unwrap();
        let paths = ProjectPaths::new(&dir, stem);
        let second = write_outputs(&t, &paths.dir, &paths.stem).unwrap();
        let wrote_transcript = paths.transcript().is_file();
        let plain_name_exists = dir.join("meeting.json").exists();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(first, second);
        assert!(wrote_transcript);
        assert!(!plain_name_exists, "would overwrite meeting.mp4's results");
    }

    /// Not a test by itself: the process [`media_job_command`] starts in the tests, standing in for
    /// `vipr --media-job`.
    #[test]
    fn the_media_job_process() {
        if let Some(job) = std::env::var_os("VIPR_TEST_MEDIA_JOB") {
            std::process::exit(media::run_job_file(Path::new(&job)));
        }
    }

    /// A short clip made through `media`: a tone, with a test picture or without.
    fn make_clip(path: &Path, picture: bool) {
        let mut graph = "sine=frequency=440:duration=3[a]".to_string();
        if picture {
            graph.push_str(";testsrc2=size=320x180:rate=25:duration=3[v]");
        }
        let job = Job::Export(media::Export {
            inputs: Vec::new(),
            filters: media::Filters::Complex(graph),
            video: picture.then(|| EncoderSettings::new("libx264").option("preset", "ultrafast")),
            audio: EncoderSettings::new("aac"),
            subtitles: None,
            format: "mp4".into(),
            output: path.to_path_buf(),
        });
        media::run_job_with(&job, &media::Cancel::new(), &mut |_| {}).unwrap();
    }

    fn files_in(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    const SUBTITLES: &str = "[Script Info]\nScriptType: v4.00+\n[V4+ Styles]\nFormat: Name, Fontname, Fontsize\n\
        Style: Default,Arial,40\n[Events]\nFormat: Layer, Start, End, Style, Text\n\
        Dialogue: 0,0:00:00.00,0:00:03.00,Default,hello\n";

    fn on_the_processor() -> ExportOptions {
        ExportOptions {
            encoder: Encoder::Cpu,
            ..ExportOptions::default()
        }
    }

    #[test]
    fn an_export_runs_in_a_process_of_its_own_and_leaves_only_the_file() {
        // the subtitle file is named relative to this folder, whatever the folder itself is called
        let dir = TestDir::new("export ملف [1]'s");
        let clip = dir.0.join("clip.mp4");
        make_clip(&clip, true);
        let out = dir.0.join("out.mp4");
        let mut progress = Vec::new();
        run_export(
            (&on_the_processor(), &clip, Some((SUBTITLES, "ass"))),
            (&dir.0, &out),
            (
                3.0,
                &[Cut {
                    start: 1.0,
                    end: 2.0,
                }],
            ),
            &dir.0.join("export.log"),
            &mut |p| progress.push(p),
        )
        .unwrap();
        let probe = media::probe(&out).unwrap();
        assert!(probe.has_video && probe.has_audio());
        let length = probe.duration_secs.unwrap();
        assert!((length - 2.0).abs() < 0.2, "3 s less 1 s, got {length}");
        assert!(progress.last().is_some_and(|p| *p > 0.9), "{progress:?}");
        // no subtitle file, job file or partial output stays behind
        assert_eq!(files_in(&dir.0), ["clip.mp4", "export.log", "out.mp4"]);
    }

    #[test]
    fn an_export_that_cannot_work_says_why_and_leaves_no_partial_file() {
        let dir = TestDir::new("export-fails");
        let clip = dir.0.join("sound.mp4");
        make_clip(&clip, false);
        let export = |media: &Path| {
            run_export(
                (&on_the_processor(), media, None),
                (&dir.0, &dir.0.join("out.mp4")),
                (3.0, &[]),
                &dir.0.join("export.log"),
                &mut |_| {},
            )
            .unwrap_err()
        };
        assert_eq!(
            export(&clip),
            "this recording has no picture or no sound for this kind of export."
        );
        let gone = export(&dir.0.join("gone.mp4"));
        assert!(
            gone.starts_with("ffmpeg could not make the file."),
            "{gone}"
        );
        assert!(gone.contains("could not find a file"), "{gone}");
        assert_eq!(files_in(&dir.0), ["export.log", "sound.mp4"]);
    }

    #[test]
    fn the_sound_is_read_to_a_wav_for_the_workers() {
        let dir = TestDir::new("wav");
        let clip = dir.0.join("clip.mp4");
        make_clip(&clip, true);
        let wav = dir.0.join("clip.16k.wav");
        decode_audio(&clip, &wav, &dir.0.join("audio.log")).unwrap();
        let samples = engine::audio::decode_to_mono_16k(&wav).unwrap();
        assert!(
            (samples.len() as f64 / 16_000.0 - 3.0).abs() < 0.2,
            "{}",
            samples.len()
        );
        assert_eq!(files_in(&dir.0), ["audio.log", "clip.16k.wav", "clip.mp4"]);

        let bad = dir.0.join("bad.mp4");
        std::fs::write(&bad, "not media").unwrap();
        let error =
            decode_audio(&bad, &dir.0.join("bad.16k.wav"), &dir.0.join("audio.log")).unwrap_err();
        let said = friendly_error("bad.mp4", &error);
        assert!(
            said.starts_with("ffmpeg could not read the sound in \"bad.mp4\"."),
            "{error} -> {said}"
        );
        assert!(!dir.0.join("bad.16k.wav").exists());
    }

    #[test]
    fn a_preview_is_a_png_of_the_picture_with_its_subtitles() {
        let dir = TestDir::new("preview");
        let clip = dir.0.join("clip.mp4");
        make_clip(&clip, true);
        let png = preview_frame(&clip, SUBTITLES, 1.0).unwrap();
        assert!(png.starts_with(b"\x89PNG"));
        let sound = dir.0.join("sound.mp4");
        make_clip(&sound, false);
        assert_eq!(
            preview_frame(&sound, SUBTITLES, 1.0).unwrap_err(),
            "this recording has no picture to preview on."
        );
    }

    fn term(source: &str, target: Option<&str>) -> GlossaryTerm {
        GlossaryTerm {
            source: source.into(),
            target: target.map(str::to_string),
        }
    }

    /// A fresh folder under the system temp dir, removed when dropped.
    struct TestDir(PathBuf);

    impl TestDir {
        fn new(name: &str) -> TestDir {
            let dir = std::env::temp_dir().join(format!(
                "vipr-pipeline-{name}-{}-{:?}",
                std::process::id(),
                std::thread::current().id()
            ));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            TestDir(dir)
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn merged_glossary_joins_both_lists_once() {
        let base = "\u{feff}# names\nCloudflare, WhatsApp\nwebhook # jargon\n";
        let terms = [
            term("cloudflare", None),
            term("Kubernetes", Some("کوبرنتیز")),
        ];
        assert_eq!(
            merged_glossary(Some(base), &terms),
            "Cloudflare\nWhatsApp\nwebhook\nKubernetes\n"
        );
        assert_eq!(merged_glossary(None, &[]), "");
        assert_eq!(merged_glossary(Some("# only a comment\n"), &[]), "");
    }

    #[test]
    fn a_profile_term_stays_one_term() {
        let terms = [
            term("Acme, Inc", None),
            term("C# code", None),
            term("two\nlines\u{2029}here", None),
            term("a=b", None),
            term(" ,#\n", None),
        ];
        assert_eq!(
            merged_glossary(None, &terms),
            "Acme Inc\nC code\ntwo lines here\na b\n"
        );
    }

    #[test]
    fn profile_prompt_becomes_background() {
        assert_eq!(
            with_background("A call.", " Use formal names. "),
            "A call. Use formal names."
        );
        assert_eq!(
            with_background("", "Use formal names."),
            "Use formal names."
        );
        assert_eq!(with_background(" A call. ", "  "), "A call.");
    }

    fn job_input(path: &Path, out_dir: &Path, glossary: Option<PathBuf>) -> JobInput {
        JobInput {
            path: path.to_path_buf(),
            out_dir: out_dir.to_path_buf(),
            about: About::default(),
            num_speakers: 0,
            asr_model: PathBuf::new(),
            asr_language: None,
            vad_model: PathBuf::new(),
            diar_models: None,
            llm_model: None,
            glossary,
            known_voices: None,
        }
    }

    #[test]
    fn known_voices_fill_only_the_names_left_empty() {
        let dir = std::env::temp_dir().join(format!("vipr-known-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let turns = dir.join("a.turns.json");
        let model = "cam.onnx";
        let voice = |x: f32, y: f32| {
            let len = (x * x + y * y).sqrt();
            engine::diar::VoicePrint {
                print: vec![x / len, y / len],
                seconds: 30.0,
            }
        };
        let result = engine::diar::DiarResult {
            num_speakers: 3,
            audio_seconds: 90.0,
            elapsed_seconds: 1.0,
            turns: Vec::new(),
            embedding_model: model.into(),
            speakers: vec![voice(1.0, 0.0), voice(0.0, 1.0), voice(1.0, 1.0)],
        };
        engine::fsio::save_json(&turns, &result).unwrap();
        let mut library = VoiceLibrary::default();
        library
            .remember("Alex", &voice(1.0, 0.02), model, "")
            .unwrap();
        library
            .remember("Sam", &voice(0.02, 1.0), model, "")
            .unwrap();

        // the user typed a name for speaker 2 already; speaker 3 is nobody we know
        let mut names = vec![String::new(), "Samuel".to_string()];
        let filled = known_names(&library, &turns, &mut names);
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(names, vec!["Alex".to_string(), "Samuel".to_string()]);
        assert_eq!(filled, vec!["Alex".to_string()]);
    }

    fn profile(prompt: &str, glossary: Vec<GlossaryTerm>) -> Profile {
        Profile {
            id: "p".into(),
            name: "P".into(),
            prompt: prompt.into(),
            glossary,
        }
    }

    #[test]
    fn apply_profile_writes_the_glossary_under_the_real_stem() {
        let dir = TestDir::new("apply");
        // meeting.mp4 already has results, so meeting.mp3 is "meeting (mp3)"
        let earlier = ProjectPaths::new(dir.0.join("meeting"), "meeting");
        let t = Transcript::build("meeting.mp4", &empty_asr(), None, &[]);
        t.save(&earlier.transcript()).unwrap();
        let base = dir.0.join("glossary.txt");
        std::fs::write(&base, "Cloudflare\n").unwrap();

        let mut input = job_input(Path::new("C:/m/meeting.mp3"), &dir.0, Some(base));
        let p = profile("Formal.", vec![term("Acme", None)]);
        apply_profile(&mut input, &p).unwrap();

        let want = ProjectPaths::new(dir.0.join("meeting (mp3)"), "meeting (mp3)").glossary();
        assert_eq!(input.glossary.as_deref(), Some(want.as_path()));
        assert_eq!(
            std::fs::read_to_string(&want).unwrap(),
            "Cloudflare\nAcme\n"
        );
        assert_eq!(input.about.description, "Formal.");
    }

    #[test]
    fn a_profile_without_terms_leaves_the_glossary_alone() {
        let dir = TestDir::new("noterms");
        let mut input = job_input(Path::new("C:/m/a.mp3"), &dir.0, None);
        apply_profile(&mut input, &profile("Formal.", vec![])).unwrap();
        assert_eq!(input.glossary, None);
        assert_eq!(input.about.description, "Formal.");
        assert!(!dir.0.join("a").exists());
    }

    fn cue(id: u64, text: &str, status: CueStatus) -> TranslationCue {
        TranslationCue {
            id,
            start: id as f64,
            end: id as f64 + 0.5,
            source: "source".into(),
            text: text.into(),
            status,
            flags: vec![],
        }
    }

    fn translation(target: &str, cues: Vec<TranslationCue>) -> TranslationFile {
        TranslationFile {
            version: 1,
            target: target.into(),
            source_hash: String::new(),
            model: String::new(),
            profile: None,
            cues,
        }
    }

    #[test]
    fn untranslated_lines_are_marked_only_in_saved_files() {
        let dir = TestDir::new("translated");
        let paths = ProjectPaths::new(&dir.0, "a (mp3)");
        let file = translation(
            "de",
            vec![
                cue(1, "hallo", CueStatus::Translated),
                cue(2, "source", CueStatus::Untranslated),
                cue(3, "von Hand", CueStatus::Edited),
            ],
        );
        let written = write_translated(&file, &paths).unwrap();
        assert_eq!(
            written,
            ["srt", "vtt", "txt"].map(|e| paths.translated("de", e))
        );
        let srt = std::fs::read_to_string(paths.translated("de", "srt")).unwrap();
        assert!(
            srt.contains("1\n00:00:01,000 --> 00:00:01,500\nhallo\n\n"),
            "{srt}"
        );
        assert!(srt.contains("[untranslated] source\n"), "{srt}");
        assert!(srt.contains("von Hand\n"), "{srt}");
        assert!(!srt.contains('\u{200f}'), "no marks on an LTR target");
        let vtt = std::fs::read_to_string(paths.translated("de", "vtt")).unwrap();
        assert!(vtt.starts_with("WEBVTT\n") && vtt.contains("[untranslated] source\n"));
        let txt = std::fs::read_to_string(paths.translated("de", "txt")).unwrap();
        assert_eq!(
            txt,
            "[00:00:01] hallo\n[00:00:02] [untranslated] source\n[00:00:03] von Hand\n"
        );
        assert_eq!(file.cues[1].text, "source", "the marker is never stored");
    }

    #[test]
    fn a_cue_with_no_text_never_reaches_the_saved_files() {
        let dir = TestDir::new("empty-cue");
        let paths = ProjectPaths::new(&dir.0, "a");
        let file = translation(
            "fa",
            vec![
                cue(1, "", CueStatus::Translated),
                cue(2, "جالبه", CueStatus::Translated),
                cue(3, " \n ", CueStatus::Edited),
                cue(4, "بعدی", CueStatus::Translated),
            ],
        );
        write_translated(&file, &paths).unwrap();
        let srt = std::fs::read_to_string(paths.translated("fa", "srt")).unwrap();
        assert_eq!(
            srt,
            "1\n00:00:02,000 --> 00:00:02,500\n\u{200f}جالبه\n\n\
             2\n00:00:04,000 --> 00:00:04,500\n\u{200f}بعدی\n\n"
        );
        let parsed = engine::subparse::parse(&srt);
        assert_eq!(parsed.cues.len(), 2, "{:?}", parsed.warnings);
        assert!(parsed.warnings.is_empty(), "{:?}", parsed.warnings);
        let vtt = std::fs::read_to_string(paths.translated("fa", "vtt")).unwrap();
        assert_eq!(vtt.matches("-->").count(), 2);
        assert!(!vtt.contains("\n\n\n"), "{vtt:?}");
        let txt = std::fs::read_to_string(paths.translated("fa", "txt")).unwrap();
        assert_eq!(txt.lines().count(), 2, "{txt}");
    }

    #[test]
    fn rtl_targets_get_a_mark_per_line_in_every_file() {
        let dir = TestDir::new("rtl");
        let paths = ProjectPaths::new(&dir.0, "a");
        // long enough to wrap
        let long = "این یک جملهٔ بلند است که باید در دو خط نوشته شود تا روی صفحه خوانا بماند";
        let file = translation("fa", vec![cue(1, long, CueStatus::Translated)]);
        write_translated(&file, &paths).unwrap();
        let srt = std::fs::read_to_string(paths.translated("fa", "srt")).unwrap();
        let text: Vec<&str> = srt.lines().skip(2).take_while(|l| !l.is_empty()).collect();
        assert_eq!(text.len(), 2, "{srt}");
        assert!(text.iter().all(|l| l.starts_with('\u{200f}')), "{srt}");
        let txt = std::fs::read_to_string(paths.translated("fa", "txt")).unwrap();
        assert!(txt.starts_with("\u{200f}[00:00:01] "), "{txt}");
        assert_eq!(file.cues[0].text, long, "the marks are never stored");
    }

    #[test]
    fn saved_text_cannot_break_out_of_its_cue() {
        let file = translation(
            "de",
            vec![cue(
                1,
                "eins\n\n2\n00:00:09,000 --> 00:00:10,000\nforged",
                CueStatus::Translated,
            )],
        );
        let cues = translated_cues(&file);
        assert_eq!(cues.len(), 1);
        assert!(!cues[0].text.contains("\n\n") && !cues[0].text.contains("-->"));
    }

    #[test]
    fn own_cues_are_numbered_from_one() {
        let asr = AsrResult {
            model: None,
            language: "en".into(),
            audio_seconds: 9.0,
            elapsed_seconds: 0.0,
            segments: vec![engine::transcript::AsrSegment {
                start: 0.0,
                end: 8.0,
                text: "one. two.".into(),
                no_speech_prob: 0.0,
                words: vec![
                    engine::transcript::AsrWord {
                        text: "one.".into(),
                        start: 0.0,
                        end: 1.0,
                        prob: 1.0,
                    },
                    engine::transcript::AsrWord {
                        text: "two.".into(),
                        start: 6.0,
                        end: 7.0,
                        prob: 1.0,
                    },
                ],
            }],
        };
        let t = Transcript::build("a.mp3", &asr, None, &[]);
        let cues = transcript_cues(&t);
        assert_eq!(cues.iter().map(|c| c.id).collect::<Vec<_>>(), [1, 2]);
        assert_eq!(cues[1].text, "two.");
    }

    fn empty_asr() -> AsrResult {
        AsrResult {
            model: None,
            language: String::new(),
            audio_seconds: 0.0,
            elapsed_seconds: 0.0,
            segments: Vec::new(),
        }
    }

    /// A stand-in worker: a script that prints `lines` and ends with `code`. On Windows only.
    #[cfg(windows)]
    fn fake_worker(dir: &Path, file: &str, lines: &[&str], code: u32) -> PathBuf {
        let path = dir.join(file);
        let mut text = String::from("@echo off\r\n");
        for l in lines {
            text.push_str(&format!("echo {l}\r\n"));
        }
        // leaves a trace, so a test can tell whether it ran
        text.push_str(&format!(
            "echo ran> \"{}.ran\"\r\nexit /b {code}\r\n",
            path.display()
        ));
        std::fs::write(&path, text).unwrap();
        path
    }

    #[cfg(windows)]
    fn build(exe: &Path, backend: backends::Backend) -> Candidate {
        Candidate {
            exe: exe.to_path_buf(),
            backend: Some(backend),
        }
    }

    #[cfg(windows)]
    struct Dir(PathBuf);

    #[cfg(windows)]
    impl Dir {
        fn new(tag: &str) -> Self {
            let d = std::env::temp_dir().join(format!("vipr-chain-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&d);
            std::fs::create_dir_all(&d).unwrap();
            Dir(d)
        }
        fn ran(&self, file: &str) -> bool {
            self.0.join(format!("{file}.ran")).exists()
        }
    }

    #[cfg(windows)]
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    const MISSING_DLL: u32 = 0xC000_0135;
    const CLOSED: u32 = 0xC000_013A;
    const DONE: &str = r#"{"event":"done"}"#;

    #[cfg(windows)]
    #[test]
    fn a_build_that_cannot_start_hands_over_to_the_next_and_the_user_is_told() {
        let d = Dir::new("handover");
        let cuda = fake_worker(&d.0, "cuda.cmd", &[], MISSING_DLL);
        let vulkan = fake_worker(&d.0, "vulkan.cmd", &[], MISSING_DLL);
        let cpu = fake_worker(&d.0, "cpu.cmd", &[DONE], 0);
        let chain = [
            build(&cuda, backends::Backend::Cuda),
            build(&vulkan, backends::Backend::Vulkan),
            build(&cpu, backends::Backend::Cpu),
        ];
        let mut notes = Vec::new();
        let got = run_chain(&chain, &[], &[], &d.0.join("w.log"), &mut |v| {
            if v["event"] == "fallback" {
                notes.push(fallback_note(v));
            }
        });
        assert!(got.is_ok(), "{got:?}");
        assert_eq!(notes.len(), 2);
        assert!(notes[0].starts_with("CUDA did not work on this computer"));
        assert!(notes[0].ends_with("Trying Vulkan instead."));
        assert!(notes[1].starts_with("Vulkan did not work"));
        assert!(notes[1].ends_with("Trying CPU instead."));
        assert!(d.ran("cuda.cmd") && d.ran("vulkan.cmd") && d.ran("cpu.cmd"));
    }

    #[cfg(windows)]
    #[test]
    fn the_first_build_that_works_is_the_last_one_started() {
        let d = Dir::new("stops");
        let cuda = fake_worker(&d.0, "cuda.cmd", &[DONE], 0);
        let cpu = fake_worker(&d.0, "cpu.cmd", &[DONE], 0);
        let chain = [
            build(&cuda, backends::Backend::Cuda),
            build(&cpu, backends::Backend::Cpu),
        ];
        assert!(run_chain(&chain, &[], &[], &d.0.join("w.log"), &mut |_| {}).is_ok());
        assert!(d.ran("cuda.cmd"));
        assert!(!d.ran("cpu.cmd"));
    }

    #[cfg(windows)]
    #[test]
    fn an_error_about_the_work_itself_is_not_tried_again_on_another_build() {
        let d = Dir::new("clean");
        let cuda = fake_worker(
            &d.0,
            "cuda.cmd",
            &[r#"{"event":"error","message":"decoding audio: no audio track"}"#],
            1,
        );
        let cpu = fake_worker(&d.0, "cpu.cmd", &[DONE], 0);
        let chain = [
            build(&cuda, backends::Backend::Cuda),
            build(&cpu, backends::Backend::Cpu),
        ];
        let got = run_chain(&chain, &[], &[], &d.0.join("w.log"), &mut |_| {});
        assert_eq!(got.unwrap_err(), "decoding audio: no audio track");
        assert!(!d.ran("cpu.cmd"));
    }

    #[cfg(windows)]
    #[test]
    fn an_error_about_the_graphics_card_is_tried_on_the_next_build() {
        let d = Dir::new("gpu");
        let cuda = fake_worker(
            &d.0,
            "cuda.cmd",
            &[r#"{"event":"error","message":"CUDA error: out of memory"}"#],
            1,
        );
        let cpu = fake_worker(&d.0, "cpu.cmd", &[DONE], 0);
        let chain = [
            build(&cuda, backends::Backend::Cuda),
            build(&cpu, backends::Backend::Cpu),
        ];
        let mut notes = Vec::new();
        let got = run_chain(&chain, &[], &[], &d.0.join("w.log"), &mut |v| {
            if v["event"] == "fallback" {
                notes.push(fallback_note(v));
            }
        });
        assert!(got.is_ok());
        assert!(notes[0].contains("CUDA error: out of memory"));
    }

    #[cfg(windows)]
    #[test]
    fn a_worker_closed_from_outside_is_not_tried_again() {
        let d = Dir::new("closed");
        let cuda = fake_worker(&d.0, "cuda.cmd", &[], CLOSED);
        let cpu = fake_worker(&d.0, "cpu.cmd", &[DONE], 0);
        let chain = [
            build(&cuda, backends::Backend::Cuda),
            build(&cpu, backends::Backend::Cpu),
        ];
        assert!(run_chain(&chain, &[], &[], &d.0.join("w.log"), &mut |_| {}).is_err());
        assert!(!d.ran("cpu.cmd"));
    }

    #[cfg(windows)]
    #[test]
    fn when_every_build_fails_the_last_one_is_explained() {
        let d = Dir::new("all");
        let cuda = fake_worker(&d.0, "asr-worker.cmd", &[], MISSING_DLL);
        let cpu = fake_worker(&d.0, "cpu.cmd", &[], 0xC000_0005);
        let chain = [
            build(&cuda, backends::Backend::Cuda),
            build(&cpu, backends::Backend::Cpu),
        ];
        let err = run_chain(&chain, &[], &[], &d.0.join("w.log"), &mut |_| {}).unwrap_err();
        assert!(err.contains("0xC0000005"), "{err}");
    }

    #[cfg(windows)]
    #[test]
    fn a_build_that_is_not_there_hands_over_too() {
        let d = Dir::new("absent");
        let cpu = fake_worker(&d.0, "cpu.cmd", &[DONE], 0);
        let chain = [
            build(&d.0.join("gone.exe"), backends::Backend::Cuda),
            build(&cpu, backends::Backend::Cpu),
        ];
        assert!(run_chain(&chain, &[], &[], &d.0.join("w.log"), &mut |_| {}).is_ok());
    }

    #[test]
    fn a_cancel_that_came_while_a_process_was_starting_still_kills_it() {
        let start = || {
            let (program, args): (&str, &[&str]) = if cfg!(windows) {
                ("ping", &["-n", "30", "127.0.0.1"])
            } else {
                ("sleep", &["30"])
            };
            Command::new(program)
                .args(args)
                .stdout(Stdio::null())
                .spawn()
                .unwrap()
        };

        let mut child = start();
        assert!(track(&mut child, &AtomicBool::new(true)).is_none());
        assert!(child.try_wait().unwrap().is_some());

        let mut child = start();
        let tracked = track(&mut child, &AtomicBool::new(false));
        let still_running = child.try_wait().unwrap().is_none();
        let _ = child.kill();
        let _ = child.wait();
        assert!(tracked.is_some() && still_running);
    }

    #[test]
    fn a_workers_own_error_is_clipped_to_one_short_line() {
        assert_eq!(clip("loading model x\nmore"), "loading model x");
        assert!(clip(&"y".repeat(300)).len() < 110);
    }
}
