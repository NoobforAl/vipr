//! Demuxing and decoding one input: frames of the wanted streams, with times that count from a chosen origin.

use std::collections::VecDeque;
use std::ffi::c_int;
use std::path::Path;
use std::ptr;

use ffmpeg_next::ffi;

use crate::ff::{
    self, CodecContext, Frame, Input, MAX_GAP_SECS, MICROS, Packet, rational, rescale,
};
use crate::graph;
use crate::{Cancel, Error, Result};

/// A jump this large in a stream that may jump (MPEG-TS, VOB) is closed up, as the ffmpeg program does.
const JUMP_US: i64 = 10_000_000;

/// Gaps in sound shorter than these are the unevenness of timestamps: before the first sample, and later.
const SOUND_LEAD_US: i64 = 5_000;
const SOUND_GAP_US: i64 = 100_000;

/// [`MAX_GAP_SECS`] in microseconds.
const MAX_GAP_US: i64 = MAX_GAP_SECS * 1_000_000;

/// Samples in one piece of the silence that fills a gap.
const SILENCE: c_int = 4096;

pub(crate) enum Event {
    /// A decoded frame of a stream. Its `pts` and `time_base` are set: video in the stream's time base, sound
    /// in samples.
    Frame(usize, Frame),
    /// The stream has no more.
    End(usize),
}

/// What waits to come out. A gap is one entry however long it is, and its frames are made as they are taken.
enum Queued {
    Event(Event),
    Fill(Fill),
}

/// Times from `at` to `end` (in `piece`'s time base) covered with references to `piece`, `step` long each.
struct Fill {
    index: usize,
    piece: Frame,
    at: i64,
    end: i64,
    step: i64,
}

/// [`rescale`] for times a file gives: one too large to hold is the furthest there is, not the `i64::MIN` FFmpeg
/// answers with, which would read as long before the start.
fn rescale_far(value: i64, from: ffi::AVRational, to: ffi::AVRational) -> i64 {
    match rescale(value, from, to) {
        ffi::AV_NOPTS_VALUE if value > 0 => i64::MAX,
        out => out,
    }
}

/// The time of a placed frame in `base`. One that stayed where the file put it keeps its own count exactly; any
/// other is taken from where it was placed, so nothing [`Decoder::place`] did not allow gets through.
fn stamped(own: i64, origin: i64, at: i64, placed: i64, base: ffi::AVRational) -> i64 {
    if placed == at {
        own.saturating_add(rescale(origin, MICROS, base))
    } else {
        rescale(placed, MICROS, base)
    }
}

