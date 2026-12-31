//! Demuxing and decoding one input: frames of the wanted streams, with times that count from a chosen origin.

use std::collections::VecDeque;
use std::ffi::c_int;
use std::path::Path;
use std::ptr;

use ffmpeg_next::ffi;

use crate::ff::{self, CodecContext, Frame, Input, MICROS, Packet, rational, rescale};
use crate::{Cancel, Error, Result};

/// A jump this large in a stream that may jump (MPEG-TS, VOB) is closed up, as the ffmpeg program does.
const JUMP_US: i64 = 10_000_000;

pub(crate) enum Event {
    /// A decoded frame of a stream. Its `pts` and `time_base` are set: video in the stream's time base, sound
    /// in samples.
    Frame(usize, Frame),
    /// The stream has no more.
    End(usize),
}

struct Decoder {
    context: CodecContext,
    time_base: ffi::AVRational,
    video: bool,
    /// Where the next frame is expected, in the decoder's own count (no origin applied): the stream's time base
    /// for video, samples for sound.
    next: Option<i64>,
    /// The sample rate `next` counts in.
    rate: c_int,
    /// One frame's length in the stream's time base, when frames don't say.
    step: i64,
    /// The pixel shape the container gives, which goes before the video's own, as `av_guess_sample_aspect_ratio`
    /// has it. `0/x` when it gives none.
    sar: ffi::AVRational,
}

impl Decoder {
    fn open(input: &Input, index: usize) -> Result<Self> {
        let stream = input.stream(index);
        // SAFETY: every stream has parameters
        let par = unsafe { &*stream.codecpar };
        // SAFETY: looking up a decoder by id
        let codec = unsafe { ffi::avcodec_find_decoder(par.codec_id) };
        if codec.is_null() {
            return Err(Error::Ffmpeg(format!(
                "Decoder not found for stream #{index}"
            )));
        }
        let video = par.codec_type == ffi::AVMediaType::AVMEDIA_TYPE_VIDEO;
        let mut context = CodecContext::new(codec)?;
        // SAFETY: a fresh context and the stream's parameters
        unsafe {
            ff::check(
                ffi::avcodec_parameters_to_context(context.as_ptr(), par),
                "Error setting up the decoder",
            )?;
        }
        context.pkt_timebase = stream.time_base;
        if video {
            context.thread_count = 0;
        }
        // SAFETY: context and codec belong together
        unsafe {
            ff::check(
                ffi::avcodec_open2(context.as_ptr(), codec, ptr::null_mut()),
                "Error while opening the decoder",
            )?;
        }
        let rate = stream.avg_frame_rate;
        let step = if ff::valid(rate) {
            rescale(1, rational(rate.den, rate.num), stream.time_base).max(1)
        } else {
            1
        };
        Ok(Self {
            context,
            time_base: stream.time_base,
            video,
            next: None,
            rate: 0,
            step,
            sar: stream.sample_aspect_ratio,
        })
    }

    /// Feed a packet (`None` drains) and collect what comes out. A damaged packet is skipped, as ffmpeg does.
    fn decode(
        &mut self,
        packet: Option<&Packet>,
        index: usize,
        origin: i64,
        out: &mut VecDeque<Event>,
    ) {
        let packet = packet.map_or(ptr::null_mut(), Packet::as_ptr);
        // SAFETY: an opened decoder
        if unsafe { ffi::avcodec_send_packet(self.context.as_ptr(), packet) } < 0 {
            return;
        }
        loop {
            let mut frame = Frame::new();
            // SAFETY: an opened decoder and our own frame
            let code = unsafe { ffi::avcodec_receive_frame(self.context.as_ptr(), frame.as_ptr()) };
            if code < 0 {
                return;
            }
            if self.video {
                self.stamp_video(&mut frame, origin);
            } else if !self.stamp_audio(&mut frame, origin) {
                continue;
            }
            out.push_back(Event::Frame(index, frame));
        }
    }

    fn stamp_video(&mut self, frame: &mut Frame, origin: i64) {
        let pts = match frame.best_effort_timestamp {
            ffi::AV_NOPTS_VALUE => self.next.unwrap_or(0),
            t => t,
        };
        let length = if frame.duration > 0 {
            frame.duration
        } else {
            self.step
        };
        self.next = Some(pts + length);
        frame.duration = length;
        frame.pts = pts + rescale(origin, MICROS, self.time_base);
        frame.time_base = self.time_base;
        if self.sar.num > 0 && self.sar.den > 0 {
            frame.sample_aspect_ratio = self.sar;
        }
    }

    /// Times of sound are counted in samples, so a container that rounds to milliseconds adds no jitter.
    fn stamp_audio(&mut self, frame: &mut Frame, origin: i64) -> bool {
        if frame.sample_rate <= 0 || frame.nb_samples <= 0 {
            return false;
        }
        if frame.ch_layout.order == ffi::AVChannelOrder::AV_CHANNEL_ORDER_UNSPEC {
            let channels = frame.ch_layout.nb_channels;
            // SAFETY: an unspecified layout owns nothing that would leak
            unsafe { ffi::av_channel_layout_default(&mut frame.ch_layout, channels) };
        }
        let samples = rational(1, frame.sample_rate);
        if self.rate != frame.sample_rate {
            self.next = self
                .next
                .map(|n| rescale(n, rational(1, self.rate.max(1)), samples));
            self.rate = frame.sample_rate;
        }
        let pts = match (frame.best_effort_timestamp, self.next) {
            (ffi::AV_NOPTS_VALUE, next) => next.unwrap_or(0),
            (t, next) => {
                let t = rescale(t, self.time_base, samples);
                let slack = rescale(1, self.time_base, samples) + 1;
                match next {
                    Some(next) if (t - next).abs() <= slack => next,
                    _ => t,
                }
            }
        };
        self.next = Some(pts + i64::from(frame.nb_samples));
        frame.pts = pts + rescale(origin, MICROS, samples);
        frame.duration = i64::from(frame.nb_samples);
        frame.time_base = samples;
        true
    }
}

