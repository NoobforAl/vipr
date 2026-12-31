//! Demux, decode, filter, encode, mux: what the ffmpeg program does for one export.

use std::collections::VecDeque;
use std::ffi::{c_int, c_uint};
use std::ptr;

use ffmpeg_next::ffi;

use crate::ff::{
    self, CodecContext, Dict, Frame, Input, MICROS, Packet, rational, rescale, seconds,
};
use crate::graph::{self, Graph, Kind, Pad, Pull, Shape};
use crate::job::{AudioTracks, EncoderSettings, Export, Filters, SubtitleTrack};
use crate::mux::{self, Muxer};
use crate::source::{Event, Source};
use crate::{Cancel, Error, Result};

/// How many frames to read ahead while looking for every input's first one.
const PEEK_LIMIT: usize = 128;

/// A decoded stream feeding one graph input.
struct Feed {
    file: usize,
    stream: usize,
    filter: *mut ffi::AVFilterContext,
    shape: Shape,
    time_base: ffi::AVRational,
    end: Option<i64>,
    closed: bool,
    convert: Converter,
}

/// Brings frames that changed part-way back to what the graph was set up for.
struct Converter {
    scale: *mut ffi::SwsContext,
    /// With the input it was made for.
    resample: Option<(c_int, c_int, String, *mut ffi::SwrContext)>,
}

impl Drop for Converter {
    fn drop(&mut self) {
        // SAFETY: each freed once; null is allowed
        unsafe {
            ffi::sws_freeContext(self.scale);
            if let Some((.., mut context)) = self.resample.take() {
                ffi::swr_free(&mut context);
            }
        }
    }
}

impl Converter {
    fn new() -> Self {
        Self {
            scale: ptr::null_mut(),
            resample: None,
        }
    }

    fn convert(&mut self, frame: &Frame, shape: &Shape) -> Result<Frame> {
        let mut out = Frame::new();
        // SAFETY: both frames are ours; FFmpeg allocates the new one's buffers
        unsafe {
            match shape {
                Shape::Video {
                    width,
                    height,
                    format,
                    ..
                } => {
                    ffi::av_frame_copy_props(out.as_ptr(), frame.as_ptr());
                    out.width = *width;
                    out.height = *height;
                    out.format = *format;
                    if self.scale.is_null() {
                        self.scale = ffi::sws_alloc_context();
                    }
                    ff::check(
                        ffi::sws_scale_frame(self.scale, out.as_ptr(), frame.as_ptr()),
                        "Error converting a changed picture",
                    )?;
                    out.time_base = frame.time_base;
                }
                Shape::Audio {
                    rate,
                    format,
                    layout,
                } => {
                    let input = (
                        frame.sample_rate,
                        frame.format,
                        graph::describe_layout(&frame.ch_layout),
                    );
                    if self
                        .resample
                        .as_ref()
                        .is_none_or(|r| (r.0, r.1, &r.2) != (input.0, input.1, &input.2))
                    {
                        if let Some((.., mut old)) = self.resample.take() {
                            ffi::swr_free(&mut old);
                        }
                        self.resample = Some((input.0, input.1, input.2, ffi::swr_alloc()));
                    }
                    let context = self.resample.as_ref().map_or(ptr::null_mut(), |r| r.3);
                    out.sample_rate = *rate;
                    out.format = *format;
                    let layout = ff::cstring(layout)?;
                    ffi::av_channel_layout_from_string(&mut out.ch_layout, layout.as_ptr());
                    ff::check(
                        ffi::swr_convert_frame(context, out.as_ptr(), frame.as_ptr()),
                        "Error converting changed sound",
                    )?;
                    let time_base = rational(1, *rate);
                    out.pts = rescale(frame.pts, frame.time_base, time_base);
                    out.duration = i64::from(out.nb_samples);
                    out.time_base = time_base;
                }
            }
        }
        Ok(out)
    }
}

impl Feed {
    fn push(&mut self, graph: &mut Graph, frame: &Frame) -> Result<()> {
        let converted;
        let mut frame = frame;
        if !self.shape.matches(frame) {
            converted = self.convert.convert(frame, &self.shape)?;
            frame = &converted;
            if matches!(self.shape, Shape::Audio { .. }) && frame.nb_samples == 0 {
                return Ok(());
            }
        }
        let pts = rescale(frame.pts, frame.time_base, self.time_base);
        self.end = Some(pts + rescale(frame.duration.max(0), frame.time_base, self.time_base));
        if pts == frame.pts {
            return graph.push(self.filter, frame);
        }
        // a reference of its own, so a frame shared with other inputs keeps its times
        let mut own = frame.share()?;
        own.pts = pts;
        graph.push(self.filter, &own)
    }

