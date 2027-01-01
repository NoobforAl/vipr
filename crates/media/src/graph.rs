//! libavfilter graphs: built from the same strings the ffmpeg program takes, fed from decoded frames.

use std::ffi::{CStr, c_int, c_uint, c_void};
use std::ptr;

use ffmpeg_next::ffi;

use crate::ff::{self, Frame, rational};
use crate::{Error, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Video,
    Audio,
}

/// The properties a graph input is set up for. A frame that differs needs converting, or a new graph.
#[derive(Clone)]
pub(crate) enum Shape {
    Video {
        width: c_int,
        height: c_int,
        format: c_int,
        sar: ffi::AVRational,
        frame_rate: ffi::AVRational,
        space: ffi::AVColorSpace,
        range: ffi::AVColorRange,
    },
    Audio {
        rate: c_int,
        format: c_int,
        /// As `av_channel_layout_describe` spells it, e.g. `stereo`.
        layout: String,
    },
}

pub(crate) fn describe_layout(layout: &ffi::AVChannelLayout) -> String {
    let mut buf = [0 as std::ffi::c_char; 128];
    // SAFETY: the buffer is as long as said; the result is terminated
    unsafe {
        ffi::av_channel_layout_describe(layout, buf.as_mut_ptr(), buf.len());
        CStr::from_ptr(buf.as_ptr()).to_string_lossy().into_owned()
    }
}

pub(crate) fn pixel_format(format: c_int) -> ffi::AVPixelFormat {
    // SAFETY: the value came from FFmpeg (a frame's or stream's format), built from the same headers
    unsafe { std::mem::transmute::<c_int, ffi::AVPixelFormat>(format) }
}

pub(crate) fn sample_format(format: c_int) -> ffi::AVSampleFormat {
    // SAFETY: as above
    unsafe { std::mem::transmute::<c_int, ffi::AVSampleFormat>(format) }
}

impl Shape {
    /// The shape of a decoded frame. `frame_rate` is the stream's, `0/0` when unknown.
    pub(crate) fn of(frame: &Frame, kind: Kind, frame_rate: ffi::AVRational) -> Shape {
        match kind {
            Kind::Video => Shape::Video {
                width: frame.width,
                height: frame.height,
                format: frame.format,
                sar: frame.sample_aspect_ratio,
                frame_rate,
                space: frame.colorspace,
                range: frame.color_range,
            },
            Kind::Audio => Shape::Audio {
                rate: frame.sample_rate,
                format: frame.format,
                layout: describe_layout(&frame.ch_layout),
            },
        }
    }

    /// The shape a stream says it has, for one that never gave a frame.
    pub(crate) fn of_stream(stream: &ffi::AVStream, kind: Kind) -> Result<Shape> {
        // SAFETY: every stream has parameters
        let par = unsafe { &*stream.codecpar };
        let missing = || Error::Ffmpeg("a stream does not say what it holds".into());
        match kind {
            Kind::Video => {
                if par.width <= 0 || par.height <= 0 || par.format < 0 {
                    return Err(missing());
                }
                Ok(Shape::Video {
                    width: par.width,
                    height: par.height,
                    format: par.format,
                    sar: par.sample_aspect_ratio,
                    frame_rate: stream.avg_frame_rate,
                    space: par.color_space,
                    range: par.color_range,
                })
            }
            Kind::Audio => {
                if par.sample_rate <= 0 || par.ch_layout.nb_channels <= 0 {
                    return Err(missing());
                }
                let format = if par.format < 0 {
                    ffi::AVSampleFormat::AV_SAMPLE_FMT_FLTP as c_int
                } else {
                    par.format
                };
                let mut layout = describe_layout(&par.ch_layout);
                if par.ch_layout.order == ffi::AVChannelOrder::AV_CHANNEL_ORDER_UNSPEC {
                    // SAFETY: a zeroed layout is valid to fill in
                    unsafe {
                        let mut default: ffi::AVChannelLayout = std::mem::zeroed();
                        ffi::av_channel_layout_default(&raw mut default, par.ch_layout.nb_channels);
                        layout = describe_layout(&default);
                        ffi::av_channel_layout_uninit(&raw mut default);
                    }
                }
                Ok(Shape::Audio {
                    rate: par.sample_rate,
                    format,
                    layout,
                })
            }
        }
    }

