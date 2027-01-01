//! Saying why a worker program ended, in words a person can act on.
//!
//! When `asr-worker`, `diar-worker` or `llm-worker` dies without telling us (a crash inside the graphics driver, a
//! missing system file) all we have is the exit code. On Windows that is a status such as `0xC0000005`, shown by
//! Rust as `-1073741819`: no use to anyone. [`classify`] reads it, the end of the worker's log may refine it, and
//! [`explain`] says what happened and what to try, keeping the code and the log path at the end for a bug report.

use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::process::ExitStatus;

use super::dlls;
use crate::i18n::tr;

/// Why a worker ended without a result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Cause {
    /// It crashed while working: most often the graphics driver.
    Crash,
    /// It could not run: a system file it needs is missing or the wrong kind.
    MissingFile,
    /// The processor or graphics card cannot run this build.
    Unsupported,
    /// The computer ran out of memory, RAM or graphics memory.
    OutOfMemory,
    /// Something else ended it: Task Manager, an antivirus, the system.
    Closed,
    /// No telling.
    Unknown,
}

/// What an exit code means. `code` is what the system reports, `signal` the signal on Unix (there is no code then).
pub(crate) fn classify(code: Option<i32>, signal: Option<i32>) -> Cause {
    if let Some(signal) = signal {
        return match signal {
            4 => Cause::Unsupported,    // SIGILL
            6 | 7 | 11 => Cause::Crash, // SIGABRT, SIGBUS, SIGSEGV
            9 | 15 => Cause::Closed,    // SIGKILL, SIGTERM
            _ => Cause::Unknown,
        };
    }
    let Some(code) = code else {
        return Cause::Unknown;
    };
    // Windows reports a crash as an NTSTATUS value; as an i32 it is negative (0xC0000005 is -1073741819)
    match code as u32 {
        // access violation, heap corruption, fast-fail (what abort() ends in), stack overflow, C++ exception
        0xC000_0005 | 0xC000_0374 | 0xC000_0409 | 0xC000_00FD | 0xE06D_7363 => Cause::Crash,
        // DLL not found, entry point not found, wrong kind of image, DLL failed to start, delay-load failures
        0xC000_0135 | 0xC000_0139 | 0xC000_007B | 0xC000_0142 | 0xC06D_007E | 0xC06D_007F => {
            Cause::MissingFile
        }
        0xC000_001D => Cause::Unsupported, // illegal instruction
        0xC000_0017 | 0xC000_012D => Cause::OutOfMemory,
        0xC000_013A => Cause::Closed, // Ctrl+C
        _ => Cause::Unknown,
    }
}

/// The log (the worker's stderr) says it ran out of memory: ggml and CUDA print it just before they give up.
fn mentions_memory(log: &str) -> bool {
    let log = log.to_lowercase();
    [
        "out of memory",
        "failed to allocate",
        "cudamalloc failed",
        "unable to allocate",
    ]
    .iter()
    .any(|m| log.contains(m))
}

/// The cause, once the log has had its say: a crash or an unknown end that the log blames on memory is memory.
pub(crate) fn refine(cause: Cause, log: &str) -> Cause {
    if matches!(cause, Cause::Crash | Cause::Unknown) && mentions_memory(log) {
        Cause::OutOfMemory
    } else {
        cause
    }
}

/// The exit code as a developer would look it up: `0xC0000005` for a Windows status, else the plain number.
fn code_text(code: i32) -> String {
    if code < 0 {
        format!("0x{:08X}", code as u32)
    } else {
        code.to_string()
    }
}

fn detail(code: Option<i32>, signal: Option<i32>) -> String {
    match (code, signal) {
        (_, Some(signal)) => format!("signal {signal}"),
        (Some(code), _) => format!("exit code {}", code_text(code)),
        _ => "no exit code".to_string(),
    }
}

/// The last part of the log, enough to hold what a worker printed before it went down.
pub(crate) fn read_tail(path: &Path) -> String {
    const TAIL: u64 = 64 * 1024;
    let Ok(mut file) = std::fs::File::open(path) else {
        return String::new();
    };
    let len = file.metadata().map_or(0, |m| m.len());
    if file
        .seek(SeekFrom::Start(len.saturating_sub(TAIL)))
        .is_err()
    {
        return String::new();
    }
    let mut bytes = Vec::new();
    let _ = file.read_to_end(&mut bytes);
    String::from_utf8_lossy(&bytes).into_owned()
}