    fn close(&mut self, graph: &mut Graph) {
        if !self.closed {
            self.closed = true;
            graph.close(self.filter, self.end);
        }
    }
}

struct VideoOutput {
    /// Frames are dropped or repeated to keep this rate.
    constant: bool,
    /// The next frame's place, constant rate; the least allowed time, variable rate.
    next: Option<i64>,
    previous: Option<Frame>,
}

struct Output {
    sink: *mut ffi::AVFilterContext,
    encoder: CodecContext,
    index: usize,
    /// The time base of the frames the sink gives.
    time_base: ffi::AVRational,
    video: Option<VideoOutput>,
    packets: u64,
    done: bool,
}

impl Output {
    /// Take one filtered frame: fit it to the output's timing and encode it.
    fn frame(&mut self, mut frame: Frame, muxer: &mut Muxer) -> Result<()> {
        let time_base = self.encoder.time_base;
        if frame.pts != ffi::AV_NOPTS_VALUE {
            frame.pts = rescale(frame.pts, self.time_base, time_base);
        }
        frame.duration = rescale(frame.duration, self.time_base, time_base);
        frame.time_base = time_base;
        let Some(video) = &mut self.video else {
            return self.encode(Some(&frame), muxer);
        };
        frame.pict_type = ffi::AVPictureType::AV_PICTURE_TYPE_NONE;
        frame.quality = self.encoder.global_quality;
        if frame.pts == ffi::AV_NOPTS_VALUE {
            frame.pts = video.next.unwrap_or(0);
        }
        if !video.constant {
            if video.next.is_some_and(|least| frame.pts < least) {
                return Ok(());
            }
            video.next = Some(frame.pts + 1);
            return self.encode(Some(&frame), muxer);
        }
        frame.duration = 1;
        let slot = frame.pts;
        let mut gap = None;
        if let Some(next) = video.next {
            if slot < next {
                return Ok(());
            }
            // a jump of more than an hour's frames is left as a gap
            if slot - next < i64::from(time_base.den / time_base.num.max(1)) * 3600 {
                gap = video.previous.take().map(|previous| (previous, next));
            }
        }
        video.next = Some(slot + 1);
        if let Some((mut previous, mut at)) = gap {
            while at < slot {
                previous.pts = at;
                self.encode(Some(&previous), muxer)?;
                at += 1;
            }
        }
        self.encode(Some(&frame), muxer)?;
        if let Some(video) = &mut self.video {
            video.previous = Some(frame);
        }
        Ok(())
    }

    /// Send a frame (`None` flushes) and write what the encoder has ready.
    fn encode(&mut self, frame: Option<&Frame>, muxer: &mut Muxer) -> Result<()> {
        let name = if self.video.is_some() {
            "video"
        } else {
            "audio"
        };
        // SAFETY: an opened encoder and a frame that matches it
        let code = unsafe {
            ffi::avcodec_send_frame(
                self.encoder.as_ptr(),
                frame.map_or(ptr::null(), |f| f.as_ptr().cast_const()),
            )
        };
        if code != ffi::AVERROR_EOF {
            ff::check(code, &format!("Error encoding {name}"))?;
        }
        let mut packet = Packet::new();
        loop {
            // SAFETY: an opened encoder and our own packet
            let code =
                unsafe { ffi::avcodec_receive_packet(self.encoder.as_ptr(), packet.as_ptr()) };
            if ff::again(code) || code == ffi::AVERROR_EOF {
                return Ok(());
            }
            ff::check(code, &format!("Error encoding {name}"))?;
            if self.video.is_some() && packet.duration == 0 && self.encoder.framerate.num > 0 {
                let rate = self.encoder.framerate;
                packet.duration =
                    rescale(1, rational(rate.den, rate.num), self.encoder.time_base).max(1);
            }
            self.packets += 1;
            muxer.write(&mut packet, self.index, self.encoder.time_base)?;
        }
    }
}

/// An output of the graph, before its encoder exists.
struct Sink {
    kind: Kind,
    filter: *mut ffi::AVFilterContext,
    /// For a stream mapped straight from a file: `(file, stream)`, whose tags it keeps.
    from: Option<(usize, usize)>,
}

