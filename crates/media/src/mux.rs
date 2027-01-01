//! Writing the output file, and opening the encoders that feed it.

use std::ffi::{c_int, c_uint, c_void};
use std::path::Path;
use std::ptr;

use ffmpeg_next::ffi;

use crate::ff::{self, CodecContext, Dict, MICROS, Packet, rescale};
use crate::job::EncoderSettings;
use crate::{Error, Result};

pub(crate) fn find_encoder(name: &str) -> Result<*const ffi::AVCodec> {
    crate::init();
    let text = ff::cstring(name)?;
    // SAFETY: looking up an encoder by name
    let codec = unsafe { ffi::avcodec_find_encoder_by_name(text.as_ptr()) };
    if codec.is_null() {
        return Err(Error::Ffmpeg(format!("Unknown encoder '{name}'")));
    }
    Ok(codec)
}

/// The list an encoder gives of what it takes; empty means anything.
///
/// # Safety
/// `codec` is an encoder, and `T` is the type FFmpeg lists for `config`.
unsafe fn supported<'a, T>(codec: *const ffi::AVCodec, config: ffi::AVCodecConfig) -> &'a [T] {
    let mut list: *const c_void = ptr::null();
    let mut count: c_int = 0;
    // SAFETY: the list is static data of the encoder
    let code = unsafe {
        ffi::avcodec_get_supported_config(
            ptr::null(),
            codec,
            config,
            0,
            &raw mut list,
            &raw mut count,
        )
    };
    if code < 0 || list.is_null() {
        return &[];
    }
    // SAFETY: as said by the caller
    unsafe { std::slice::from_raw_parts(list.cast::<T>(), count.max(0) as usize) }
}

/// The options of the `aformat` filter that makes sound the encoder can take.
pub(crate) fn audio_format(codec: *const ffi::AVCodec) -> Vec<(&'static str, String)> {
    let mut options = Vec::new();
    // SAFETY: the types are the ones documented for each list
    let (formats, rates, layouts) = unsafe {
        (
            supported::<ffi::AVSampleFormat>(
                codec,
                ffi::AVCodecConfig::AV_CODEC_CONFIG_SAMPLE_FORMAT,
            ),
            supported::<c_int>(codec, ffi::AVCodecConfig::AV_CODEC_CONFIG_SAMPLE_RATE),
            supported::<ffi::AVChannelLayout>(
                codec,
                ffi::AVCodecConfig::AV_CODEC_CONFIG_CHANNEL_LAYOUT,
            ),
        )
    };
    if !formats.is_empty() {
        let names: Vec<String> = formats
            .iter()
            // SAFETY: a known sample format has a static name
            .filter_map(|&f| unsafe { ff::string(ffi::av_get_sample_fmt_name(f)) })
            .collect();
        options.push(("sample_fmts", names.join("|")));
    }
    if !rates.is_empty() {
        let rates: Vec<String> = rates.iter().map(ToString::to_string).collect();
        options.push(("sample_rates", rates.join("|")));
    }
    // SAFETY: an encoder has a name
    let name = unsafe { ff::string((*codec).name) };
    if !layouts.is_empty() {
        let names: Vec<String> = layouts.iter().map(crate::graph::describe_layout).collect();
        options.push(("channel_layouts", names.join("|")));
    } else if name.as_deref() == Some("libopus") {
        // libopus lists nothing, yet refuses any other arrangement, such as a film's "5.1(side)"
        options.push((
            "channel_layouts",
            "mono|stereo|3.0|quad|5.0|5.1|6.1|7.1".to_string(),
        ));
    }
    options
}

/// Set the options and open. `context` already has its picture or sound properties.
pub(crate) fn open_encoder(
    context: &mut CodecContext,
    codec: *const ffi::AVCodec,
    settings: &EncoderSettings,
    global_header: bool,
) -> Result<()> {
    let name = &settings.name;
    let mut options = Dict::new();
    for (key, value) in &settings.options {
        match key.as_str() {
            "q" => {
                let q: f64 = value
                    .parse()
                    .map_err(|_| Error::Ffmpeg(format!("not a quality: {value}")))?;
                context.flags |= ffi::AV_CODEC_FLAG_QSCALE as c_int;
                context.global_quality = (q * f64::from(ffi::FF_QP2LAMBDA)).round() as c_int;
            }
            "tag" => {
                let bytes: [u8; 4] = value
                    .as_bytes()
                    .try_into()
                    .map_err(|_| Error::Ffmpeg(format!("not a codec tag: {value}")))?;
                context.codec_tag = u32::from_le_bytes(bytes) as c_uint;
            }
            _ => options.set(key, value)?,
        }
    }
    if global_header {
        context.flags |= ffi::AV_CODEC_FLAG_GLOBAL_HEADER as c_int;
    }
    context.thread_count = 0;
    // SAFETY: the context was allocated for this codec
    let code = unsafe { ffi::avcodec_open2(context.as_ptr(), codec, options.as_mut()) };
    ff::check(code, &format!("Error while opening encoder {name}"))?;
    for unused in options.keys() {
        eprintln!("Codec AVOption {unused} has not been used by encoder {name}.");
    }
    Ok(())
}