/// A frame of silence shaped like `like`.
fn silence(like: &Frame) -> Result<Frame> {
    let mut out = Frame::new();
    out.format = like.format;
    out.sample_rate = like.sample_rate;
    out.nb_samples = SILENCE;
    out.time_base = like.time_base;
    // SAFETY: our own frame, described before its buffers are made
    unsafe {
        ff::check(
            ffi::av_channel_layout_copy(&mut out.ch_layout, &like.ch_layout),
            "out of memory",
        )?;
        ff::check(ffi::av_frame_get_buffer(out.as_ptr(), 0), "out of memory")?;
        ff::check(
            ffi::av_samples_set_silence(
                out.extended_data,
                0,
                SILENCE,
                out.ch_layout.nb_channels,
                graph::sample_format(out.format),
            ),
            "Error making silence",
        )?;
    }
    Ok(out)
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
    /// All in microseconds of output time: the furthest any frame has reached, the empty time kept so far, and what
    /// is added to this stream's times since a gap was closed up.
    reached: i64,
    kept: i64,
    shift: i64,
    begun: bool,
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
            reached: 0,
            kept: 0,
            shift: 0,
            begun: false,
        })
    }

    /// Feed a packet (`None` drains) and collect what comes out. A damaged packet is skipped, as ffmpeg does.
    fn decode(
        &mut self,
        packet: Option<&Packet>,
        index: usize,
        origin: i64,
        stand_in: bool,
        out: &mut VecDeque<Queued>,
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
                let first = !self.begun;
                if !self.stamp_video(&mut frame, origin) {
                    continue;
                }
                if first && stand_in {
                    out.extend(Self::before(index, &frame).map(Queued::Fill));
                }
            } else {
                match self.stamp_audio(&mut frame, origin) {
                    Some(gap) if gap > 0 => {
                        out.extend(Self::quiet(index, &frame, gap).map(Queued::Fill));
                    }
                    Some(_) => {}
                    None => continue,
                }
            }
            out.push_back(Queued::Event(Event::Frame(index, frame)));
        }
    }

    /// The first picture repeated over the time before it, if there is any.
    fn before(index: usize, first: &Frame) -> Option<Fill> {
        // not finer than 30 a second, whatever the file says a picture lasts
        let step = first
            .duration
            .max(rescale(33_333, MICROS, first.time_base))
            .max(1);
        let end = rescale_far(first.pts, first.time_base, MICROS);
        (first.pts >= step && end <= MAX_GAP_US).then_some(())?;
        Some(Fill {
            index,
            piece: first.share().ok()?,
            at: 0,
            end: first.pts,
            step,
        })
    }

    /// Silence for the `gap` microseconds before `next`.
    fn quiet(index: usize, next: &Frame, gap: i64) -> Option<Fill> {
        let samples = rescale(gap, MICROS, next.time_base);
        (samples > 0 && gap <= MAX_GAP_US).then_some(())?;
        Some(Fill {
            index,
            piece: silence(next).ok()?,
            at: next.pts - samples,
            end: next.pts,
            step: i64::from(SILENCE),
        })
    }

    /// Settle where a frame the file puts at `at` goes: `(time, empty time kept before it)`, microseconds. Empty
    /// time under `least` is nothing. A stretch that takes the stream's total past [`MAX_GAP_SECS`] is closed up.
    fn place(&mut self, at: i64, length: i64, least: i64) -> (i64, i64) {
        let mut at = at.saturating_add(self.shift);
        // times that come back after a closed gap (one wild timestamp) must not all fall before the output
        if self.shift != 0 && at < self.reached.saturating_sub(JUMP_US) {
            self.shift = self.shift.saturating_add(self.reached.saturating_sub(at));
            at = self.reached;
        }
        let mut gap = at.saturating_sub(self.reached);
        if gap <= least {
            gap = 0;
        } else if self.kept.saturating_add(gap) > MAX_GAP_US {
            self.shift = self.shift.saturating_sub(gap);
            at = self.reached;
            gap = 0;
        } else {
            self.kept += gap;
        }
        self.reached = self.reached.max(at.saturating_add(length));
        self.begun = true;
        (at, gap)
    }

    /// `false` for a picture to leave out: one from further before the start than any seek goes back.
    fn stamp_video(&mut self, frame: &mut Frame, origin: i64) -> bool {
        let pts = match frame.best_effort_timestamp {
            ffi::AV_NOPTS_VALUE => self.next.unwrap_or(0),
            t => t,
        };
        let length = if frame.duration > 0 {
            frame.duration
        } else {
            self.step
        };
        // a file can claim any length, and a length counts as time covered
        let length = length.min(rescale_far(JUMP_US, MICROS, self.time_base));
        self.next = Some(pts.saturating_add(length));
        let at = rescale_far(pts, self.time_base, MICROS).saturating_add(origin);
        if at < -MAX_GAP_US {
            return false;
        }
        // pictures far apart are ordinary in a recording of a screen; only a jump counts. A tick may be longer
        // than the limit, so the length is bounded again here
        let (placed, _) = self.place(
            at,
            rescale_far(length, self.time_base, MICROS).min(JUMP_US),
            JUMP_US,
        );
        frame.duration = length;
        frame.pts = stamped(pts, origin, at, placed, self.time_base);
        frame.time_base = self.time_base;
        if self.sar.num > 0 && self.sar.den > 0 {
            frame.sample_aspect_ratio = self.sar;
        }
        true
    }

    /// Times of sound are counted in samples, so a container that rounds to milliseconds adds no jitter. Gives the
    /// empty time to fill before the frame, in microseconds; `None` for a frame to leave out: one with nothing in
    /// it, or one that only repeats time already covered, which would otherwise put all that follows late.
    fn stamp_audio(&mut self, frame: &mut Frame, origin: i64) -> Option<i64> {
        if frame.sample_rate <= 0 || frame.nb_samples <= 0 {
            return None;
        }
        if frame.ch_layout.order == ffi::AVChannelOrder::AV_CHANNEL_ORDER_UNSPEC {
            let channels = frame.ch_layout.nb_channels;
            // SAFETY: an unspecified layout owns nothing that would leak
            unsafe { ffi::av_channel_layout_default(&mut frame.ch_layout, channels) };
        }
        let samples = rational(1, frame.sample_rate);
        // no codec's frame lasts this long at a real sample rate, and resampling one would fill the memory
        let length = rescale_far(i64::from(frame.nb_samples), samples, MICROS);
        if length > JUMP_US {
            return None;
        }
        if self.rate != frame.sample_rate {
            self.next = self
                .next
                .map(|n| rescale_far(n, rational(1, self.rate.max(1)), samples));
            self.rate = frame.sample_rate;
        }
        let pts = match (frame.best_effort_timestamp, self.next) {
            (ffi::AV_NOPTS_VALUE, next) => next.unwrap_or(0),
            (t, next) => {
                let t = rescale_far(t, self.time_base, samples);
                let slack = rescale(1, self.time_base, samples) + 1;
                match next {
                    Some(next) if t.saturating_sub(next).saturating_abs() <= slack => next,
                    _ => t,
                }
            }
        };
        self.next = Some(pts.saturating_add(i64::from(frame.nb_samples)));
        let at = rescale_far(pts, samples, MICROS).saturating_add(origin);
        if at < -MAX_GAP_US {
            return None;
        }
        let least = if self.begun {
            SOUND_GAP_US
        } else {
            SOUND_LEAD_US
        };
        let covered = self.reached;
        let (placed, gap) = self.place(at, length, least);
        if placed.saturating_add(length) <= covered && covered.saturating_sub(placed) > SOUND_GAP_US
        {
            return None;
        }
        frame.pts = stamped(pts, origin, at, placed, samples);
        frame.duration = i64::from(frame.nb_samples);
        frame.time_base = samples;
        Some(gap)
    }
}