/// `0:v:0` → file 0, video, 0.
fn parse_label(label: &str) -> Option<(usize, Kind, usize)> {
    let mut parts = label.split(':');
    let file = parts.next()?.parse().ok()?;
    let kind = match parts.next()? {
        "v" | "V" => Kind::Video,
        "a" => Kind::Audio,
        _ => return None,
    };
    let index = match parts.next() {
        Some(n) => n.parse().ok()?,
        None => 0,
    };
    parts.next().is_none().then_some((file, kind, index))
}

fn streams(input: &Input, kind: Kind) -> Vec<usize> {
    match kind {
        Kind::Video => input.video_streams(),
        Kind::Audio => input.audio_streams(),
    }
}

fn no_match(label: &str) -> Error {
    Error::Ffmpeg(format!("Stream map '{label}' matches no streams."))
}

fn no_streams() -> Error {
    Error::Ffmpeg("Output file does not contain any stream".into())
}

/// For one recording with pixels that are not square: the size its picture shows at, upright. A joined picture
/// is made of square pixels before anything is drawn on it.
fn shown_size(job: &Export, inputs: &[Input]) -> Option<(c_int, c_int)> {
    if matches!(job.filters, Filters::Complex(_)) {
        return None;
    }
    let input = inputs.first()?;
    let index = *input.video_streams().first()?;
    let stream = input.stream(index);
    // SAFETY: every stream has parameters
    let par = unsafe { &*stream.codecpar };
    let (mut width, mut height, mut shape) = (par.width, par.height, input.pixel_shape(index));
    let turned = graph::stream_matrix(stream).map_or(0.0, |m| graph::clockwise_degrees(&m));
    if (turned % 180.0 - 90.0).abs() < 1.0 {
        (width, height) = (height, width);
        shape = rational(shape.den, shape.num);
    }
    let shown = graph::display_width(width, shape);
    (shown != width).then_some((shown, height))
}

/// The filter graph of a job, as a `-filter_complex` string.
fn description(job: &Export, inputs: &[Input]) -> Result<String> {
    let first = || inputs.first().ok_or_else(|| no_match("0:v:0"));
    let video = job.video.is_some();
    match &job.filters {
        Filters::Complex(graph) => Ok(graph.clone()),
        Filters::Direct {
            video: chain,
            audio,
        } => {
            let input = first()?;
            let mut parts = Vec::new();
            if video {
                if input.video_streams().is_empty() {
                    return Err(no_match("0:v:0"));
                }
                let chain = chain.as_deref().filter(|c| !c.trim().is_empty());
                parts.push(format!("[0:v:0]{}[v]", chain.unwrap_or("null")));
            }
            let tracks = input.audio_streams().len();
            let tracks = match audio {
                AudioTracks::All => tracks,
                AudioTracks::First => {
                    if tracks == 0 && !video {
                        return Err(no_match("0:a:0"));
                    }
                    tracks.min(1)
                }
            };
            parts.extend((0..tracks).map(|k| format!("[0:a:{k}]anull[a{k}]")));
            if parts.is_empty() {
                return Err(no_streams());
            }
            Ok(parts.join(";"))
        }
        Filters::Cuts {
            video: chain,
            parts,
        } => {
            let input = first()?;
            if video && input.video_streams().is_empty() {
                return Err(no_match("0:v:0"));
            }
            let sound = !input.audio_streams().is_empty();
            if !video && !sound {
                return Err(no_match("0:a:0"));
            }
            let chain = video.then(|| {
                chain
                    .as_deref()
                    .filter(|c| !c.trim().is_empty())
                    .unwrap_or("null")
            });
            Ok(engine::cuts::filter_complex(chain, parts, sound))
        }
    }
}

/// Where a time of the recording lands once only `parts` are kept.
fn kept_time(parts: &[(f64, Option<f64>)], time: f64) -> f64 {
    parts
        .iter()
        .map(|&(start, end)| (time.min(end.unwrap_or(f64::INFINITY)) - start).max(0.0))
        .sum()
}