pub(crate) struct Source {
    pub(crate) input: Input,
    decoders: Vec<Option<Decoder>>,
    /// Added to every time, in microseconds.
    origin: i64,
    queue: VecDeque<Event>,
    packet: Packet,
    /// Set when the file may jump in time: how much to add, and where each stream was.
    jumps: Option<Jumps>,
    cancel: Cancel,
    done: bool,
}

struct Jumps {
    offset: i64,
    /// `(last dts, expected next dts)` per stream, microseconds.
    last: Vec<Option<(i64, i64)>>,
}

impl Source {
    /// Decode `wanted` streams of an opened input. `origin` (microseconds) is added to every time, normally
    /// minus where the file starts, or minus that and the seek position.
    pub(crate) fn new(
        mut input: Input,
        wanted: &[usize],
        origin: i64,
        cancel: &Cancel,
    ) -> Result<Self> {
        input.keep_only(wanted);
        let mut decoders: Vec<Option<Decoder>> = (0..input.len()).map(|_| None).collect();
        for &i in wanted {
            decoders[i] = Some(Decoder::open(&input, i)?);
        }
        // SAFETY: an opened input has a format
        let may_jump =
            unsafe { (*input.context().iformat).flags } & ffi::AVFMT_TS_DISCONT as c_int != 0;
        let jumps = may_jump.then(|| Jumps {
            offset: 0,
            last: vec![None; input.len()],
        });
        Ok(Self {
            input,
            decoders,
            origin,
            queue: VecDeque::new(),
            packet: Packet::new(),
            jumps,
            cancel: cancel.clone(),
            done: false,
        })
    }

    /// Open `path` positioned at `start` seconds, with times counting from there.
    pub(crate) fn open_at(
        path: &Path,
        start: f64,
        cancel: &Cancel,
        wanted: impl FnOnce(&Input) -> Result<Vec<usize>>,
    ) -> Result<Self> {
        let mut input = Input::open(path, cancel)?;
        let wanted = wanted(&input)?;
        let start = if start.is_finite() {
            start.max(0.0)
        } else {
            0.0
        };
        let origin = -(input.start_time() + (start * f64::from(ffi::AV_TIME_BASE)).round() as i64);
        input.seek(start);
        Self::new(input, &wanted, origin, cancel)
    }

    /// Put an event back, to come out first.
    pub(crate) fn give_back(&mut self, events: VecDeque<Event>) {
        for e in events.into_iter().rev() {
            self.queue.push_front(e);
        }
    }

    /// The next frame or end of a stream; `None` once everything has been said.
    pub(crate) fn next(&mut self) -> Result<Option<Event>> {
        loop {
            if self.cancel.is_cancelled() {
                return Err(Error::Cancelled);
            }
            if let Some(event) = self.queue.pop_front() {
                return Ok(Some(event));
            }
            if self.done {
                return Ok(None);
            }
            let read = match self.input.read(&mut self.packet) {
                Ok(read) => read,
                Err(Error::Cancelled) => return Err(Error::Cancelled),
                // a cut-off or partly unreadable file: what was read is still good
                Err(e) => {
                    eprintln!("{e}");
                    false
                }
            };
            if read {
                let index = self.packet.stream_index as usize;
                self.close_jump(index);
                if let Some(Some(decoder)) = self.decoders.get_mut(index) {
                    decoder.decode(Some(&self.packet), index, self.origin, &mut self.queue);
                }
            } else {
                for (index, decoder) in self.decoders.iter_mut().enumerate() {
                    if let Some(decoder) = decoder {
                        decoder.decode(None, index, self.origin, &mut self.queue);
                        self.queue.push_back(Event::End(index));
                    }
                }
                self.done = true;
            }
        }
    }

    fn close_jump(&mut self, index: usize) {
        let Some(jumps) = self.jumps.as_mut() else {
            return;
        };
        if index >= jumps.last.len() || self.packet.dts == ffi::AV_NOPTS_VALUE {
            return;
        }
        let time_base = self.input.stream(index).time_base;
        let mut dts = rescale(self.packet.dts, time_base, MICROS) + jumps.offset;
        if let Some((last, next)) = jumps.last[index]
            && ((dts - next).abs() > JUMP_US || dts + 100_000 < last)
        {
            jumps.offset -= dts - next;
            dts = next;
        }
        let length = rescale(self.packet.duration.max(0), time_base, MICROS);
        jumps.last[index] = Some((dts, dts + length));
        let shift = rescale(jumps.offset, MICROS, time_base);
        self.packet.dts += shift;
        if self.packet.pts != ffi::AV_NOPTS_VALUE {
            self.packet.pts += shift;
        }
    }
}
