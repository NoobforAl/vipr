//! Whole-recording audio, for speech recognition and for checking a file before it is queued.

use std::path::Path;

use engine::audio::TARGET_RATE;
use ffmpeg_next::ffi;

use crate::ff::{Input, MAX_GAP_SECS, seconds};
use crate::{AudioReader, Cancel, Error};

/// Can FFmpeg decode sound from this file? Opens it and decodes the start of the first audio track, so a file
/// that only has the right name is not accepted. Reads only a little, but touches the disk.
pub fn can_read_audio(path: &Path) -> bool {
    let read = || -> crate::Result<usize> {
        let mut reader = AudioReader::open(path, 0.0, TARGET_RATE, 1, &Cancel::new())?;
        reader.read(&mut vec![0.0; TARGET_RATE as usize])
    };
    read().is_ok_and(|samples| samples > 0)
}

/// The first audio track as mono 16 kHz samples, what Whisper and the diarizer take.
///
/// The built-in decoders are tried first ([`engine::audio::decode_to_mono_16k`]); FFmpeg reads what they can't.
/// Cancelling stops an FFmpeg decode at once; a built-in one finishes first and then reports the cancel.
pub fn decode_to_mono_16k(path: &Path, cancel: &Cancel) -> engine::Result<Vec<f32>> {
    let cancelled = || engine::Error::Audio(Error::Cancelled.to_string());
    if cancel.is_cancelled() {
        return Err(cancelled());
    }
    let built_in = engine::audio::decode_to_mono_16k(path);
    if cancel.is_cancelled() {
        return Err(cancelled());
    }
    let native = match built_in {
        Ok(mut samples) => {
            // the built-in decoders give the track's own samples; times are counted from the recording's start
            let silence = late_start(path, cancel);
            samples.splice(0..0, std::iter::repeat_n(0.0, silence));
            return Ok(samples);
        }
        // a missing file is not a format problem
        Err(e @ engine::Error::Io { .. }) => return Err(e),
        Err(e) => e,
    };
    match decode_with_ffmpeg(path, cancel) {
        Ok(samples) => Ok(samples),
        Err(Error::Cancelled) => Err(cancelled()),
        Err(e) => Err(engine::Error::Audio(format!(
            "{}: ffmpeg could not read this file ({e}) (the built-in decoders said: {native})",
            path.display()
        ))),
    }
}

/// How many 16 kHz samples after the recording starts its first audio track does. 0 when FFmpeg can't tell.
fn late_start(path: &Path, cancel: &Cancel) -> usize {
    let Ok(input) = Input::open(path, cancel) else {
        return 0;
    };
    let Some(&index) = input.audio_streams().first() else {
        return 0;
    };
    let stream = input.stream(index);
    if stream.start_time == ffi::AV_NOPTS_VALUE {
        return 0;
    }
    let late = seconds(stream.start_time, stream.time_base)
        - input.start_time() as f64 / f64::from(ffi::AV_TIME_BASE);
    // less than a few milliseconds is rounding, more than the limit a broken clock
    if (0.005..MAX_GAP_SECS as f64).contains(&late) {
        (late * f64::from(TARGET_RATE)).round() as usize
    } else {
        0
    }
}

/// [`decode_to_mono_16k`] without the built-in decoders.
pub(crate) fn decode_with_ffmpeg(path: &Path, cancel: &Cancel) -> crate::Result<Vec<f32>> {
    let mut reader = AudioReader::open(path, 0.0, TARGET_RATE, 1, cancel)?;
    let mut samples = Vec::new();
    let mut piece = vec![0.0; 1 << 14];
    loop {
        let n = reader.read(&mut piece)?;
        if n == 0 {
            break;
        }
        samples.extend_from_slice(&piece[..n]);
    }
    if samples.is_empty() {
        return Err(Error::Ffmpeg("no sound found".into()));
    }
    samples.shrink_to_fit();
    Ok(samples)
}