    pub(crate) fn matches(&self, frame: &Frame) -> bool {
        match self {
            Shape::Video {
                width,
                height,
                format,
                ..
            } => (*width, *height, *format) == (frame.width, frame.height, frame.format),
            Shape::Audio {
                rate,
                format,
                layout,
            } => {
                (*rate, *format) == (frame.sample_rate, frame.format)
                    && *layout == describe_layout(&frame.ch_layout)
            }
        }
    }
}

/// A filter and its options, put between a source and the rest of the graph. Options are set directly, so their
/// values (a subtitle file's path) need no escaping.
pub(crate) type Extra = (&'static str, Vec<(&'static str, String)>);

/// What the ffmpeg program adds to turn a picture upright, from a stream's or frame's display matrix.
pub(crate) fn rotation(matrix: Option<[i32; 9]>) -> Vec<Extra> {
    let Some(matrix) = matrix else {
        return Vec::new();
    };
    let theta = clockwise_degrees(&matrix);
    let transpose = |dir: &str| ("transpose", vec![("dir", dir.to_string())]);
    if (theta - 90.0).abs() < 1.0 {
        vec![transpose(if matrix[3] > 0 {
            "cclock_flip"
        } else {
            "clock"
        })]
    } else if (theta - 180.0).abs() < 1.0 {
        let mut flips = Vec::new();
        if matrix[0] < 0 {
            flips.push(("hflip", Vec::new()));
        }
        if matrix[4] < 0 {
            flips.push(("vflip", Vec::new()));
        }
        flips
    } else if (theta - 270.0).abs() < 1.0 {
        vec![transpose(if matrix[3] < 0 {
            "clock_flip"
        } else {
            "cclock"
        })]
    } else if theta.abs() > 1.0 {
        vec![("rotate", vec![("angle", format!("{theta:.6}*PI/180"))])]
    } else if matrix[4] < 0 {
        vec![("vflip", Vec::new())]
    } else {
        Vec::new()
    }
}

/// Clockwise degrees, 0 to 360, to turn the coded picture so it shows upright.
pub(crate) fn clockwise_degrees(matrix: &[i32; 9]) -> f64 {
    // SAFETY: nine values, as the function reads
    let angle = unsafe { ffi::av_display_rotation_get(matrix.as_ptr()) };
    if angle.is_nan() {
        return 0.0;
    }
    let theta = -angle.round();
    theta - 360.0 * (theta / 360.0 + 0.9 / 360.0).floor()
}

/// An unconnected pad of a parsed graph.
pub(crate) struct Pad {
    pub(crate) label: Option<String>,
    pub(crate) filter: *mut ffi::AVFilterContext,
    pub(crate) pad: c_uint,
}

/// What a pull from a sink found.
pub(crate) enum Pull {
    Frame,
    /// Nothing yet: more input is needed.
    Again,
    End,
}

pub(crate) struct Graph {
    ptr: *mut ffi::AVFilterGraph,
    count: usize,
}

// SAFETY: the graph and its filters are owned here and used by one thread at a time
unsafe impl Send for Graph {}

impl Drop for Graph {
    fn drop(&mut self) {
        // SAFETY: freed once, with every filter in it
        unsafe { ffi::avfilter_graph_free(&raw mut self.ptr) }
    }
}

impl Graph {
    pub(crate) fn new() -> Result<Self> {
        crate::init();
        // SAFETY: a plain allocation
        let ptr = unsafe { ffi::avfilter_graph_alloc() };
        if ptr.is_null() {
            return Err(Error::Ffmpeg("out of memory".into()));
        }
        Ok(Self { ptr, count: 0 })
    }