pub(crate) struct Muxer {
    context: *mut ffi::AVFormatContext,
    /// Each stream's last decoding time, to keep them rising.
    last_dts: Vec<Option<i64>>,
    /// How far into the output the written packets reach, microseconds.
    pub(crate) written: i64,
}

impl Drop for Muxer {
    fn drop(&mut self) {
        // SAFETY: closed and freed once; `pb` is null when it never opened or was closed
        unsafe {
            if !self.context.is_null() {
                if (*(*self.context).oformat).flags & ffi::AVFMT_NOFILE as c_int == 0 {
                    ffi::avio_closep(&raw mut (*self.context).pb);
                }
                ffi::avformat_free_context(self.context);
            }
        }
    }
}

impl Muxer {
    pub(crate) fn new(format: &str, path: &Path) -> Result<Self> {
        crate::init();
        let format_c = ff::cstring(format)?;
        let url = ff::url(path)?;
        let mut context = ptr::null_mut();
        // SAFETY: terminated strings; the context is freed in Drop
        let code = unsafe {
            ffi::avformat_alloc_output_context2(
                &raw mut context,
                ptr::null(),
                format_c.as_ptr(),
                url.as_ptr(),
            )
        };
        ff::check(code, &format!("Error opening output format {format}"))?;
        Ok(Self {
            context,
            last_dts: Vec::new(),
            written: 0,
        })
    }

    fn get(&self) -> &ffi::AVFormatContext {
        // SAFETY: allocated in `new`
        unsafe { &*self.context }
    }

    fn flags(&self) -> c_int {
        // SAFETY: an output context has a format
        unsafe { (*self.get().oformat).flags }
    }

    pub(crate) fn wants_global_header(&self) -> bool {
        self.flags() & ffi::AVFMT_GLOBALHEADER as c_int != 0
    }

    /// The container keeps one frame rate, so frames are dropped or repeated to fit it.
    pub(crate) fn constant_rate(&self) -> bool {
        self.flags() & ffi::AVFMT_VARIABLE_FPS as c_int == 0
    }

    /// Add a stream for what `encoder` makes; gives its index.
    pub(crate) fn add_stream(&mut self, encoder: &CodecContext) -> Result<usize> {
        // SAFETY: the stream belongs to the context
        unsafe {
            let stream = ffi::avformat_new_stream(self.context, ptr::null());
            if stream.is_null() {
                return Err(Error::Ffmpeg("out of memory".into()));
            }
            ff::check(
                ffi::avcodec_parameters_from_context((*stream).codecpar, encoder.as_ptr()),
                "Error describing an output stream",
            )?;
            (*stream).time_base = encoder.time_base;
            (*stream).sample_aspect_ratio = encoder.sample_aspect_ratio;
            if ff::valid(encoder.framerate) {
                (*stream).avg_frame_rate = encoder.framerate;
            }
            self.last_dts.push(None);
            Ok((*stream).index as usize)
        }
    }

    /// Carry over a source stream's tags (language, title) and whether it is a default.
    pub(crate) fn describe_stream(&mut self, index: usize, source: &ffi::AVStream) {
        // SAFETY: `index` came from `add_stream`
        unsafe {
            let stream = *self.get().streams.add(index);
            ffi::av_dict_copy(&raw mut (*stream).metadata, source.metadata, 0);
            for key in [c"encoder", c"rotate"] {
                ffi::av_dict_set(&raw mut (*stream).metadata, key.as_ptr(), ptr::null(), 0);
            }
            (*stream).disposition = source.disposition;
        }
    }

    /// Copy the file's tags (title, artist, date, ...).
    pub(crate) fn copy_metadata(&mut self, source: *const ffi::AVDictionary) {
        // SAFETY: our context's dictionary
        unsafe {
            ffi::av_dict_copy(
                &raw mut (*self.context).metadata,
                source,
                ffi::AV_DICT_DONT_OVERWRITE as c_int,
            );
        }
    }