#[cfg(unix)]
fn signal_of(status: &ExitStatus) -> Option<i32> {
    std::os::unix::process::ExitStatusExt::signal(status)
}

#[cfg(not(unix))]
// the same signature as the Unix one above
#[allow(clippy::trivially_copy_pass_by_ref)]
fn signal_of(_: &ExitStatus) -> Option<i32> {
    None
}

/// What stopped, for a worker by its file name.
fn headline(name: &str) -> String {
    match name {
        "asr-worker" => tr!("Speech recognition stopped unexpectedly.").to_string(),
        "diar-worker" => tr!("Speaker detection stopped unexpectedly.").to_string(),
        "llm-worker" => tr!("The AI step stopped unexpectedly.").to_string(),
        _ => tr!("{name} stopped unexpectedly."),
    }
}

/// What to do about it.
fn advice(cause: Cause) -> &'static str {
    match cause {
        Cause::Crash => tr!(
            "It crashed while working. The usual cause is the graphics driver: update it, restart the computer and try again. \
             If it keeps happening, choose a smaller model."
        ),
        Cause::MissingFile => tr!(
            "It could not run because a file Windows needs for it is missing. Install the latest Microsoft Visual C++ \
             Redistributable and update your graphics driver, or reinstall ViPr."
        ),
        Cause::Unsupported => tr!(
            "This computer's processor or graphics card cannot run this version of ViPr. Use the Vulkan or the CPU version instead."
        ),
        Cause::OutOfMemory => tr!(
            "The computer ran out of memory (RAM or graphics memory). Close other programs, games and video especially, \
             or choose a smaller model, then try again."
        ),
        Cause::Closed => tr!(
            "Something closed it: Task Manager, an antivirus program, or Windows because memory was short. Try again. \
             If it happens every time, allow ViPr's folder in your antivirus."
        ),
        Cause::Unknown => tr!(
            "It did not say why. Try again. If it keeps happening, include the log file when you report the problem."
        ),
    }
}

/// Where a missing DLL comes from, which decides what to do about it.
fn fix_for(files: &[String]) -> &'static str {
    let any = |starts: &[&str]| {
        files.iter().any(|f| {
            let f = f.to_lowercase();
            starts.iter().any(|s| f.starts_with(s))
        })
    };
    if any(&[
        "cublas",
        "cudart",
        "cudnn",
        "cufft",
        "curand",
        "cusparse",
        "cusolver",
        "nvrtc",
        "nvjitlink",
    ]) {
        tr!(
            "The CUDA files come with NVIDIA's CUDA Toolkit 13: install it from developer.nvidia.com/cuda-downloads, \
             or use the Vulkan or the CPU version of ViPr, which do not need it."
        )
    } else if any(&["msvcp", "vcruntime", "concrt", "vcomp", "ucrtbase"]) {
        tr!(
            "The Microsoft Visual C++ Redistributable has it: install the latest one from \
             aka.ms/vs/17/release/vc_redist.x64.exe, or reinstall ViPr."
        )
    } else {
        tr!("Reinstall ViPr to put the missing file back, and update your graphics driver.")
    }
}

/// "It could not start because Windows could not find `cublas64_13.dll`. The CUDA files come with ..."
fn missing_advice(files: &[String]) -> String {
    let list = files.join(", ");
    let found = tr!("It could not start because Windows could not find {list}.");
    let fix = fix_for(files);
    tr!("{found} {fix}")
}

/// What ended a program and what it left behind.
struct Ended<'a> {
    code: Option<i32>,
    signal: Option<i32>,
    /// The end of its log.
    log_text: &'a str,
    /// DLLs it needs that Windows cannot find (only asked for when it ended that way).
    missing: &'a [String],
    log: &'a Path,
}

impl Ended<'_> {
    fn cause(&self) -> Cause {
        refine(classify(self.code, self.signal), self.log_text)
    }

    /// `what` (which program, what it was doing) and `advice` (what to do) with the details a report needs.
    fn text(&self, what: &str, advice: &str) -> String {
        let technical = detail(self.code, self.signal);
        let log = self.log.display().to_string();
        tr!("{what} {advice} (Technical details: {technical}; log file: {log})")
    }
}

