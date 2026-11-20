//! Saying why a worker program ended, in words a person can act on.
//!
//! When `asr-worker`, `diar-worker` or `llm-worker` dies without telling us (a crash inside the graphics driver, a
//! missing system file) all we have is the exit code. On Windows that is a status such as `0xC0000005`, shown by
//! Rust as `-1073741819`: no use to anyone. [`classify`] reads it, the end of the worker's log may refine it, and
//! [`explain`] says what happened and what to try, keeping the code and the log path at the end for a bug report.

use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::process::ExitStatus;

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
fn read_tail(path: &Path) -> String {
    const TAIL: u64 = 64 * 1024;
    let Ok(mut file) = std::fs::File::open(path) else {
        return String::new();
    };
    let len = file.metadata().map(|m| m.len()).unwrap_or(0);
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

/// The message for a worker (`name` is its file name without `.exe`) that ended with `status` and no result.
pub(crate) fn explain(name: &str, status: ExitStatus, log: &Path) -> String {
    let (code, signal) = (status.code(), signal_of(&status));
    message(name, code, signal, &read_tail(log), log)
}

fn message(
    name: &str,
    code: Option<i32>,
    signal: Option<i32>,
    log_text: &str,
    log: &Path,
) -> String {
    let what = headline(name);
    let cause = refine(classify(code, signal), log_text);
    let advice = advice(cause);
    let technical = detail(code, signal);
    let log = log.display().to_string();
    tr!("{what} {advice} (Technical details: {technical}; log file: {log})")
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

    #[test]
    fn the_message_names_the_step_says_what_to_do_and_keeps_the_details() {
        let text = message(
            "asr-worker",
            Some(-1073741819),
            None,
            "",
            Path::new("out/asr-worker.log"),
        );
        assert!(text.starts_with("Speech recognition stopped unexpectedly."));
        assert!(text.contains("graphics driver"));
        assert!(text.contains("0xC0000005"));
        assert!(text.contains("asr-worker.log"));
        assert!(!text.contains("-1073741819"));
    }

    #[test]
    fn another_program_is_named_by_its_file() {
        let text = message("other-tool", Some(1), None, "", Path::new("x.log"));
        assert!(text.starts_with("other-tool stopped unexpectedly."));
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
        let text = explain("asr-worker", status, Path::new("missing.log"));
        println!("{text}");
        assert!(text.starts_with("Speech recognition stopped unexpectedly."));
        assert!(text.contains("exit code 0xC0000005"));
    }
}