    fn allocate(&mut self, filter: &str) -> Result<*mut ffi::AVFilterContext> {
        let name = ff::cstring(filter)?;
        self.count += 1;
        let instance = ff::cstring(&format!("{filter}_{}", self.count))?;
        // SAFETY: terminated strings and our graph
        unsafe {
            let found = ffi::avfilter_get_by_name(name.as_ptr());
            if found.is_null() {
                return Err(Error::Ffmpeg(format!("No such filter: '{filter}'")));
            }
            let context = ffi::avfilter_graph_alloc_filter(self.ptr, found, instance.as_ptr());
            if context.is_null() {
                return Err(Error::Ffmpeg("out of memory".into()));
            }
            Ok(context)
        }
    }

    /// Add one filter with its options.
    pub(crate) fn filter(
        &mut self,
        name: &str,
        options: &[(&str, String)],
    ) -> Result<*mut ffi::AVFilterContext> {
        let context = self.allocate(name)?;
        for (key, value) in options {
            let (key_c, value_c) = (ff::cstring(key)?, ff::cstring(value)?);
            // SAFETY: a filter context is an AVOptions object
            unsafe {
                ff::check(
                    ffi::av_opt_set(
                        context.cast::<c_void>(),
                        key_c.as_ptr(),
                        value_c.as_ptr(),
                        ffi::AV_OPT_SEARCH_CHILDREN as c_int,
                    ),
                    &format!("Error setting option {key} of filter {name}"),
                )?;
            }
        }
        // SAFETY: allocated above, not yet initialized
        unsafe {
            ff::check(
                ffi::avfilter_init_str(context, ptr::null()),
                &format!("Error initializing filter '{name}'"),
            )?;
        }
        Ok(context)
    }

    /// Add a source that frames of this shape are pushed into.
    pub(crate) fn source(
        &mut self,
        shape: &Shape,
        time_base: ffi::AVRational,
    ) -> Result<*mut ffi::AVFilterContext> {
        let context = self.allocate(match shape {
            Shape::Video { .. } => "buffer",
            Shape::Audio { .. } => "abuffer",
        })?;
        // SAFETY: parameters are filled, copied into the filter, and freed here
        unsafe {
            let par = ffi::av_buffersrc_parameters_alloc();
            if par.is_null() {
                return Err(Error::Ffmpeg("out of memory".into()));
            }
            (*par).time_base = time_base;
            match shape {
                Shape::Video {
                    width,
                    height,
                    format,
                    sar,
                    frame_rate,
                    space,
                    range,
                } => {
                    (*par).width = *width;
                    (*par).height = *height;
                    (*par).format = *format;
                    (*par).sample_aspect_ratio = if sar.den > 0 { *sar } else { rational(0, 1) };
                    if ff::valid(*frame_rate) {
                        (*par).frame_rate = *frame_rate;
                    }
                    (*par).color_space = *space;
                    (*par).color_range = *range;
                }
                Shape::Audio {
                    rate,
                    format,
                    layout,
                } => {
                    (*par).sample_rate = *rate;
                    (*par).format = *format;
                    let layout = ff::cstring(layout)?;
                    ffi::av_channel_layout_from_string(&raw mut (*par).ch_layout, layout.as_ptr());
                }
            }
            let code = ffi::av_buffersrc_parameters_set(context, par);
            ffi::av_channel_layout_uninit(&raw mut (*par).ch_layout);
            ffi::av_free(par.cast());
            ff::check(code, "Error setting up a filter input")?;
            ff::check(
                ffi::avfilter_init_str(context, ptr::null()),
                "Error setting up a filter input",
            )?;
        }
        Ok(context)
    }

    pub(crate) fn sink(&mut self, kind: Kind) -> Result<*mut ffi::AVFilterContext> {
        let name = match kind {
            Kind::Video => "buffersink",
            Kind::Audio => "abuffersink",
        };
        self.filter(name, &[])
    }