/// Why a worker ended, in full for the user and in brief for a note about switching to another build.
pub(crate) struct Diagnosis {
    /// What stopped, what to do, and the details for a report.
    pub message: String,
    pub cause: Cause,
    /// "`cublas64_13.dll` is missing", "it crashed", ...
    pub brief: String,
}

/// Looks at how a worker (`name` is its file name without `.exe`) ended with `status` and no result.
pub(crate) fn diagnose(name: &str, exe: &Path, status: ExitStatus, log: &Path) -> Diagnosis {
    let (code, signal) = (status.code(), signal_of(&status));
    let missing = if classify(code, signal) == Cause::MissingFile {
        dlls::missing(exe)
    } else {
        Vec::new()
    };
    let ended = Ended {
        code,
        signal,
        log_text: &read_tail(log),
        missing: &missing,
        log,
    };
    Diagnosis {
        message: worker_message(name, &ended),
        cause: ended.cause(),
        brief: brief(ended.cause(), &missing),
    }
}

/// The cause in a few words, to follow "CUDA did not work on this computer (".
pub(crate) fn brief(cause: Cause, missing: &[String]) -> String {
    match cause {
        Cause::MissingFile if !missing.is_empty() => {
            let list = missing.join(", ");
            tr!("missing {list}")
        }
        Cause::MissingFile => tr!("a file it needs is missing").to_string(),
        Cause::Crash => tr!("it crashed").to_string(),
        Cause::OutOfMemory => tr!("it ran out of memory").to_string(),
        Cause::Unsupported => tr!("this computer cannot run it").to_string(),
        Cause::Closed | Cause::Unknown => tr!("it stopped unexpectedly").to_string(),
    }
}

/// Is another build of the program worth trying after a failure? A process that died by itself (a crash, a missing
/// library, no memory) is: another backend may run where this one could not. One closed from outside is not, and
/// neither is a clean error report about the work itself (a file that cannot be read fails the same on every
/// backend), unless the report or the log points at the graphics card or the model.
pub(crate) fn worth_retrying(cause: Option<Cause>, error: Option<&str>, log: &str) -> bool {
    if let Some(error) = error {
        let text = format!("{error}\n{log}").to_lowercase();
        return mentions_memory(&text)
            || [
                "cuda",
                "cublas",
                "vulkan",
                "gpu",
                "loading model",
                "load model",
                "failed to load",
            ]
            .iter()
            .any(|w| text.contains(w));
    }
    !matches!(cause, Some(Cause::Closed))
}

fn worker_message(name: &str, ended: &Ended) -> String {
    let cause = ended.cause();
    let advice = if cause == Cause::MissingFile && !ended.missing.is_empty() {
        missing_advice(ended.missing)
    } else {
        advice(cause).to_string()
    };
    ended.text(&headline(name), &advice)
}

/// What ffmpeg's log says went wrong, for the errors a person can do something about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Reason {
    DiskFull,
    Denied,
    GpuEncoder,
    MissingInput,
    Damaged,
}

pub(crate) fn ffmpeg_reason(log: &str) -> Option<Reason> {
    let log = log.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| log.contains(w));
    if has(&["no space left on device"]) {
        Some(Reason::DiskFull)
    } else if has(&["permission denied", "access is denied"]) {
        Some(Reason::Denied)
    } else if has(&[
        "nvenc",
        "nvcuda",
        "cuda_error",
        "openencodesession",
        "no capable devices",
        "_amf",
        "_qsv",
        "libmfx",
    ]) {
        Some(Reason::GpuEncoder)
    } else if has(&["no such file or directory"]) {
        Some(Reason::MissingInput)
    } else if has(&[
        "invalid data found when processing input",
        "moov atom not found",
    ]) {
        Some(Reason::Damaged)
    } else {
        None
    }
}

/// The last thing ffmpeg printed, cleaned for showing and cut to a sensible length.
fn last_line(log: &str) -> Option<String> {
    let line = log.lines().rev().map(str::trim).find(|l| !l.is_empty())?;
    let line = engine::lang::clean_separators(line);
    Some(match line.char_indices().nth(200) {
        Some((cut, _)) => format!("{}...", &line[..cut]),
        None => line,
    })
}