fn copy_chapters(job: &Export, input: &Input, muxer: &mut Muxer) -> Result<()> {
    let context = input.context();
    let origin = input.start_time() as f64 / f64::from(ffi::AV_TIME_BASE);
    for i in 0..context.nb_chapters as usize {
        // SAFETY: inside the chapter table
        let chapter = unsafe { &**context.chapters.add(i) };
        let time_base = chapter.time_base;
        if !ff::valid(time_base) {
            continue;
        }
        let at = |value: i64| seconds(value, time_base) - origin;
        let (mut start, mut end) = (at(chapter.start).max(0.0), at(chapter.end).max(0.0));
        if let Filters::Cuts { parts, .. } = &job.filters {
            (start, end) = (kept_time(parts, start), kept_time(parts, end));
        }
        if end - start < 0.001 {
            continue;
        }
        let ticks =
            |t: f64| (t * f64::from(time_base.den) / f64::from(time_base.num)).round() as i64;
        muxer.add_chapter((ticks(start), ticks(end)), time_base, chapter.metadata)?;
    }
    Ok(())
}

/// The subtitle track, encoded up front: it is small, and its packets go in as the picture reaches them.
struct Subtitles {
    encoder: CodecContext,
    /// Times in microseconds.
    packets: VecDeque<Packet>,
    index: usize,
}

impl Subtitles {
    fn read(track: &SubtitleTrack, global_header: bool, cancel: &Cancel) -> Result<Self> {
        let mut input = Input::open(&track.file, cancel)?;
        let stream = *input
            .streams_of(ffi::AVMediaType::AVMEDIA_TYPE_SUBTITLE)
            .first()
            .ok_or_else(|| no_match("1:s:0"))?;
        input.keep_only(&[stream]);
        let (time_base, codec_id) = {
            let s = input.stream(stream);
            // SAFETY: every stream has parameters
            (s.time_base, unsafe { (*s.codecpar).codec_id })
        };
        // SAFETY: looking up a decoder by id
        let decoder_codec = unsafe { ffi::avcodec_find_decoder(codec_id) };
        if decoder_codec.is_null() {
            return Err(Error::Ffmpeg("Decoder not found for the subtitles".into()));
        }
        let mut decoder = CodecContext::new(decoder_codec)?;
        // SAFETY: a fresh context and the stream's parameters
        unsafe {
            ff::check(
                ffi::avcodec_parameters_to_context(decoder.as_ptr(), input.stream(stream).codecpar),
                "Error setting up the subtitle decoder",
            )?;
            decoder.pkt_timebase = time_base;
            ff::check(
                ffi::avcodec_open2(decoder.as_ptr(), decoder_codec, ptr::null_mut()),
                "Error while opening the subtitle decoder",
            )?;
        }

        let codec = mux::find_encoder(&track.codec)?;
        let mut encoder = CodecContext::new(codec)?;
        // the stream's clock; the packets carry microseconds and are converted when written
        encoder.time_base = rational(1, 1000);
        if !decoder.subtitle_header.is_null() {
            let size = decoder.subtitle_header_size.max(0) as usize;
            // SAFETY: the encoder frees its header with av_free; one spare byte keeps it a string
            unsafe {
                let header = ffi::av_mallocz(size + 1).cast::<u8>();
                if header.is_null() {
                    return Err(Error::Ffmpeg("out of memory".into()));
                }
                ptr::copy_nonoverlapping(decoder.subtitle_header, header, size);
                encoder.subtitle_header = header;
                encoder.subtitle_header_size = size as c_int;
            }
        }
        mux::open_encoder(
            &mut encoder,
            codec,
            &EncoderSettings::new(&track.codec),
            global_header,
        )?;

        // the file's times are the output's times: the app wrote it for this export
        let mut packets = VecDeque::new();
        let mut packet = Packet::new();
        let mut buffer = vec![0u8; 1 << 20];
        while input.read(&mut packet)? {
            if packet.stream_index as usize != stream {
                continue;
            }
            // SAFETY: a zeroed subtitle is an empty one; freed below
            let mut subtitle: ffi::AVSubtitle = unsafe { std::mem::zeroed() };
            let mut got: c_int = 0;
            // SAFETY: an opened subtitle decoder
            let code = unsafe {
                ffi::avcodec_decode_subtitle2(
                    decoder.as_ptr(),
                    &mut subtitle,
                    &mut got,
                    packet.as_ptr(),
                )
            };
            if code < 0 || got == 0 {
                continue;
            }
            let mut start = match subtitle.pts {
                ffi::AV_NOPTS_VALUE => rescale(packet.pts.max(0), time_base, MICROS),
                t => t,
            };
            start += i64::from(subtitle.start_display_time) * 1000;
            let mut length = i64::from(
                subtitle
                    .end_display_time
                    .saturating_sub(subtitle.start_display_time),
            ) * 1000;
            if length <= 0 || subtitle.end_display_time == u32::MAX {
                length = rescale(packet.duration.max(0), time_base, MICROS);
            }
            subtitle.end_display_time = (length / 1000) as c_uint;
            subtitle.start_display_time = 0;
            subtitle.pts = start.max(0);
            // SAFETY: the buffer is as long as said
            let size = unsafe {
                ffi::avcodec_encode_subtitle(
                    encoder.as_ptr(),
                    buffer.as_mut_ptr(),
                    buffer.len() as c_int,
                    &subtitle,
                )
            };
            // SAFETY: filled by the decoder
            unsafe { ffi::avsubtitle_free(&mut subtitle) };
            let size = ff::check(size, "Error encoding subtitles")?;
            let mut out = Packet::new();
            // SAFETY: a new packet of `size` bytes, filled from the buffer
            unsafe {
                ff::check(ffi::av_new_packet(out.as_ptr(), size), "out of memory")?;
                ptr::copy_nonoverlapping(buffer.as_ptr(), out.data, size as usize);
            }
            out.pts = start.max(0);
            out.dts = out.pts;
            out.duration = length;
            packets.push_back(out);
        }
        Ok(Self {
            encoder,
            packets,
            index: 0,
        })
    }