    // a method, so the graph the filters belong to is borrowed while they are joined
    #[allow(clippy::unused_self)]
    pub(crate) fn link(
        &mut self,
        from: *mut ffi::AVFilterContext,
        from_pad: c_uint,
        to: *mut ffi::AVFilterContext,
        to_pad: c_uint,
    ) -> Result<()> {
        // SAFETY: both filters are in this graph
        unsafe {
            ff::check(
                ffi::avfilter_link(from, from_pad, to, to_pad),
                "Error linking filters",
            )?;
        }
        Ok(())
    }

    /// Link `from` through `extras` and give back the last filter, to link onwards from its pad 0.
    pub(crate) fn chain(
        &mut self,
        from: *mut ffi::AVFilterContext,
        extras: &[Extra],
    ) -> Result<*mut ffi::AVFilterContext> {
        let mut last = from;
        for (name, options) in extras {
            let next = self.filter(name, options)?;
            self.link(last, 0, next, 0)?;
            last = next;
        }
        Ok(last)
    }

    /// Add a graph written as for `-vf` or `-filter_complex`, and give back what is left to connect:
    /// `(inputs, outputs)`.
    pub(crate) fn parse(&mut self, description: &str) -> Result<(Vec<Pad>, Vec<Pad>)> {
        self.parse_for(description, None)
    }

    /// [`Graph::parse`] for a picture whose pixels are not square and which shows as `shown` (width, height). The
    /// filters that draw subtitles are told that size, as their `original_size`: they take the pixels of their
    /// input for square otherwise, and draw the words stretched.
    pub(crate) fn parse_for(
        &mut self,
        description: &str,
        shown: Option<(c_int, c_int)>,
    ) -> Result<(Vec<Pad>, Vec<Pad>)> {
        let text = ff::cstring(description)?;
        let size = shown
            .map(|(width, height)| ff::cstring(&format!("{width}x{height}")))
            .transpose()?;
        let (mut inputs, mut outputs) = (ptr::null_mut(), ptr::null_mut());
        // SAFETY: the lists are walked and then freed here
        unsafe {
            // the steps of `avfilter_graph_parse2`, with a stop to add options before the filters start
            let mut segment = ptr::null_mut();
            let mut code =
                ffi::avfilter_graph_segment_parse(self.ptr, text.as_ptr(), 0, &raw mut segment);
            if code >= 0 {
                code = ffi::avfilter_graph_segment_create_filters(segment, 0);
            }
            if code >= 0 {
                if let Some(size) = &size {
                    draw_for(&*segment, size);
                }
                code = ffi::avfilter_graph_segment_apply(
                    segment,
                    0,
                    &raw mut inputs,
                    &raw mut outputs,
                );
            }
            ffi::avfilter_graph_segment_free(&raw mut segment);
            let collect = |mut at: *mut ffi::AVFilterInOut| {
                let mut pads = Vec::new();
                while !at.is_null() {
                    pads.push(Pad {
                        label: ff::string((*at).name),
                        filter: (*at).filter_ctx,
                        pad: (*at).pad_idx as c_uint,
                    });
                    at = (*at).next;
                }
                pads
            };
            let found = (collect(inputs), collect(outputs));
            ffi::avfilter_inout_free(&raw mut inputs);
            ffi::avfilter_inout_free(&raw mut outputs);
            ff::check(
                code,
                &format!("Error parsing the filter graph '{description}'"),
            )?;
            Ok(found)
        }
    }

    pub(crate) fn configure(&mut self) -> Result<()> {
        // SAFETY: our graph
        unsafe {
            ff::check(
                ffi::avfilter_graph_config(self.ptr, ptr::null_mut()),
                "Error configuring the filter graph",
            )?;
        }
        Ok(())
    }