/// What to do about an export that ended, when it ended the way FFmpeg ordinarily does (exit code 1 and a message).
fn ffmpeg_advice(ended: &Ended) -> String {
    match ended.cause() {
        Cause::Crash | Cause::Unsupported => tr!(
            "It crashed while working. If you chose the graphics card, update your graphics driver or choose Processor \
             in the export dialog, then try again."
        )
        .to_string(),
        Cause::OutOfMemory => tr!(
            "The computer ran out of memory. Close other programs, or choose a smaller picture size in the export dialog, \
             then try again."
        )
        .to_string(),
        Cause::Closed => advice(Cause::Closed).to_string(),
        Cause::MissingFile => advice(Cause::MissingFile).to_string(),
        Cause::Unknown => match ffmpeg_reason(ended.log_text) {
            Some(Reason::DiskFull) => tr!(
                "There is no space left on the disk. Free some space or choose another folder, then try again."
            )
            .to_string(),
            Some(Reason::Denied) => tr!(
                "ViPr is not allowed to write the file there, or another program has it open. Close that program or choose \
                 another folder, then try again."
            )
            .to_string(),
            Some(Reason::GpuEncoder) => tr!(
                "The graphics card could not make this video. Choose Processor in the export dialog and try again."
            )
            .to_string(),
            Some(Reason::MissingInput) => tr!(
                "ffmpeg could not find a file it needs: the recording may have been moved or renamed, or the folder you \
                 chose no longer exists."
            )
            .to_string(),
            Some(Reason::Damaged) => tr!(
                "The recording looks damaged, or it is in a format ffmpeg cannot read."
            )
            .to_string(),
            None => match last_line(ended.log_text) {
                Some(reason) => tr!("ffmpeg said: {reason}"),
                None => advice(Cause::Unknown).to_string(),
            },
        },
    }
}

/// The message for an export process that ended with `status` without making the file.
pub(crate) fn explain_export(status: ExitStatus, log: &Path) -> String {
    let log_text = read_tail(log);
    let ended = Ended {
        code: status.code(),
        signal: signal_of(&status),
        log_text: &log_text,
        missing: &[],
        log,
    };
    ended.text(
        tr!("ffmpeg could not make the file."),
        &ffmpeg_advice(&ended),
    )
}

