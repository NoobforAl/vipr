//! One frame with subtitles drawn on it, as a PNG.

use std::path::Path;
use std::ptr;

use ffmpeg_next::ffi;

use crate::ff::{self, CodecContext, Frame, Input, MICROS, Packet, rational, rescale};
use crate::graph::{self, Extra, Graph, Kind, Pull, Shape};
use crate::source::{Event, Source};
use crate::{Cancel, Error, Result, mux};

/// The frame of `media` shown at `at` seconds, with the ASS file `ass_file` drawn on it, scaled to `width`
/// pixels (the height follows), as PNG bytes. Decodes from the keyframe before `at`, so call it off the UI thread.
///
/// Times count from the start of the recording, as in an export, so the subtitle of that moment is the one shown.
/// `ass_file` may be any path; it needs no escaping.
pub fn preview_frame(media: &Path, at: f64, ass_file: &Path, width: u32) -> Result<Vec<u8>> {
    let cancel = Cancel::new();
    let at = if at.is_finite() { at.max(0.0) } else { 0.0 };
    let width = (width.clamp(2, 8192) & !1).max(2);
    let subtitles = ass_file
        .to_str()
        .ok_or_else(|| Error::Ffmpeg("the subtitle file's path is not Unicode".into()))?;
    if !ass_file.is_file() {
        return Err(Error::Open {
            path: ass_file.to_path_buf(),
            reason: "No such file or directory".into(),
        });
    }

    let mut input = Input::open(media, &cancel)?;
    let stream = *input
        .video_streams()
        .first()
        .ok_or_else(|| Error::NoVideo(media.to_path_buf()))?;
    let origin = -input.start_time();
    input.seek(at);
    let mut source = Source::new(input, &[stream], origin, &cancel)?;
    let at_micros = (at * f64::from(ffi::AV_TIME_BASE)).round() as i64;
    source.expect_from(at_micros);
    let frame = loop {
        match source.next()? {
            Some(Event::Frame(s, frame))
                if s == stream && frame.pts >= rescale(at_micros, MICROS, frame.time_base) =>
            {
                break frame;
            }
            Some(Event::Frame(..)) => {}
            Some(Event::End(s)) if s != stream => {}
            _ => {
                return Err(Error::Ffmpeg(format!(
                    "there is no picture at {at:.3} seconds"
                )));
            }
        }
    };

    let info = source.input.stream(stream);
    let shape = Shape::of(&frame, Kind::Video, info.avg_frame_rate);
    let mut extras: Vec<Extra> = graph::square_pixels(&shape);
    extras.extend(graph::rotation(graph::matrix(&frame, info)));
    extras.push(("subtitles", vec![("filename", subtitles.to_string())]));
    let mut frame = frame;
    graph::drop_matrix(&mut frame);
    // a picture that only starts later stands in for the gap before it, with the words of the time asked for
    let wanted = rescale(at_micros, MICROS, frame.time_base);
    if frame.pts > wanted + frame.duration.max(1) {
        frame.pts = wanted;
    }
    let mut graph = Graph::new()?;
    let (from, to) = graph.linear(
        &shape,
        frame.time_base,
        &extras,
        &format!("scale={width}:-2,format=rgb24"),
    )?;
    graph.push(from, &frame)?;
    graph.close(from, None);
    let mut picture = Frame::new();
    if !matches!(graph.pull(to, &mut picture, true)?, Pull::Frame) {
        return Err(Error::Ffmpeg("the picture could not be drawn".into()));
    }
    png(&picture)
}

fn png(picture: &Frame) -> Result<Vec<u8>> {
    let codec = mux::find_encoder("png")?;
    let mut encoder = CodecContext::new(codec)?;
    encoder.width = picture.width;
    encoder.height = picture.height;
    encoder.pix_fmt = graph::pixel_format(picture.format);
    encoder.time_base = rational(1, 25);
    // SAFETY: an encoder for this codec, fed one frame that matches it
    unsafe {
        ff::check(
            ffi::avcodec_open2(encoder.as_ptr(), codec, ptr::null_mut()),
            "Error while opening encoder png",
        )?;
        ff::check(
            ffi::avcodec_send_frame(encoder.as_ptr(), picture.as_ptr()),
            "Error encoding the picture",
        )?;
        ffi::avcodec_send_frame(encoder.as_ptr(), ptr::null());
        let packet = Packet::new();
        ff::check(
            ffi::avcodec_receive_packet(encoder.as_ptr(), packet.as_ptr()),
            "Error encoding the picture",
        )?;
        Ok(std::slice::from_raw_parts(packet.data, packet.size.max(0) as usize).to_vec())
    }
}