    /// Write the subtitles that start before `until` microseconds.
    fn write(&mut self, until: i64, muxer: &mut Muxer) -> Result<()> {
        while self.packets.front().is_some_and(|p| p.pts <= until) {
            if let Some(mut packet) = self.packets.pop_front() {
                let written = muxer.written;
                muxer.write(&mut packet, self.index, MICROS)?;
                // a last subtitle that stays up doesn't make the progress jump
                muxer.written = written;
            }
        }
        Ok(())
    }
}

/// Read ahead until every stream that feeds the graph has shown a frame, so the graph is set up for what
/// really comes. Gives each such stream's first frame (shared with what will be fed).
fn first_frames(sources: &mut [Source], wanted: &[(usize, usize)]) -> Result<Vec<Option<Frame>>> {
    let mut first: Vec<Option<Frame>> = wanted.iter().map(|_| None).collect();
    for (file, source) in sources.iter_mut().enumerate() {
        let mut held = VecDeque::new();
        let mut open: Vec<usize> = wanted.iter().filter(|w| w.0 == file).map(|w| w.1).collect();
        while !open.is_empty() && held.len() < PEEK_LIMIT {
            let Some(event) = source.next()? else { break };
            match &event {
                Event::Frame(stream, frame) => {
                    if open.contains(stream) {
                        open.retain(|s| s != stream);
                        for (slot, w) in first.iter_mut().zip(wanted) {
                            if *w == (file, *stream) {
                                *slot = Some(frame.share()?);
                            }
                        }
                    }
                }
                Event::End(stream) => open.retain(|s| s != stream),
            }
            held.push_back(event);
        }
        source.give_back(held);
    }
    Ok(first)
}

