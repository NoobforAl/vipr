//! What a file holds, read from its header and first packets.

use std::path::Path;

use ffmpeg_next::ffi;
use serde::{Deserialize, Serialize};

use crate::ff::{self, Input, seconds};
use crate::graph::{clockwise_degrees, display_width, stream_matrix};
use crate::{Cancel, Result};

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct AudioTrack {
    /// `title`, or OBS's `name`, or the handler name. Untrusted file metadata.
    pub title: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Probe {
    pub duration_secs: Option<f64>,
    /// Size of the picture as shown, in square pixels: the pixel shape and the rotation are already applied.
    /// 0 when there is no picture.
    pub width: u32,
    pub height: u32,
    pub fps: Option<f64>,
    /// Clockwise degrees the coded picture is turned by to show it: 0, 90, 180 or 270. Only for information,
    /// `width` and `height` already follow it, as do the frames of [`crate::VideoReader`].
    pub rotation: u32,
    /// A real video stream. Cover art doesn't count, matching `-map 0:V:0`.
    pub has_video: bool,
    /// Every audio track, in file order. The first is the one that is played and transcribed.
    pub audio_tracks: Vec<AudioTrack>,
}

impl Probe {
    pub fn has_audio(&self) -> bool {
        !self.audio_tracks.is_empty()
    }
}

/// Read what `path` holds. Touches the disk, so call it off the UI thread.
pub fn probe(path: &Path) -> Result<Probe> {
    let input = Input::open(path, &Cancel::new())?;
    let mut out = Probe {
        duration_secs: match input.context().duration {
            ffi::AV_NOPTS_VALUE => None,
            d if d <= 0 => None,
            d => Some(d as f64 / f64::from(ffi::AV_TIME_BASE)),
        },
        ..Probe::default()
    };
    if let Some(&index) = input.video_streams().first() {
        let stream = input.stream(index);
        // SAFETY: every stream has parameters
        let par = unsafe { &*stream.codecpar };
        out.has_video = true;
        let width = display_width(par.width.max(0), input.pixel_shape(index));
        (out.width, out.height) = (width.max(0) as u32, par.height.max(0) as u32);
        out.fps = [stream.avg_frame_rate, stream.r_frame_rate]
            .into_iter()
            .find(|r| ff::valid(*r))
            .map(|r| seconds(1, r));
        out.rotation = stream_matrix(stream)
            .map(|m| (clockwise_degrees(&m).round() as i64).rem_euclid(360) as u32)
            .unwrap_or(0);
        if out.rotation % 180 == 90 {
            std::mem::swap(&mut out.width, &mut out.height);
        }
    }
    out.audio_tracks = input
        .audio_streams()
        .into_iter()
        .map(|index| {
            let dict = input.stream(index).metadata;
            AudioTrack {
                title: ["title", "name", "handler_name"]
                    .iter()
                    .find_map(|key| ff::metadata(dict, key))
                    .map(|t| t.trim().to_string()),
            }
        })
        .collect();
    Ok(out)
}
