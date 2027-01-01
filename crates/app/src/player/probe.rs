//! The choice of the player's output size and rate from what `media::probe` found in a recording.

use media::Probe;

/// Playback is capped at 1080p (either way round) and 30 fps, even for 60 fps recordings.
const MAX_LONG: f64 = 1920.0;
const MAX_SHORT: f64 = 1080.0;
const MAX_FPS: f64 = 30.0;
/// Used when the probe can't read a size. Wrong proportions beat no picture.
const FALLBACK_SIZE: (u32, u32) = (1280, 720);

/// Width, height and rate of the raw frames, kept in proportion. Sizes are even and at least 2, so
/// the `yuv420p` chroma planes are never empty.
pub fn output_format(probe: &Probe) -> (u32, u32, f64) {
    let (w, h) = match (probe.width, probe.height) {
        (0, _) | (_, 0) => FALLBACK_SIZE,
        size => size,
    };
    let (long, short) = (f64::from(w.max(h)), f64::from(w.min(h)));
    let scale = (MAX_LONG / long).min(MAX_SHORT / short).min(1.0);
    let even = |v: u32| ((f64::from(v) * scale).round() as u32 & !1).max(2);
    let fps = probe
        .fps
        .filter(|f| f.is_finite() && *f > 0.0)
        .unwrap_or(MAX_FPS)
        .min(MAX_FPS);
    (even(w), even(h), fps)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn video(width: u32, height: u32, fps: Option<f64>, rotation: u32) -> Probe {
        Probe {
            width,
            height,
            fps,
            rotation,
            has_video: true,
            ..Probe::default()
        }
    }

    #[test]
    fn output_is_capped_at_1080p30_and_keeps_proportions() {
        assert_eq!(
            output_format(&video(1920, 1080, Some(60.0), 0)),
            (1920, 1080, 30.0)
        );
        assert_eq!(
            output_format(&video(3840, 2160, Some(24.0), 0)),
            (1920, 1080, 24.0)
        );
        // a portrait picture (the probe gives the size as shown): the cap applies either way round
        assert_eq!(
            output_format(&video(2160, 3840, Some(30.0), 90)),
            (1080, 1920, 30.0)
        );
        // ultrawide: the long side decides
        assert_eq!(
            output_format(&video(3440, 1440, None, 0)),
            (1920, 804, 30.0)
        );
    }

    #[test]
    fn output_sizes_are_even_and_never_empty() {
        assert_eq!(
            output_format(&video(641, 361, Some(25.0), 0)),
            (640, 360, 25.0)
        );
        let (w, h, _) = output_format(&video(1, 1, Some(25.0), 0));
        assert_eq!((w, h), (2, 2));
        let (w, h, _) = output_format(&video(1920, 2, Some(25.0), 0));
        assert_eq!((w, h), (1920, 2));
        assert_eq!(output_format(&video(0, 0, None, 0)), (1280, 720, 30.0));
    }

    #[test]
    fn odd_rates_fall_back() {
        assert_eq!(output_format(&video(640, 360, Some(0.0), 0)).2, 30.0);
        assert_eq!(output_format(&video(640, 360, Some(f64::NAN), 0)).2, 30.0);
    }
}
