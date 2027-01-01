//! Thin owners of FFmpeg's objects, so nothing else in the crate has to remember to free them.

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::path::Path;
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};

use ffmpeg_next::ffi;

use crate::{Cancel, Error, Result};

/// FFmpeg's text for one of its error codes.
pub(crate) fn error_text(code: c_int) -> String {
    let mut buf = [0 as c_char; 256];
    // SAFETY: the buffer is as long as said, and av_strerror always terminates it
    unsafe {
        ffi::av_strerror(code, buf.as_mut_ptr(), buf.len());
        CStr::from_ptr(buf.as_ptr()).to_string_lossy().into_owned()
    }
}

/// `what: why` for a negative return value.
pub(crate) fn check(code: c_int, what: &str) -> Result<c_int> {
    if code < 0 {
        return Err(Error::Ffmpeg(format!("{what}: {}", error_text(code))));
    }
    Ok(code)
}

/// The "try again" return value: the filter or codec wants input first.
pub(crate) fn again(code: c_int) -> bool {
    code == ffi::AVERROR(ffmpeg_next::error::EAGAIN)
}

pub(crate) fn cstring(text: &str) -> Result<CString> {
    CString::new(text).map_err(|_| Error::Ffmpeg(format!("a NUL byte in '{text}'")))
}

/// A path as FFmpeg takes it. The `file:` keeps a name with a colon from being read as a protocol.
pub(crate) fn url(path: &Path) -> Result<CString> {
    let text = path
        .to_str()
        .ok_or_else(|| Error::Ffmpeg(format!("{}: not a Unicode path", path.display())))?;
    cstring(&format!("file:{text}"))
}

/// # Safety
/// `text` is null or a terminated string.
pub(crate) unsafe fn string(text: *const c_char) -> Option<String> {
    (!text.is_null()).then(|| {
        unsafe { CStr::from_ptr(text) }
            .to_string_lossy()
            .into_owned()
    })
}

/// The most time, in all, that a stream may hold nothing and still have it kept and filled in. Times come from the
/// file, so a broken or hostile one can claim any gap; what goes past this is closed up instead.
pub(crate) const MAX_GAP_SECS: i64 = 3600;

pub(crate) const fn rational(num: c_int, den: c_int) -> ffi::AVRational {
    ffi::AVRational { num, den }
}

/// Microseconds, the unit of FFmpeg's container times.
pub(crate) const MICROS: ffi::AVRational = rational(1, ffi::AV_TIME_BASE);

pub(crate) fn rescale(value: i64, from: ffi::AVRational, to: ffi::AVRational) -> i64 {
    // SAFETY: plain arithmetic
    unsafe { ffi::av_rescale_q(value, from, to) }
}

pub(crate) fn valid(r: ffi::AVRational) -> bool {
    r.num > 0 && r.den > 0
}

pub(crate) fn seconds(value: i64, time_base: ffi::AVRational) -> f64 {
    value as f64 * f64::from(time_base.num) / f64::from(time_base.den.max(1))
}

macro_rules! owned {
    ($name:ident, $ty:ty, $alloc:path, $free:path) => {
        pub(crate) struct $name(*mut $ty);

        // SAFETY: the object is owned here alone, and FFmpeg does not tie it to a thread
        unsafe impl Send for $name {}

        impl $name {
            pub(crate) fn new() -> Self {
                // SAFETY: a plain allocation
                let p = unsafe { $alloc() };
                assert!(!p.is_null(), "out of memory");
                Self(p)
            }

            pub(crate) fn as_ptr(&self) -> *mut $ty {
                self.0
            }
        }

        impl std::ops::Deref for $name {
            type Target = $ty;
            fn deref(&self) -> &$ty {
                // SAFETY: not null, and ours for as long as `self` lives
                unsafe { &*self.0 }
            }
        }

        impl std::ops::DerefMut for $name {
            fn deref_mut(&mut self) -> &mut $ty {
                // SAFETY: as above, and `&mut self` makes it the only reference
                unsafe { &mut *self.0 }
            }
        }

        impl Drop for $name {
            fn drop(&mut self) {
                // SAFETY: allocated by the matching function and freed once
                unsafe { $free(&mut self.0) }
            }
        }
    };
}

owned!(Frame, ffi::AVFrame, ffi::av_frame_alloc, ffi::av_frame_free);
owned!(
    Packet,
    ffi::AVPacket,
    ffi::av_packet_alloc,
    ffi::av_packet_free
);

impl Frame {
    /// Another reference to the same picture or sound, with properties of its own.
    pub(crate) fn share(&self) -> Result<Frame> {
        let copy = Frame::new();
        // SAFETY: both are our frames, the new one empty
        check(
            unsafe { ffi::av_frame_ref(copy.as_ptr(), self.as_ptr()) },
            "Error copying a frame",
        )?;
        Ok(copy)
    }
}

/// A decoder or encoder context.
pub(crate) struct CodecContext(*mut ffi::AVCodecContext);

// SAFETY: owned here alone
unsafe impl Send for CodecContext {}