pub(crate) fn export(job: &Export, cancel: &Cancel, progress: &mut dyn FnMut(f64)) -> Result<()> {
    let inputs = job
        .inputs
        .iter()
        .map(|path| Input::open(path, cancel))
        .collect::<Result<Vec<_>>>()?;
    let desc = description(job, &inputs)?;
    let shown = shown_size(job, &inputs);

    // the graph, and which streams its open inputs ask for
    let mut graph = Graph::new()?;
    let (pads_in, pads_out) = graph.parse_for(&desc, shown)?;
    let mut asked = Vec::new();
    for pad in pads_in {
        let label = pad.label.clone().unwrap_or_default();
        let (file, kind, n) = parse_label(&label).ok_or_else(|| no_match(&label))?;
        let stream = inputs
            .get(file)
            .and_then(|input| streams(input, kind).get(n).copied())
            .ok_or_else(|| no_match(&label))?;
        asked.push((file, stream, kind, pad));
    }

    let mut sources = Vec::new();
    for (file, input) in inputs.into_iter().enumerate() {
        let mut wanted: Vec<usize> = asked.iter().filter(|a| a.0 == file).map(|a| a.1).collect();
        wanted.sort_unstable();
        wanted.dedup();
        let origin = -input.start_time();
        sources.push(Source::new(input, &wanted, origin, cancel)?);
    }

    // set up each graph input for its stream's first frame
    let wanted: Vec<(usize, usize)> = asked.iter().map(|a| (a.0, a.1)).collect();
    let first = first_frames(&mut sources, &wanted)?;
    let mut feeds = Vec::new();
    // pictures that only start after their file does, where the graph restarts the clock of each part
    let restarts = !matches!(job.filters, Filters::Direct { .. });
    let mut late = Vec::new();
    let mut colors = None;
    let mut input_rate = None;
    for ((file, stream, kind, pad), first) in asked.into_iter().zip(first) {
        let input = &sources[file].input;
        let info = input.stream(stream);
        // SAFETY: an opened input and one of its streams
        let rate = unsafe {
            ffi::av_guess_frame_rate(
                ptr::from_ref(input.context()).cast_mut(),
                ptr::from_ref(info).cast_mut(),
                ptr::null_mut(),
            )
        };
        let (shape, time_base) = match &first {
            Some(frame) => (Shape::of(frame, kind, rate), frame.time_base),
            None => {
                let shape = Shape::of_stream(info, kind)?;
                let time_base = match &shape {
                    Shape::Audio { rate, .. } => rational(1, *rate),
                    Shape::Video { .. } => info.time_base,
                };
                (shape, time_base)
            }
        };
        let before = match kind {
            Kind::Video => {
                if ff::valid(rate) {
                    input_rate.get_or_insert(rate);
                }
                if let Some(f) = &first {
                    colors.get_or_insert((f.color_primaries, f.color_trc, f.chroma_location));
                }
                // only a joined picture needs square pixels, to fit recordings of different shapes into one. One
                // recording keeps its stored size and pixel shape.
                let mut before = if matches!(job.filters, Filters::Complex(_)) {
                    graph::square_pixels(&shape)
                } else {
                    Vec::new()
                };
                before.extend(graph::rotation(match &first {
                    Some(f) => graph::matrix(f, info),
                    None => graph::stream_matrix(info),
                }));
                before
            }
            // silence for a gap before the first sample, or in the middle: the sound stays at its time also
            // where the clock restarts, and in files and players that keep no times
            Kind::Audio => vec![(
                "aresample",
                vec![("async", "1".to_string()), ("first_pts", "0".to_string())],
            )],
        };
        let filter = graph.source(&shape, time_base)?;
        let last = graph.chain(filter, &before)?;
        graph.link(last, 0, pad.filter, pad.pad)?;
        feeds.push(Feed {
            file,
            stream,
            filter,
            shape,
            time_base,
            end: None,
            closed: false,
            convert: Converter::new(),
        });
        if let Some(first) = first
            && kind == Kind::Video
            && restarts
            && first.pts >= first.duration.max(1)
        {
            late.push((feeds.len() - 1, first));
        }
    }

    // the outputs, converted to what the encoders take
    let sinks = connect_outputs(job, &mut graph, pads_out, sources.first().map(|s| &s.input))?;
    graph.configure()?;
    // the first picture stands in for the gap before it
    for (feed, mut picture) in late {
        graph::drop_matrix(&mut picture);
        let (step, end) = (picture.duration.max(1), picture.pts);
        // a broken clock is not worth that many pictures
        if end / step > 100_000 {
            continue;
        }
        for at in 0..(end + step - 1) / step {
            picture.pts = at * step;
            graph.push(feeds[feed].filter, &picture)?;
        }
    }

    let mut muxer = Muxer::new(&job.format, &job.output)?;
    let global_header = muxer.wants_global_header();
    let mp4_family = matches!(job.format.as_str(), "mp4" | "mov" | "ipod");
    let mut outputs = Vec::new();
    for sink in &sinks {
        let filter = sink.filter;
        let settings = match sink.kind {
            Kind::Video => job.video.as_ref().ok_or_else(|| no_match("[v]"))?,
            Kind::Audio => &job.audio,
        };
        let codec = mux::find_encoder(&settings.name)?;
        let mut encoder = CodecContext::new(codec)?;
        // SAFETY: a configured sink
        let time_base = unsafe { ffi::av_buffersink_get_time_base(filter) };
        let video = match sink.kind {
            Kind::Video => {
                // SAFETY: a configured video sink
                let rate = unsafe {
                    encoder.width = ffi::av_buffersink_get_w(filter);
                    encoder.height = ffi::av_buffersink_get_h(filter);
                    encoder.pix_fmt = graph::pixel_format(ffi::av_buffersink_get_format(filter));
                    encoder.sample_aspect_ratio =
                        ffi::av_buffersink_get_sample_aspect_ratio(filter);
                    encoder.colorspace = ffi::av_buffersink_get_colorspace(filter);
                    encoder.color_range = ffi::av_buffersink_get_color_range(filter);
                    ffi::av_buffersink_get_frame_rate(filter)
                };
                if let Some((primaries, trc, chroma)) = colors {
                    encoder.color_primaries = primaries;
                    encoder.color_trc = trc;
                    encoder.chroma_sample_location = chroma;
                }
                // joining loses the rate; the recordings' own is the one meant
                let rate = Some(rate)
                    .filter(|r| ff::valid(*r))
                    .or(input_rate)
                    .unwrap_or(rational(25, 1));
                let constant = muxer.constant_rate();
                encoder.framerate = rate;
                encoder.time_base = if constant {
                    rational(rate.den, rate.num)
                } else {
                    time_base
                };
                Some(VideoOutput {
                    constant,
                    next: None,
                    previous: None,
                })
            }
            Kind::Audio => {
                // SAFETY: a configured audio sink
                unsafe {
                    encoder.sample_fmt =
                        graph::sample_format(ffi::av_buffersink_get_format(filter));
                    encoder.sample_rate = ffi::av_buffersink_get_sample_rate(filter);
                    ff::check(
                        ffi::av_buffersink_get_ch_layout(filter, &mut encoder.ch_layout),
                        "Error reading the channel layout",
                    )?;
                }
                encoder.time_base = rational(1, encoder.sample_rate);
                None
            }
        };
        let mut settings = settings.clone();
        // what Apple players need to show H.265
        // SAFETY: `codec` is an encoder
        if mp4_family
            && unsafe { (*codec).id } == ffi::AVCodecID::AV_CODEC_ID_HEVC
            && !settings.options.iter().any(|(k, _)| k == "tag")
        {
            settings = settings.option("tag", "hvc1");
        }
        mux::open_encoder(&mut encoder, codec, &settings, global_header)?;
        // SAFETY: an opened encoder and a configured sink
        unsafe {
            let variable = (*codec).capabilities & ffi::AV_CODEC_CAP_VARIABLE_FRAME_SIZE as c_int;
            if sink.kind == Kind::Audio && variable == 0 && encoder.frame_size > 0 {
                ffi::av_buffersink_set_frame_size(filter, encoder.frame_size as c_uint);
            }
        }
        let index = muxer.add_stream(&encoder)?;
        if let Some((file, stream)) = sink.from {
            muxer.describe_stream(index, sources[file].input.stream(stream));
        }
        outputs.push(Output {
            sink: filter,
            encoder,
            index,
            time_base,
            video,
            packets: 0,
            done: false,
        });
    }

    let mut subtitles = match &job.subtitles {
        Some(track) => {
            let mut s = Subtitles::read(track, global_header, cancel)?;
            s.index = muxer.add_stream(&s.encoder)?;
            Some(s)
        }
        None => None,
    };

    if let Some(source) = sources.first() {
        muxer.copy_metadata(source.input.context().metadata);
        if job.inputs.len() == 1 {
            copy_chapters(job, &source.input, &mut muxer)?;
        }
    }
    let mut options = Dict::new();
    if matches!(job.format.as_str(), "mp4" | "mov") {
        options.set("movflags", "+faststart")?;
    }
    muxer.start(&job.output, &mut options)?;

    let mut spare = Frame::new();
    loop {
        if cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        for output in outputs.iter_mut().filter(|o| !o.done) {
            loop {
                match graph.pull(output.sink, &mut spare, false)? {
                    Pull::Frame => {
                        let frame = std::mem::replace(&mut spare, Frame::new());
                        output.frame(frame, &mut muxer)?;
                    }
                    Pull::End => {
                        output.encode(None, &mut muxer)?;
                        output.done = true;
                        break;
                    }
                    Pull::Again => break,
                }
            }
        }
        if let Some(subtitles) = &mut subtitles {
            subtitles.write(muxer.written, &mut muxer)?;
        }
        progress(muxer.written as f64 / 1e6);
        if outputs.iter().all(|o| o.done) {
            break;
        }
        if !matches!(graph.request()?, Pull::Again) {
            continue;
        }
        // the graph wants input: give it to the one it asked most for
        let Some(hungry) = feeds
            .iter()
            .enumerate()
            .filter(|(_, f)| !f.closed)
            .max_by_key(|(_, f)| graph.wanted(f.filter))
            .map(|(i, _)| i)
        else {
            return Err(Error::Ffmpeg(
                "the filter graph stopped before it was finished".into(),
            ));
        };
        let file = feeds[hungry].file;
        match sources[file].next()? {
            Some(Event::Frame(stream, mut frame)) => {
                // the graph turns the pixels; the output must not be told to turn them again
                graph::drop_matrix(&mut frame);
                for feed in feeds
                    .iter_mut()
                    .filter(|f| (f.file, f.stream) == (file, stream) && !f.closed)
                {
                    feed.push(&mut graph, &frame)?;
                }
            }
            Some(Event::End(stream)) => feeds
                .iter_mut()
                .filter(|f| (f.file, f.stream) == (file, stream))
                .for_each(|f| f.close(&mut graph)),
            None => feeds
                .iter_mut()
                .filter(|f| f.file == file)
                .for_each(|f| f.close(&mut graph)),
        }
    }

    if let Some(subtitles) = &mut subtitles {
        subtitles.write(i64::MAX, &mut muxer)?;
    }
    let picture = outputs.iter().find(|o| o.video.is_some());
    if picture.map_or_else(
        || outputs.iter().all(|o| o.packets == 0),
        |o| o.packets == 0,
    ) {
        return Err(Error::Ffmpeg(
            "Output file is empty, nothing could be decoded".into(),
        ));
    }
    progress(muxer.written as f64 / 1e6);
    muxer.finish()
}

