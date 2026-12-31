//! Frames and samples of one file from a start time, pulled by the caller: what the player reads.

use std::path::Path;

use ffmpeg_next::ffi;

use crate::ff::{Frame, Input, rescale};
use crate::graph::{self, Extra, Graph, Kind, Pull, Shape};
use crate::source::{Event, Source};
use crate::{Cancel, Error, Result};

/// One stream of a source through one filter chain. A stream whose size or format changes part-way gets a new
/// chain, as the ffmpeg program does.
pub(crate) struct Pipe {
    source: Source,
    stream: usize,
    kind: Kind,
    chain: String,
    /// The chain used until a frame has come out: it also fills in what a stream that starts late leaves empty.
    /// A later chain must not, or it would fill everything already given once more.
    opening: String,
    begun: bool,
    active: Option<Active>,
    /// A frame the current chain can't take, waiting for it to finish.
    changed: Option<Frame>,
    ended: bool,
}

struct Active {
    graph: Graph,
    shape: Shape,
    input: *mut ffi::AVFilterContext,
    sink: *mut ffi::AVFilterContext,
    time_base: ffi::AVRational,
    /// Where the last frame fed stops.
    end: Option<i64>,
    closed: bool,
}

// SAFETY: the filter pointers point into the graph beside them
unsafe impl Send for Active {}

impl Pipe {
    pub(crate) fn new(
        source: Source,
        stream: usize,
        kind: Kind,
        opening: String,
        chain: String,
    ) -> Self {
        Self {
            source,
            stream,
            kind,
            chain,
            opening,
            begun: false,
            active: None,
            changed: None,
            ended: false,
        }
    }

    fn start(&self, frame: &Frame) -> Result<Active> {
        let stream = self.source.input.stream(self.stream);
        let shape = Shape::of(frame, self.kind, stream.avg_frame_rate);
        let turn: Vec<Extra> = match self.kind {
            Kind::Video => graph::rotation(graph::matrix(frame, stream)),
            Kind::Audio => Vec::new(),
        };
        let mut graph = Graph::new()?;
        let chain = if self.begun {
            &self.chain
        } else {
            &self.opening
        };
        let (input, sink) = graph.linear(&shape, frame.time_base, &turn, chain)?;
        Ok(Active {
            graph,
            shape,
            input,
            sink,
            time_base: frame.time_base,
            end: None,
            closed: false,
        })
    }

    fn feed(active: &mut Active, mut frame: Frame) -> Result<()> {
        if frame.time_base.den != active.time_base.den
            || frame.time_base.num != active.time_base.num
        {
            frame.pts = rescale(frame.pts, frame.time_base, active.time_base);
            frame.duration = rescale(frame.duration, frame.time_base, active.time_base);
            frame.time_base = active.time_base;
        }
        active.end = Some(frame.pts + frame.duration.max(0));
        active.graph.push(active.input, &frame)
    }

    /// The next filtered frame into `out`; `false` at the end.
    pub(crate) fn next(&mut self, out: &mut Frame) -> Result<bool> {
        loop {
            if let Some(active) = &mut self.active {
                match active.graph.pull(active.sink, out, true)? {
                    Pull::Frame => {
                        self.begun = true;
                        return Ok(true);
                    }
                    Pull::End => {
                        self.active = None;
                        if self.changed.is_none() {
                            self.ended = true;
                        }
                    }
                    Pull::Again => {}
                }
            }
            if self.ended {
                return Ok(false);
            }
            if self.active.is_none()
                && let Some(frame) = self.changed.take()
            {
                let mut active = self.start(&frame)?;
                Self::feed(&mut active, frame)?;
                self.active = Some(active);
                continue;
            }
            // a closing chain only needs draining
            if self.active.as_ref().is_some_and(|a| a.closed) {
                continue;
            }
            match self.source.next()? {
                Some(Event::Frame(stream, frame)) if stream == self.stream => {
                    match &mut self.active {
                        Some(active) if active.shape.matches(&frame) => Self::feed(active, frame)?,
                        Some(active) => {
                            active.graph.close(active.input, active.end);
                            active.closed = true;
                            self.changed = Some(frame);
                        }
                        None => self.changed = Some(frame),
                    }
                }
                Some(Event::Frame(..)) => {}
                Some(Event::End(stream)) if stream != self.stream => {}
                Some(Event::End(_)) | None => match &mut self.active {
                    Some(active) => {
                        active.graph.close(active.input, active.end);
                        active.closed = true;
                    }
                    None => self.ended = true,
                },
            }
        }
    }
}

/// The size and rate of the frames a [`VideoReader`] gives.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VideoFormat {
    /// Even, at least 2.
    pub width: u32,
    pub height: u32,
    pub fps: f64,
}

impl VideoFormat {
    /// Bytes of one frame: the Y plane, then U, then V, tightly packed.
    pub fn frame_len(&self) -> usize {
        let (w, h) = (self.width as usize, self.height as usize);
        w * h + 2 * ((w / 2) * (h / 2))
    }
}

/// The first video stream as constant-rate `yuv420p` (BT.709, limited range) frames, upright and scaled.
///
/// Frame `n` belongs at `start + n / fps` seconds. Meant to live on its own thread; to seek, drop it and open
/// another.
pub struct VideoReader {
    pipe: Pipe,
    format: VideoFormat,
    frame: Frame,
}