    pub(crate) fn add_chapter(
        &mut self,
        (start, end): (i64, i64),
        time_base: ffi::AVRational,
        tags: *const ffi::AVDictionary,
    ) -> Result<()> {
        // SAFETY: the chapter and the table are allocated as avformat_free_context frees them
        unsafe {
            let count = (*self.context).nb_chapters as usize;
            let table = ffi::av_realloc_array(
                (*self.context).chapters.cast(),
                count + 1,
                size_of::<*mut ffi::AVChapter>(),
            )
            .cast::<*mut ffi::AVChapter>();
            if table.is_null() {
                return Err(Error::Ffmpeg("out of memory".into()));
            }
            (*self.context).chapters = table;
            let chapter = ffi::av_mallocz(size_of::<ffi::AVChapter>()).cast::<ffi::AVChapter>();
            if chapter.is_null() {
                return Err(Error::Ffmpeg("out of memory".into()));
            }
            (*chapter).id = count as i64;
            (*chapter).time_base = time_base;
            (*chapter).start = start;
            (*chapter).end = end;
            ffi::av_dict_copy(&raw mut (*chapter).metadata, tags, 0);
            *table.add(count) = chapter;
            (*self.context).nb_chapters = (count + 1) as c_uint;
        }
        Ok(())
    }

    /// Open the file and write its header.
    pub(crate) fn start(&mut self, path: &Path, options: &mut Dict) -> Result<()> {
        let url = ff::url(path)?;
        // SAFETY: our context; `pb` is closed in Drop
        unsafe {
            if self.flags() & ffi::AVFMT_NOFILE as c_int == 0 {
                let code = ffi::avio_open2(
                    &raw mut (*self.context).pb,
                    url.as_ptr(),
                    ffi::AVIO_FLAG_WRITE as c_int,
                    ptr::null(),
                    ptr::null_mut(),
                );
                ff::check(
                    code,
                    &format!("Error opening output file {}", path.display()),
                )?;
            }
            ff::check(
                ffi::avformat_write_header(self.context, options.as_mut()),
                "Could not write header (incorrect codec parameters ?)",
            )?;
        }
        Ok(())
    }

    /// Write a packet of stream `index`, whose times are in `time_base`.
    pub(crate) fn write(
        &mut self,
        packet: &mut Packet,
        index: usize,
        time_base: ffi::AVRational,
    ) -> Result<()> {
        let strict = self.flags() & ffi::AVFMT_TS_NONSTRICT as c_int == 0;
        // SAFETY: `index` came from `add_stream`
        let stream_base = unsafe { (**self.get().streams.add(index)).time_base };
        // SAFETY: our packet
        unsafe { ffi::av_packet_rescale_ts(packet.as_ptr(), time_base, stream_base) };
        packet.stream_index = index as c_int;
        packet.pos = -1;
        // two times that round to the same tick of a coarser container clock
        if packet.dts != ffi::AV_NOPTS_VALUE {
            if let Some(last) = self.last_dts[index] {
                let least = last + i64::from(strict);
                if packet.dts < least {
                    packet.dts = least;
                    if packet.pts != ffi::AV_NOPTS_VALUE {
                        packet.pts = packet.pts.max(least);
                    }
                }
            }
            self.last_dts[index] = Some(packet.dts);
        }
        if packet.pts != ffi::AV_NOPTS_VALUE {
            let until = rescale(packet.pts + packet.duration.max(0), stream_base, MICROS);
            self.written = self.written.max(until);
        }
        // SAFETY: the muxer takes the packet's data
        let code = unsafe { ffi::av_interleaved_write_frame(self.context, packet.as_ptr()) };
        ff::check(code, "Error writing to the output file")?;
        Ok(())
    }

    /// A stream copied as it is, for building test files.
    #[cfg(test)]
    pub(crate) fn add_copy(
        &mut self,
        source: *const ffi::AVCodecParameters,
        time_base: ffi::AVRational,
    ) -> Result<*mut ffi::AVStream> {
        // SAFETY: the stream belongs to the context
        unsafe {
            let stream = ffi::avformat_new_stream(self.context, ptr::null());
            if stream.is_null() {
                return Err(Error::Ffmpeg("out of memory".into()));
            }
            ff::check(
                ffi::avcodec_parameters_copy((*stream).codecpar, source),
                "Error copying a stream",
            )?;
            (*(*stream).codecpar).codec_tag = 0;
            (*stream).time_base = time_base;
            self.last_dts.push(None);
            Ok(stream)
        }
    }

    pub(crate) fn finish(self) -> Result<()> {
        // SAFETY: the header was written
        unsafe {
            ff::check(
                ffi::av_write_trailer(self.context),
                "Error writing the trailer",
            )?;
            if self.flags() & ffi::AVFMT_NOFILE as c_int == 0 {
                let pb = (*self.context).pb;
                let failed = if pb.is_null() { 0 } else { (*pb).error };
                ff::check(failed, "Error writing to the output file")?;
                ff::check(
                    ffi::avio_closep(&raw mut (*self.context).pb),
                    "Error closing the output file",
                )?;
            }
        }
        Ok(())
    }
}