/// Put a converter and a sink on every output of the graph, the picture first.
fn connect_outputs(
    job: &Export,
    graph: &mut Graph,
    mut pads: Vec<Pad>,
    first: Option<&Input>,
) -> Result<Vec<Sink>> {
    let label = |p: &Pad| p.label.clone().unwrap_or_default();
    // "v" sorts after "a..": put it first, the sound tracks in their order after it
    pads.sort_by_key(|p| {
        let l = label(p);
        (
            !l.starts_with('v'),
            l.trim_start_matches(['a', 'v'])
                .parse::<usize>()
                .unwrap_or(0),
        )
    });
    let mut sinks = Vec::new();
    for pad in pads {
        let name = label(&pad);
        let kind = match name.chars().next() {
            Some('v') => Kind::Video,
            Some('a') => Kind::Audio,
            _ => {
                return Err(Error::Ffmpeg(format!(
                    "the filter graph's output '{name}' is neither [v] nor [a]"
                )));
            }
        };
        let (converter, converted) = match kind {
            Kind::Video => {
                if job.video.is_none() {
                    return Err(no_match("[v]"));
                }
                // encoders of yuv420p refuse odd sizes, so a last column or row goes
                let even = graph.filter(
                    "crop",
                    &[
                        ("w", "trunc(iw/2)*2".to_string()),
                        ("h", "trunc(ih/2)*2".to_string()),
                        ("x", "0".to_string()),
                        ("y", "0".to_string()),
                    ],
                )?;
                let format = graph.filter("format", &[("pix_fmts", "yuv420p".to_string())])?;
                graph.link(even, 0, format, 0)?;
                (even, format)
            }
            Kind::Audio => {
                let codec = mux::find_encoder(&job.audio.name)?;
                let format = graph.filter("aformat", &mux::audio_format(codec))?;
                (format, format)
            }
        };
        graph.link(pad.filter, pad.pad, converter, 0)?;
        let filter = graph.sink(kind)?;
        graph.link(converted, 0, filter, 0)?;
        // without a graph of the caller's, each output is one stream of the recording
        let from = first
            .filter(|_| matches!(job.filters, Filters::Direct { .. }))
            .and_then(|input| {
                let n: usize = name[1..].parse().unwrap_or(0);
                streams(input, kind).get(n).map(|&stream| (0, stream))
            });
        sinks.push(Sink { kind, filter, from });
    }
    if job.video.is_some() && !sinks.iter().any(|s| s.kind == Kind::Video) {
        return Err(no_match("[v]"));
    }
    if sinks.is_empty() {
        return Err(no_streams());
    }
    Ok(sinks)
}