    /// The simple case: one source, a linear chain, one sink. Gives `(source, sink)`, configured.
    pub(crate) fn linear(
        &mut self,
        shape: &Shape,
        time_base: ffi::AVRational,
        extras: &[Extra],
        chain: &str,
    ) -> Result<(*mut ffi::AVFilterContext, *mut ffi::AVFilterContext)> {
        let kind = match shape {
            Shape::Video { .. } => Kind::Video,
            Shape::Audio { .. } => Kind::Audio,
        };
        let source = self.source(shape, time_base)?;
        let last = self.chain(source, extras)?;
        let (inputs, outputs) = self.parse(chain)?;
        let ([input], [output]) = (inputs.as_slice(), outputs.as_slice()) else {
            return Err(Error::Ffmpeg(format!("'{chain}' is not a simple chain")));
        };
        self.link(last, 0, input.filter, input.pad)?;
        let sink = self.sink(kind)?;
        self.link(output.filter, output.pad, sink, 0)?;
        self.configure()?;
        Ok((source, sink))
    }

    /// Hand a frame to a source; the frame stays usable. A source that no longer takes frames (its part of the
    /// graph is finished) is not an error.
    // a method, so the graph the pointer belongs to is borrowed while it is used
    #[allow(clippy::unused_self)]
    pub(crate) fn push(&mut self, source: *mut ffi::AVFilterContext, frame: &Frame) -> Result<()> {
        // SAFETY: a source of this graph; KEEP_REF leaves our frame alone
        let code = unsafe {
            ffi::av_buffersrc_add_frame_flags(
                source,
                frame.as_ptr(),
                ffi::AV_BUFFERSRC_FLAG_KEEP_REF as c_int,
            )
        };
        if code != ffi::AVERROR_EOF {
            ff::check(code, "Error feeding the filter graph")?;
        }
        Ok(())
    }

    /// No more frames for this source. `end` is the time the last one stops at, when known.
    // a method, so the graph the pointer belongs to is borrowed while it is used
    #[allow(clippy::unused_self)]
    pub(crate) fn close(&mut self, source: *mut ffi::AVFilterContext, end: Option<i64>) {
        // SAFETY: a source of this graph
        unsafe {
            ffi::av_buffersrc_close(source, end.unwrap_or(ffi::AV_NOPTS_VALUE), 0);
        }
    }

    /// Frames this source was asked for and didn't have: the input to read next.
    // a method, so the graph the pointer belongs to is borrowed while it is used
    #[allow(clippy::unused_self)]
    pub(crate) fn wanted(&self, source: *mut ffi::AVFilterContext) -> u32 {
        // SAFETY: a source of this graph
        unsafe { ffi::av_buffersrc_get_nb_failed_requests(source) }
    }

    /// Run the graph until a sink gets something.
    pub(crate) fn request(&mut self) -> Result<Pull> {
        // SAFETY: a configured graph
        let code = unsafe { ffi::avfilter_graph_request_oldest(self.ptr) };
        match code {
            ffi::AVERROR_EOF => Ok(Pull::End),
            c if ff::again(c) => Ok(Pull::Again),
            c => {
                ff::check(c, "Error while filtering")?;
                Ok(Pull::Frame)
            }
        }
    }

    /// Take a frame from a sink. With `drive`, the graph is run for it; without, only what is there.
    // a method, so the graph the pointer belongs to is borrowed while it is used
    #[allow(clippy::unused_self)]
    pub(crate) fn pull(
        &mut self,
        sink: *mut ffi::AVFilterContext,
        frame: &mut Frame,
        drive: bool,
    ) -> Result<Pull> {
        let flags = if drive {
            0
        } else {
            ffi::AV_BUFFERSINK_FLAG_NO_REQUEST as c_int
        };
        // SAFETY: a sink of this graph and our own frame
        let code = unsafe {
            ffi::av_frame_unref(frame.as_ptr());
            ffi::av_buffersink_get_frame_flags(sink, frame.as_ptr(), flags)
        };
        match code {
            ffi::AVERROR_EOF => Ok(Pull::End),
            c if ff::again(c) => Ok(Pull::Again),
            c => {
                ff::check(c, "Error while filtering")?;
                Ok(Pull::Frame)
            }
        }
    }
}