impl VideoReader {
    /// Open `path` at `start` seconds, as exact as `ffmpeg -ss` before `-i`.
    pub fn open(path: &Path, start: f64, format: VideoFormat, cancel: &Cancel) -> Result<Self> {
        let VideoFormat { width, height, fps } = format;
        let size_ok = |v: u32| (2..=16_384).contains(&v) && v % 2 == 0;
        if !size_ok(width) || !size_ok(height) || !fps.is_finite() || fps <= 0.0 {
            return Err(Error::Ffmpeg(format!(
                "cannot make {width}x{height} video at {fps} frames a second"
            )));
        }
        let mut stream = 0;
        let source = Source::open_at(path, start, cancel, |input: &Input| {
            stream = *input
                .video_streams()
                .first()
                .ok_or_else(|| Error::NoVideo(path.to_path_buf()))?;
            Ok(vec![stream])
        })?;
        // `start_time` repeats the first picture over a gap before it, so frame n stays at n / fps
        let chain = |from: &str| {
            format!(
                "trim=start=0,fps={fps}{from},\
                 scale={width}:{height}:flags=fast_bilinear:out_color_matrix=bt709:out_range=tv,\
                 setsar=1,format=yuv420p"
            )
        };
        Ok(Self {
            pipe: Pipe::new(
                source,
                stream,
                Kind::Video,
                chain(":start_time=0"),
                chain(""),
            ),
            format,
            frame: Frame::new(),
        })
    }

    pub fn format(&self) -> VideoFormat {
        self.format
    }

    /// Bytes [`VideoReader::read`] writes.
    pub fn frame_len(&self) -> usize {
        self.format.frame_len()
    }

    /// The next frame into `buf`, which must be [`VideoReader::frame_len`] long. `false` at the end.
    pub fn read(&mut self, buf: &mut [u8]) -> Result<bool> {
        if buf.len() != self.frame_len() {
            return Err(Error::Ffmpeg(format!(
                "a frame takes {} bytes, not {}",
                self.frame_len(),
                buf.len()
            )));
        }
        if !self.pipe.next(&mut self.frame)? {
            return Ok(false);
        }
        let (width, height) = (self.format.width as usize, self.format.height as usize);
        let mut at = 0;
        for (plane, (w, h)) in [
            (width, height),
            (width / 2, height / 2),
            (width / 2, height / 2),
        ]
        .into_iter()
        .enumerate()
        {
            let stride = self.frame.linesize[plane] as isize;
            for row in 0..h {
                // SAFETY: the chain gives yuv420p frames of exactly this size
                let line = unsafe {
                    let start = self.frame.data[plane].offset(row as isize * stride);
                    std::slice::from_raw_parts(start, w)
                };
                buf[at..at + w].copy_from_slice(line);
                at += w;
            }
        }
        Ok(true)
    }
}

/// The first audio track as interleaved `f32` samples at a chosen rate and channel count.
pub struct AudioReader {
    pipe: Pipe,
    channels: usize,
    frame: Frame,
    /// Samples of `frame` already handed out, and how many it has.
    used: usize,
    have: usize,
}

impl AudioReader {
    /// Open `path` at `start` seconds, as exact as `ffmpeg -ss` before `-i`, converted to `rate` Hz and
    /// `channels` channels.
    pub fn open(
        path: &Path,
        start: f64,
        rate: u32,
        channels: u16,
        cancel: &Cancel,
    ) -> Result<Self> {
        if rate == 0 || channels == 0 {
            return Err(Error::Ffmpeg(format!(
                "cannot make {channels}-channel sound at {rate} Hz"
            )));
        }
        let mut stream = 0;
        let source = Source::open_at(path, start, cancel, |input: &Input| {
            stream = *input
                .audio_streams()
                .first()
                .ok_or_else(|| Error::NoAudio(path.to_path_buf()))?;
            Ok(vec![stream])
        })?;
        // SAFETY: a zeroed layout is valid to fill in, and default layouts own nothing
        let layout = unsafe {
            let mut layout: ffi::AVChannelLayout = std::mem::zeroed();
            ffi::av_channel_layout_default(&mut layout, i32::from(channels));
            graph::describe_layout(&layout)
        };
        // `first_pts` puts silence in a gap before the first sample, so the count of samples stays the time
        let chain = |from: &str| {
            format!(
                "atrim=start=0{from},aformat=sample_fmts=flt:sample_rates={rate}:channel_layouts={layout}"
            )
        };
        let padded = format!(",aresample={rate}:async=1:first_pts=0");
        Ok(Self {
            pipe: Pipe::new(source, stream, Kind::Audio, chain(&padded), chain("")),
            channels: usize::from(channels),
            frame: Frame::new(),
            used: 0,
            have: 0,
        })
    }

    /// Fill `out` with interleaved samples, whole frames only. Returns how many samples were written; 0 at the
    /// end. It is only shorter than `out` at the end.
    pub fn read(&mut self, out: &mut [f32]) -> Result<usize> {
        let want = out.len() - out.len() % self.channels;
        let mut written = 0;
        while written < want {
            if self.used == self.have {
                if !self.pipe.next(&mut self.frame)? {
                    break;
                }
                self.used = 0;
                self.have = self.frame.nb_samples as usize * self.channels;
            }
            let n = (self.have - self.used).min(want - written);
            // SAFETY: the chain gives packed f32 frames with this many channels
            let samples =
                unsafe { std::slice::from_raw_parts(self.frame.data[0].cast::<f32>(), self.have) };
            out[written..written + n].copy_from_slice(&samples[self.used..self.used + n]);
            self.used += n;
            written += n;
        }
        Ok(written)
    }
}