/// Why the process that reads a recording's sound ended with `status` without doing so: the line it gave as the
/// reason when it ended in the ordinary way, else what became of it.
pub(crate) fn explain_decode(status: ExitStatus, log: &Path) -> String {
    let log_text = read_tail(log);
    let ended = Ended {
        code: status.code(),
        signal: signal_of(&status),
        log_text: &log_text,
        missing: &[],
        log,
    };
    let cause = ended.cause();
    let said = log_text
        .lines()
        .rev()
        .map(str::trim)
        .find(|l| !l.is_empty());
    match said.filter(|_| cause == Cause::Unknown) {
        Some(reason) => reason.to_string(),
        None => ended.text(
            tr!("Reading the audio from the file stopped unexpectedly."),
            match cause {
                Cause::Crash => {
                    tr!("The recording looks damaged, or it is in a format ffmpeg cannot read.")
                }
                other => advice(other),
            },
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_crash_statuses_are_read_from_their_negative_form() {
        assert_eq!(classify(Some(-1073741819), None), Cause::Crash); // 0xC0000005
        assert_eq!(classify(Some(-1073740791), None), Cause::Crash); // 0xC0000409
        assert_eq!(classify(Some(-1073741515), None), Cause::MissingFile); // 0xC0000135
        assert_eq!(classify(Some(-1073741795), None), Cause::Unsupported); // 0xC000001D
        assert_eq!(classify(Some(-1073741801), None), Cause::OutOfMemory); // 0xC0000017
        assert_eq!(classify(Some(-1073741510), None), Cause::Closed); // 0xC000013A
    }

    #[test]
    fn ordinary_codes_and_missing_codes_are_unknown() {
        assert_eq!(classify(Some(1), None), Cause::Unknown);
        assert_eq!(classify(Some(101), None), Cause::Unknown);
        assert_eq!(classify(None, None), Cause::Unknown);
    }

    #[test]
    fn unix_signals_are_read() {
        assert_eq!(classify(None, Some(11)), Cause::Crash);
        assert_eq!(classify(None, Some(9)), Cause::Closed);
        assert_eq!(classify(None, Some(4)), Cause::Unsupported);
    }

    #[test]
    fn the_log_can_blame_memory_for_a_crash_but_not_override_a_clear_cause() {
        let log = "ggml_backend_cuda_buffer_type_alloc_buffer: allocating 8000 MiB failed\nCUDA error: out of memory";
        assert_eq!(refine(Cause::Crash, log), Cause::OutOfMemory);
        assert_eq!(refine(Cause::Unknown, log), Cause::OutOfMemory);
        assert_eq!(refine(Cause::MissingFile, log), Cause::MissingFile);
        assert_eq!(refine(Cause::Crash, "all fine"), Cause::Crash);
    }

    #[test]
    fn the_technical_part_shows_the_code_the_way_it_is_looked_up() {
        assert_eq!(detail(Some(-1073741819), None), "exit code 0xC0000005");
        assert_eq!(detail(Some(1), None), "exit code 1");
        assert_eq!(detail(None, Some(11)), "signal 11");
    }

    fn ended<'a>(code: Option<i32>, log_text: &'a str, missing: &'a [String]) -> Ended<'a> {
        Ended {
            code,
            signal: None,
            log_text,
            missing,
            log: Path::new("out/x.log"),
        }
    }

    #[test]
    fn the_message_names_the_step_says_what_to_do_and_keeps_the_details() {
        let e = Ended {
            log: Path::new("out/asr-worker.log"),
            ..ended(Some(-1073741819), "", &[])
        };
        let text = worker_message("asr-worker", &e);
        assert!(text.starts_with("Speech recognition stopped unexpectedly."));
        assert!(text.contains("graphics driver"));
        assert!(text.contains("0xC0000005"));
        assert!(text.contains("asr-worker.log"));
        assert!(!text.contains("-1073741819"));
    }

    #[test]
    fn another_program_is_named_by_its_file() {
        let text = worker_message("other-tool", &ended(Some(1), "", &[]));
        assert!(text.starts_with("other-tool stopped unexpectedly."));
    }

    #[test]
    fn a_missing_cuda_library_is_named_with_what_to_do() {
        let files = ["cublas64_13.dll".to_string()];
        let text = worker_message("asr-worker", &ended(Some(-1073741515), "", &files));
        assert!(text.contains("could not find cublas64_13.dll"));
        assert!(text.contains("CUDA Toolkit 13"));
        assert!(!text.contains("Redistributable"));
        assert!(text.contains("0xC0000135"));
    }

    #[test]
    fn a_missing_c_runtime_points_to_the_redistributable_and_other_files_to_a_reinstall() {
        let vc = ["MSVCP140.dll".to_string()];
        assert!(
            worker_message("asr-worker", &ended(Some(-1073741515), "", &vc)).contains("vc_redist")
        );
        let other = ["thing.dll".to_string()];
        let text = worker_message("asr-worker", &ended(Some(-1073741515), "", &other));
        assert!(text.contains("Reinstall ViPr"));
    }

    #[test]
    fn a_missing_file_without_names_keeps_the_general_advice() {
        let text = worker_message("asr-worker", &ended(Some(-1073741515), "", &[]));
        assert!(text.contains("Redistributable"));
    }

    #[test]
    fn ffmpeg_errors_become_reasons_a_person_can_act_on() {
        let reason = |log: &str| ffmpeg_reason(log);
        assert_eq!(
            reason("av_write_frame: No space left on device"),
            Some(Reason::DiskFull)
        );
        assert_eq!(reason("out.mp4: Permission denied"), Some(Reason::Denied));
        assert_eq!(
            reason("[h264_nvenc @ 0x1] OpenEncodeSessionEx failed: out of memory (10)"),
            Some(Reason::GpuEncoder)
        );
        assert_eq!(
            reason("in.mp4: No such file or directory"),
            Some(Reason::MissingInput)
        );
        assert_eq!(
            reason("in.mp4: Invalid data found when processing input"),
            Some(Reason::Damaged)
        );
        assert_eq!(reason("something unusual"), None);
        assert_eq!(reason(""), None);
    }

    #[test]
    fn the_ffmpeg_message_gives_the_reason_or_the_last_line_or_admits_it_does_not_know() {
        let msg = |code, log: &str| {
            let e = ended(Some(code), log, &[]);
            e.text("ffmpeg could not make the file.", &ffmpeg_advice(&e))
        };
        let full = msg(1, "[out] Error writing trailer: No space left on device\n");
        assert!(full.contains("no space left on the disk"));
        assert!(full.contains("exit code 1"));
        let other = msg(1, "\nUnrecognized option 'foo'.\n\n");
        assert!(other.contains("ffmpeg said: Unrecognized option 'foo'."));
        assert!(msg(1, "").contains("did not say why"));
        assert!(msg(-1073741819, "").contains("choose Processor"));
        assert!(msg(-1073741819, "").contains("0xC0000005"));
    }

    #[cfg(windows)]
    #[test]
    fn a_failed_audio_read_gives_its_own_reason_and_a_crash_is_explained() {
        use std::os::windows::process::ExitStatusExt;
        let dir = std::env::temp_dir().join(format!("vipr-decode-exit-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let log = dir.join("audio.log");
        std::fs::write(
            &log,
            "[mov] noise\nmoov atom not found: ffmpeg could not read this file\n",
        )
        .unwrap();
        assert_eq!(
            explain_decode(ExitStatus::from_raw(1), &log),
            "moov atom not found: ffmpeg could not read this file"
        );
        let crash = explain_decode(ExitStatus::from_raw(0xC000_0005), &log);
        assert!(crash.starts_with("Reading the audio from the file stopped unexpectedly."));
        assert!(crash.contains("looks damaged"));
        assert!(crash.contains("0xC0000005"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_last_line_is_short_and_clean() {
        assert_eq!(last_line("a\n\n  b  \n\n").as_deref(), Some("b"));
        assert_eq!(last_line("\n\n"), None);
        assert!(last_line(&"x".repeat(500)).unwrap().len() < 210);
    }

    #[test]
    fn a_tail_is_read_from_the_end_of_a_big_log() {
        let dir = std::env::temp_dir().join(format!("vipr-exit-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("w.log");
        let mut big = "x".repeat(200_000);
        big.push_str("\nCUDA error: out of memory\n");
        std::fs::write(&path, big).unwrap();
        assert!(mentions_memory(&read_tail(&path)));
        assert!(read_tail(&dir.join("missing.log")).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn a_real_windows_status_is_explained() {
        use std::os::windows::process::ExitStatusExt;
        let status = ExitStatus::from_raw(0xC000_0005);
        let found = diagnose(
            "asr-worker",
            Path::new("asr-worker.exe"),
            status,
            Path::new("missing.log"),
        );
        assert_eq!(found.cause, Cause::Crash);
        assert_eq!(found.brief, "it crashed");
        let text = found.message;
        assert!(text.starts_with("Speech recognition stopped unexpectedly."));
        assert!(text.contains("exit code 0xC0000005"));
    }

    #[test]
    fn a_crash_or_a_missing_library_is_worth_another_backend_but_being_closed_is_not() {
        for c in [
            Cause::Crash,
            Cause::MissingFile,
            Cause::OutOfMemory,
            Cause::Unsupported,
            Cause::Unknown,
        ] {
            assert!(worth_retrying(Some(c), None, ""), "{c:?}");
        }
        assert!(!worth_retrying(Some(Cause::Closed), None, ""));
    }

    #[test]
    fn a_clean_error_is_worth_another_backend_only_when_it_points_at_the_card_or_the_model() {
        assert!(!worth_retrying(
            None,
            Some("decoding audio: no audio track"),
            ""
        ));
        assert!(!worth_retrying(
            None,
            Some("cannot write the output"),
            "all fine"
        ));
        assert!(worth_retrying(None, Some("CUDA error: invalid device"), ""));
        assert!(worth_retrying(
            None,
            Some("loading model m.bin: failed"),
            ""
        ));
        assert!(worth_retrying(
            None,
            Some("whisper failed"),
            "ggml: out of memory"
        ));
        assert!(worth_retrying(
            None,
            Some("x"),
            "ggml_vulkan: Failed to ..."
        ));
    }

    #[test]
    fn the_brief_names_the_missing_files_or_the_cause() {
        let files = [
            "cublas64_13.dll".to_string(),
            "cublasLt64_13.dll".to_string(),
        ];
        assert_eq!(
            brief(Cause::MissingFile, &files),
            "missing cublas64_13.dll, cublasLt64_13.dll"
        );
        assert_eq!(brief(Cause::Crash, &[]), "it crashed");
        assert_eq!(brief(Cause::OutOfMemory, &[]), "it ran out of memory");
    }
}