pub(crate) struct Source {
    pub(crate) input: Input,
    decoders: Vec<Option<Decoder>>,
    /// Added to every time, in microseconds.
    origin: i64,
    /// Repeat each picture stream's first frame over the time before it, for a filter graph that restarts its
    /// clock. Set before the first [`Source::next`].
    pub(crate) stand_in: bool,
    queue: VecDeque<Queued>,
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
            stand_in: false,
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
        let origin = input
            .start_time()
            .saturating_add((start * f64::from(ffi::AV_TIME_BASE)).round() as i64)
            .saturating_neg();
        input.seek(start);
        Self::new(input, &wanted, origin, cancel)
    }

    /// Frames are wanted from `at` microseconds of output time on, after a seek that keeps the file's times: the
    /// time up to there is not an empty stretch.
    pub(crate) fn expect_from(&mut self, at: i64) {
        for decoder in self.decoders.iter_mut().flatten() {
            decoder.reached = at;
        }
    }

    /// Put an event back, to come out first.
    pub(crate) fn give_back(&mut self, events: VecDeque<Event>) {
        for e in events.into_iter().rev() {
            self.queue.push_front(Queued::Event(e));
        }
    }

    /// How many entries wait, a whole gap being one.
    #[cfg(test)]
    pub(crate) fn waiting(&self) -> usize {
        self.queue.len()
    }

    /// The next frame of a gap; the rest of it stays first in line.
    fn piece(&mut self, mut fill: Fill) -> Result<Event> {
        let length = fill.step.min(fill.end - fill.at);
        let mut frame = fill.piece.share()?;
        frame.pts = fill.at;
        frame.duration = length;
        if frame.nb_samples > 0 {
            frame.nb_samples = length as c_int;
        }
        fill.at += length;
        let index = fill.index;
        if fill.at < fill.end {
            self.queue.push_front(Queued::Fill(fill));
        }
        Ok(Event::Frame(index, frame))
    }

    /// The next frame or end of a stream; `None` once everything has been said.
    pub(crate) fn next(&mut self) -> Result<Option<Event>> {
        loop {
            if self.cancel.is_cancelled() {
                return Err(Error::Cancelled);
            }
            match self.queue.pop_front() {
                Some(Queued::Event(event)) => return Ok(Some(event)),
                Some(Queued::Fill(fill)) => return self.piece(fill).map(Some),
                None => {}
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
                    decoder.decode(
                        Some(&self.packet),
                        index,
                        self.origin,
                        self.stand_in,
                        &mut self.queue,
                    );
                }
            } else {
                for (index, decoder) in self.decoders.iter_mut().enumerate() {
                    if let Some(decoder) = decoder {
                        decoder.decode(None, index, self.origin, self.stand_in, &mut self.queue);
                        self.queue.push_back(Queued::Event(Event::End(index)));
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
        let mut dts = rescale_far(self.packet.dts, time_base, MICROS).saturating_add(jumps.offset);
        if let Some((last, next)) = jumps.last[index]
            && (dts.saturating_sub(next).saturating_abs() > JUMP_US
                || dts.saturating_add(100_000) < last)
        {
            jumps.offset = jumps.offset.saturating_sub(dts.saturating_sub(next));
            dts = next;
        }
        let length = rescale_far(self.packet.duration.max(0), time_base, MICROS).min(JUMP_US);
        jumps.last[index] = Some((dts, dts.saturating_add(length)));
        let shift = rescale_far(jumps.offset, MICROS, time_base);
        self.packet.dts = self.packet.dts.saturating_add(shift);
        if self.packet.pts != ffi::AV_NOPTS_VALUE {
            self.packet.pts = self.packet.pts.saturating_add(shift);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIMIT: i64 = MAX_GAP_SECS * 1_000_000;

    fn decoder(time_base: ffi::AVRational, video: bool) -> Decoder {
        Decoder {
            // SAFETY: looking up a decoder by id
            context: CodecContext::new(unsafe {
                ffi::avcodec_find_decoder(ffi::AVCodecID::AV_CODEC_ID_PCM_S16LE)
            })
            .unwrap(),
            time_base,
            video,
            next: None,
            rate: 0,
            step: 1,
            sar: rational(0, 1),
            reached: 0,
            kept: 0,
            shift: 0,
            begun: false,
        }
    }

    fn picture(decoder: &mut Decoder, at: i64, duration: i64) -> Frame {
        let mut frame = Frame::new();
        frame.best_effort_timestamp = at;
        frame.duration = duration;
        let _ = decoder.stamp_video(&mut frame, 0);
        frame
    }

    /// Sound: the frame as stamped and the silence before it, unless it was left out.
    fn sound(decoder: &mut Decoder, at: i64, rate: c_int) -> Option<(Frame, i64)> {
        let mut frame = Frame::new();
        frame.sample_rate = rate;
        frame.nb_samples = 800;
        frame.best_effort_timestamp = at;
        let gap = decoder.stamp_audio(&mut frame, 0)?;
        Some((frame, gap))
    }

    fn micros_of(frame: &Frame) -> i64 {
        rescale(frame.pts, frame.time_base, MICROS)
    }

    /// A length the file claims is not time covered: it must not let later gaps through uncounted.
    #[test]
    fn a_picture_claiming_to_last_forever_covers_little() {
        let mut decoder = decoder(rational(1, 1_000), true);
        let day = 86_400_000;
        let first = picture(&mut decoder, 0, 100 * day);
        assert!(rescale(first.duration, first.time_base, MICROS) <= JUMP_US);
        for n in 1..50 {
            let next = picture(&mut decoder, n * 100 * day, 100 * day);
            let at = micros_of(&next);
            assert!((0..=LIMIT + n * JUMP_US).contains(&at), "{n}: {at}");
        }
    }

    /// One tick of this time base is longer than any picture may claim to last.
    #[test]
    fn a_tick_of_days_covers_little_either() {
        let mut decoder = decoder(rational(1_000_000, 1), true);
        for n in 0..50 {
            let frame = picture(&mut decoder, n, 1);
            assert!(rescale(frame.duration, frame.time_base, MICROS) <= JUMP_US);
            assert!(
                decoder.reached <= LIMIT + (n + 1) * JUMP_US,
                "{}",
                decoder.reached
            );
        }
    }

    /// `av_rescale_q` says `i64::MIN` for a time too large to hold, which reads as long before the start.
    #[test]
    fn a_time_too_large_to_hold_is_a_gap_to_close() {
        let seconds = rational(1, 1);
        let huge = i64::MAX / 10;

        let mut pictures = decoder(seconds, true);
        picture(&mut pictures, 0, 1);
        let late = picture(&mut pictures, huge, 1);
        assert!((0..=JUMP_US).contains(&micros_of(&late)), "{}", late.pts);
        let back = picture(&mut pictures, 1, 1);
        assert!(
            (0..=2 * JUMP_US).contains(&micros_of(&back)),
            "{}",
            back.pts
        );

        let mut sounds = decoder(seconds, false);
        sound(&mut sounds, 0, 8_000).unwrap();
        let (late, gap) = sound(&mut sounds, huge, 8_000).unwrap();
        assert!(gap <= LIMIT, "{gap}");
        assert!((0..=JUMP_US).contains(&micros_of(&late)), "{}", late.pts);

        // as the first frame it has nothing before it to fill
        let mut first = decoder(seconds, true);
        let frame = picture(&mut first, huge, 1);
        assert!(Decoder::before(0, &frame).is_none(), "{}", frame.pts);
    }

    #[test]
    fn a_fill_past_the_limit_is_refused() {
        let mut frame = Frame::new();
        frame.format = ffi::AVPixelFormat::AV_PIX_FMT_GRAY8 as c_int;
        frame.width = 2;
        frame.height = 2;
        // SAFETY: our own frame, described before its buffers are made
        assert_eq!(unsafe { ffi::av_frame_get_buffer(frame.as_ptr(), 0) }, 0);
        frame.time_base = rational(1, 1_000);
        frame.duration = 33;
        frame.pts = MAX_GAP_SECS * 1_000;
        assert!(Decoder::before(0, &frame).is_some());
        frame.pts += 1;
        assert!(Decoder::before(0, &frame).is_none());
    }

    /// At a made-up sample rate a few samples would last hours, and fill the memory when resampled.
    #[test]
    fn sound_lasting_longer_than_any_frame_is_left_out() {
        let mut decoder = decoder(rational(1, 1_000), false);
        assert!(sound(&mut decoder, 0, 1).is_none());
        assert_eq!(decoder.reached, 0);
        assert!(sound(&mut decoder, 0, 8_000).is_some());
    }

    /// Sound whose times go back (two recordings badly joined) is left out until it catches up.
    #[test]
    fn sound_that_repeats_time_is_left_out() {
        let mut decoder = decoder(rational(1, 1_000), false);
        let mut kept = |millis: i64| {
            let mut frame = Frame::new();
            frame.sample_rate = 8_000;
            frame.nb_samples = 800;
            frame.best_effort_timestamp = millis;
            decoder.stamp_audio(&mut frame, 0).is_some()
        };
        for tenth in 0..20 {
            assert!(kept(tenth * 100));
        }
        // a second back: nothing until the two seconds already there are passed
        let after: Vec<bool> = (10..25).map(|tenth| kept(tenth * 100)).collect();
        assert_eq!(after.iter().filter(|k| !**k).count(), 9, "{after:?}");
        assert!(after[10..].iter().all(|k| *k), "{after:?}");
    }
}