impl CodecContext {
    pub(crate) fn new(codec: *const ffi::AVCodec) -> Result<Self> {
        // SAFETY: `codec` comes from avcodec_find_*
        let p = unsafe { ffi::avcodec_alloc_context3(codec) };
        if p.is_null() {
            return Err(Error::Ffmpeg("out of memory".into()));
        }
        Ok(Self(p))
    }

    pub(crate) fn as_ptr(&self) -> *mut ffi::AVCodecContext {
        self.0
    }
}

impl std::ops::Deref for CodecContext {
    type Target = ffi::AVCodecContext;
    fn deref(&self) -> &ffi::AVCodecContext {
        // SAFETY: not null and ours
        unsafe { &*self.0 }
    }
}

impl std::ops::DerefMut for CodecContext {
    fn deref_mut(&mut self) -> &mut ffi::AVCodecContext {
        // SAFETY: not null, ours, and borrowed mutably
        unsafe { &mut *self.0 }
    }
}

impl Drop for CodecContext {
    fn drop(&mut self) {
        // SAFETY: freed once
        unsafe { ffi::avcodec_free_context(&raw mut self.0) }
    }
}

/// An options dictionary.
pub(crate) struct Dict(*mut ffi::AVDictionary);

impl Dict {
    pub(crate) fn new() -> Self {
        Self(ptr::null_mut())
    }

    pub(crate) fn set(&mut self, key: &str, value: &str) -> Result<()> {
        let (key, value) = (cstring(key)?, cstring(value)?);
        // SAFETY: both are terminated, and av_dict_set copies them
        unsafe { ffi::av_dict_set(&raw mut self.0, key.as_ptr(), value.as_ptr(), 0) };
        Ok(())
    }

    /// For the functions that take the options and leave the unused ones behind.
    pub(crate) fn as_mut(&mut self) -> *mut *mut ffi::AVDictionary {
        &raw mut self.0
    }

    pub(crate) fn keys(&self) -> Vec<String> {
        let mut keys = Vec::new();
        let mut entry: *const ffi::AVDictionaryEntry = ptr::null();
        loop {
            // SAFETY: walking our own dictionary
            entry = unsafe { ffi::av_dict_iterate(self.0, entry) };
            if entry.is_null() {
                return keys;
            }
            // SAFETY: an entry's key is a string
            keys.extend(unsafe { string((*entry).key) });
        }
    }
}

impl Drop for Dict {
    fn drop(&mut self) {
        // SAFETY: freed once
        unsafe { ffi::av_dict_free(&raw mut self.0) }
    }
}

/// One metadata value, the key matched without regard to case.
pub(crate) fn metadata(dict: *mut ffi::AVDictionary, key: &str) -> Option<String> {
    let key = CString::new(key).ok()?;
    // SAFETY: `dict` is a stream's or file's own dictionary (or null, which holds nothing)
    unsafe {
        let entry = ffi::av_dict_get(dict, key.as_ptr(), ptr::null(), 0);
        if entry.is_null() {
            return None;
        }
        string((*entry).value)
    }
}

/// Lets a blocking read give up as soon as the caller cancels.
unsafe extern "C" fn interrupted(opaque: *mut c_void) -> c_int {
    // SAFETY: `opaque` is the flag `Input` keeps alive for as long as the context
    let flag = unsafe { &*opaque.cast::<AtomicBool>() };
    c_int::from(flag.load(Ordering::Relaxed))
}

/// An opened media file.
pub(crate) struct Input {
    ctx: *mut ffi::AVFormatContext,
    /// Held because the interrupt callback reads it.
    cancel: Cancel,
}

// SAFETY: the context is used by one thread at a time
unsafe impl Send for Input {}

impl Input {
    pub(crate) fn open(path: &Path, cancel: &Cancel) -> Result<Self> {
        crate::init();
        // a local file may open without ever asking the callback
        if cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        let name = url(path)?;
        let cancel = cancel.clone();
        let fail = |code: c_int| {
            if cancel.is_cancelled() {
                Error::Cancelled
            } else {
                Error::Open {
                    path: path.to_path_buf(),
                    reason: error_text(code),
                }
            }
        };
        let mut options = Dict::new();
        // as the ffmpeg program does, so a recorded TV stream shows all its programs
        options.set("scan_all_pmts", "1")?;
        // SAFETY: the context is allocated here, and avformat_open_input frees it when it fails
        unsafe {
            let mut ctx = ffi::avformat_alloc_context();
            if ctx.is_null() {
                return Err(Error::Ffmpeg("out of memory".into()));
            }
            (*ctx).interrupt_callback = ffi::AVIOInterruptCB {
                callback: Some(interrupted),
                opaque: ptr::from_ref(cancel.flag()).cast_mut().cast(),
            };
            let code = ffi::avformat_open_input(
                &raw mut ctx,
                name.as_ptr(),
                ptr::null(),
                options.as_mut(),
            );
            if code < 0 {
                return Err(fail(code));
            }
            let code = ffi::avformat_find_stream_info(ctx, ptr::null_mut());
            if code < 0 {
                ffi::avformat_close_input(&raw mut ctx);
                return Err(fail(code));
            }
            Ok(Self { ctx, cancel })
        }
    }