/// Forget a frame's display matrix, once [`rotation`] has been asked to turn the pixels. Left on the frame, it
/// goes on to the output (the PNG encoder writes it as an orientation tag) and the picture is turned again.
pub(crate) fn drop_matrix(frame: &mut Frame) {
    // SAFETY: our own frame; its side data list is not shared with other references
    unsafe {
        ffi::av_frame_remove_side_data(
            frame.as_ptr(),
            ffi::AVFrameSideDataType::AV_FRAME_DATA_DISPLAYMATRIX,
        );
    }
}

/// How wide a picture of `width` pixels of shape `sar` shows with square ones. A shape that is unknown, or so
/// far from square that the file must be wrong, counts as square.
pub(crate) fn display_width(width: c_int, sar: ffi::AVRational) -> c_int {
    let ratio = f64::from(sar.num) / f64::from(sar.den);
    if sar.num > 0 && sar.den > 0 && (0.1..=10.0).contains(&ratio) {
        ((f64::from(width) * ratio).round() as c_int).max(1)
    } else {
        width
    }
}

/// What makes the pixels square, to go before [`rotation`]. Nothing after it then has to know about their shape:
/// scaling, fitting into a joined picture and drawn subtitles all come out in proportion.
pub(crate) fn square_pixels(shape: &Shape) -> Vec<Extra> {
    let Shape::Video { width, sar, .. } = shape else {
        return Vec::new();
    };
    let wide = display_width(*width, *sar);
    if wide == *width {
        return Vec::new();
    }
    vec![
        (
            "scale",
            vec![("w", wide.to_string()), ("h", "ih".to_string())],
        ),
        ("setsar", vec![("sar", "1".to_string())]),
    ]
}

/// Give every `subtitles` and `ass` filter of a parsed graph `original_size`, unless it says one itself.
///
/// # Safety
/// `segment` is a parsed graph whose filters are made but not yet initialized.
unsafe fn draw_for(segment: &ffi::AVFilterGraphSegment, size: &CStr) {
    // SAFETY: the tables are as long as their counts say
    unsafe {
        for c in 0..segment.nb_chains {
            let chain = &**segment.chains.add(c);
            for f in 0..chain.nb_filters {
                let filter = &mut **chain.filters.add(f);
                if filter.filter.is_null() {
                    continue;
                }
                let name = ff::string((*(*filter.filter).filter).name);
                if matches!(name.as_deref(), Some("subtitles" | "ass")) {
                    ffi::av_dict_set(
                        &raw mut filter.opts,
                        c"original_size".as_ptr(),
                        size.as_ptr(),
                        ffi::AV_DICT_DONT_OVERWRITE as c_int,
                    );
                }
            }
        }
    }
}

/// The display matrix among a stream's side data.
pub(crate) fn stream_matrix(stream: &ffi::AVStream) -> Option<[i32; 9]> {
    // SAFETY: every stream has parameters; the side data is nine 32-bit values when it is there
    unsafe {
        let par = &*stream.codecpar;
        let found = ffi::av_packet_side_data_get(
            par.coded_side_data,
            par.nb_coded_side_data,
            ffi::AVPacketSideDataType::AV_PKT_DATA_DISPLAYMATRIX,
        );
        if found.is_null() || (*found).size < 36 {
            return None;
        }
        Some(ptr::read_unaligned((*found).data.cast::<[i32; 9]>()))
    }
}

/// The display matrix a decoded frame carries (from the stream or from inside the video), else the stream's.
pub(crate) fn matrix(frame: &Frame, stream: &ffi::AVStream) -> Option<[i32; 9]> {
    // SAFETY: a frame's side data of this type is nine 32-bit values
    unsafe {
        let found = ffi::av_frame_get_side_data(
            frame.as_ptr(),
            ffi::AVFrameSideDataType::AV_FRAME_DATA_DISPLAYMATRIX,
        );
        if !found.is_null() && (*found).size >= 36 {
            return Some(ptr::read_unaligned((*found).data.cast::<[i32; 9]>()));
        }
    }
    stream_matrix(stream)
}