    pub(crate) fn context(&self) -> &ffi::AVFormatContext {
        // SAFETY: opened, and closed only on drop
        unsafe { &*self.ctx }
    }

    pub(crate) fn len(&self) -> usize {
        self.context().nb_streams as usize
    }

    pub(crate) fn stream(&self, index: usize) -> &ffi::AVStream {
        assert!(index < self.len());
        // SAFETY: inside the stream table
        unsafe { &**self.context().streams.add(index) }
    }

    pub(crate) fn kind(&self, index: usize) -> ffi::AVMediaType {
        // SAFETY: every stream has parameters
        unsafe { (*self.stream(index).codecpar).codec_type }
    }

    /// Real video streams, as `-map 0:V` counts them: cover art and thumbnails are not video.
    pub(crate) fn video_streams(&self) -> Vec<usize> {
        (0..self.len())
            .filter(|&i| {
                self.kind(i) == ffi::AVMediaType::AVMEDIA_TYPE_VIDEO
                    && self.stream(i).disposition & ffi::AV_DISPOSITION_ATTACHED_PIC == 0
            })
            .collect()
    }

    pub(crate) fn streams_of(&self, kind: ffi::AVMediaType) -> Vec<usize> {
        (0..self.len()).filter(|&i| self.kind(i) == kind).collect()
    }

    pub(crate) fn audio_streams(&self) -> Vec<usize> {
        self.streams_of(ffi::AVMediaType::AVMEDIA_TYPE_AUDIO)
    }

    /// The shape of a stream's pixels, the container's word before the video's own. `0/1` when unknown.
    pub(crate) fn pixel_shape(&self, index: usize) -> ffi::AVRational {
        // SAFETY: an opened input and one of its streams; neither is changed
        unsafe {
            ffi::av_guess_sample_aspect_ratio(
                self.ctx,
                ptr::from_ref(self.stream(index)).cast_mut(),
                ptr::null_mut(),
            )
        }
    }

    /// Where the file's own clock starts, in microseconds. Times everywhere else count from here.
    pub(crate) fn start_time(&self) -> i64 {
        match self.context().start_time {
            ffi::AV_NOPTS_VALUE => 0,
            t => t,
        }
    }

    /// Go to the keyframe at or before `at` seconds, as `ffmpeg -ss` before `-i` does. Frames before `at` still
    /// come out and have to be dropped. A file that cannot seek is left at its beginning, which gives the same
    /// result, only slower.
    pub(crate) fn seek(&mut self, at: f64) {
        if at <= 0.0 {
            return;
        }
        let mut target =
            ((at * f64::from(ffi::AV_TIME_BASE)).round() as i64).saturating_add(self.start_time());
        let context = self.context();
        // SAFETY: an opened input has a format
        let by_pts = unsafe { (*context.iformat).flags } & ffi::AVFMT_SEEK_TO_PTS as c_int != 0;
        // SAFETY: every stream has parameters
        let reordered =
            (0..self.len()).any(|i| unsafe { (*self.stream(i).codecpar).video_delay } != 0);
        if !by_pts && reordered {
            // the demuxer seeks by decoding time, which runs ahead of showing time
            target -= 3 * i64::from(ffi::AV_TIME_BASE) / 23;
        }
        // SAFETY: an opened input
        unsafe { ffi::avformat_seek_file(self.ctx, -1, i64::MIN, target, target, 0) };
    }

    /// The next packet of any stream; `false` at the end of the file.
    pub(crate) fn read(&mut self, packet: &mut Packet) -> Result<bool> {
        loop {
            if self.cancel.is_cancelled() {
                return Err(Error::Cancelled);
            }
            // SAFETY: an opened input and our own packet
            let code = unsafe {
                ffi::av_packet_unref(packet.as_ptr());
                ffi::av_read_frame(self.ctx, packet.as_ptr())
            };
            if code >= 0 {
                return Ok(true);
            }
            if code == ffi::AVERROR_EOF {
                return Ok(false);
            }
            if again(code) {
                std::thread::sleep(std::time::Duration::from_millis(5));
                continue;
            }
            if self.cancel.is_cancelled() {
                return Err(Error::Cancelled);
            }
            return Err(Error::Ffmpeg(format!(
                "Error during demuxing: {}",
                error_text(code)
            )));
        }
    }

    /// Don't read what nobody wants.
    pub(crate) fn keep_only(&mut self, wanted: &[usize]) {
        for i in 0..self.len() {
            let discard = if wanted.contains(&i) {
                ffi::AVDiscard::AVDISCARD_DEFAULT
            } else {
                ffi::AVDiscard::AVDISCARD_ALL
            };
            // SAFETY: inside the stream table
            unsafe { (**self.context().streams.add(i)).discard = discard };
        }
    }
}

impl Drop for Input {
    fn drop(&mut self) {
        // SAFETY: closed once
        unsafe { ffi::avformat_close_input(&raw mut self.ctx) }
    }
}
