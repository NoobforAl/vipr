//! Line icons (24x24, stroke only). Shapes follow the Lucide set (ISC licence). The SVG widget tints
//! them with the colour we pass, so the stroke colour inside the file does not matter.

use crate::i18n::{container, row, text};
use iced::widget::canvas::{LineCap, Path, Stroke, path};
use iced::widget::{canvas, svg, tooltip};
use iced::{Color, Element, Length, Radians, Rectangle, mouse};

use crate::theme::{self, Tokens};

macro_rules! icon_src {
    ($body:expr) => {
        concat!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="white" "#,
            r#"stroke-width="2" stroke-linecap="round" stroke-linejoin="round">"#,
            $body,
            "</svg>"
        )
    };
}

pub const PLUS: &str = icon_src!(r#"<path d="M12 5v14M5 12h14"/>"#);
pub const X: &str = icon_src!(r#"<path d="M18 6 6 18M6 6l12 12"/>"#);
pub const CHECK: &str = icon_src!(r#"<path d="M20 6 9 17l-5-5"/>"#);
pub const CHEVRON_DOWN: &str = icon_src!(r#"<path d="m6 9 6 6 6-6"/>"#);
pub const CHEVRON_UP: &str = icon_src!(r#"<path d="m18 15-6-6-6 6"/>"#);
pub const ARROW_LEFT: &str = icon_src!(r#"<path d="M19 12H5M12 19l-7-7 7-7"/>"#);
pub const DOWNLOAD: &str =
    icon_src!(r#"<path d="M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4M7 10l5 5 5-5M12 15V3"/>"#);
pub const FOLDER: &str = icon_src!(
    r#"<path d="M20 20a2 2 0 0 0 2-2V8a2 2 0 0 0-2-2h-7.9a2 2 0 0 1-1.69-.9L9.6 3.9A2 2 0 0 0 7.93 3H4a2 2 0 0 0-2 2v13a2 2 0 0 0 2 2Z"/>"#
);
pub const VIDEO: &str = icon_src!(
    r#"<path d="m16 13 5.22 3.48a.5.5 0 0 0 .78-.42V7.87a.5.5 0 0 0-.75-.43L16 10.5"/><rect x="2" y="6" width="14" height="12" rx="2"/>"#
);
pub const SLIDERS: &str = icon_src!(
    r#"<path d="M4 21v-7M4 10V3M12 21v-9M12 8V3M20 21v-5M20 12V3M2 14h4M10 8h4M18 16h4"/>"#
);
pub const AUDIO: &str = icon_src!(r#"<path d="M2 10v3M6 6v11M10 3v18M14 8v7M18 5v13M22 10v3"/>"#);
pub const PLAY: &str = icon_src!(r#"<polygon points="6 3 20 12 6 21 6 3"/>"#);
pub const FILE_TEXT: &str = icon_src!(
    r#"<path d="M15 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V7Z"/><path d="M14 2v4a2 2 0 0 0 2 2h4M10 9H8M16 13H8M16 17H8"/>"#
);
pub const SPARKLES: &str = icon_src!(
    r#"<path d="M9.94 15.5A2 2 0 0 0 8.5 14.06l-6.14-1.58a.5.5 0 0 1 0-.96L8.5 9.94A2 2 0 0 0 9.94 8.5l1.58-6.14a.5.5 0 0 1 .96 0L14.06 8.5A2 2 0 0 0 15.5 9.94l6.14 1.58a.5.5 0 0 1 0 .96L15.5 14.06a2 2 0 0 0-1.44 1.44l-1.58 6.14a.5.5 0 0 1-.96 0z"/>"#
);
pub const COPY: &str = icon_src!(
    r#"<rect x="8" y="8" width="14" height="14" rx="2"/><path d="M4 16c-1.1 0-2-.9-2-2V4c0-1.1.9-2 2-2h10c1.1 0 2 .9 2 2"/>"#
);
pub const CPU: &str = icon_src!(
    r#"<rect x="4" y="4" width="16" height="16" rx="2"/><rect x="9" y="9" width="6" height="6"/><path d="M15 2v2M15 20v2M2 15h2M2 9h2M20 15h2M20 9h2M9 2v2M9 20v2"/>"#
);
pub const INFO: &str =
    icon_src!(r#"<circle cx="12" cy="12" r="9"/><path d="M12 16v-5M12 8h.01"/>"#);
pub const ALERT: &str =
    icon_src!(r#"<circle cx="12" cy="12" r="10"/><path d="M12 8v4M12 16h.01"/>"#);
pub const MIC: &str = icon_src!(
    r#"<path d="M12 2a3 3 0 0 0-3 3v7a3 3 0 0 0 6 0V5a3 3 0 0 0-3-3Z"/><path d="M19 10v2a7 7 0 0 1-14 0v-2M12 19v3"/>"#
);
pub const USERS: &str = icon_src!(
    r#"<path d="M16 21v-2a4 4 0 0 0-4-4H6a4 4 0 0 0-4 4v2M22 21v-2a4 4 0 0 0-3-3.87M16 3.13a4 4 0 0 1 0 7.75"/><circle cx="9" cy="7" r="4"/>"#
);
pub const SAVE: &str = icon_src!(
    r#"<path d="M15.2 3a2 2 0 0 1 1.4.6l3.8 3.8a2 2 0 0 1 .6 1.4V19a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2zM17 21v-7a1 1 0 0 0-1-1H8a1 1 0 0 0-1 1v7M7 3v4a1 1 0 0 0 1 1h7"/>"#
);
pub const SAVE_AS: &str = icon_src!(
    r#"<path d="M10 2v3a1 1 0 0 0 1 1h5M18 18v-6a1 1 0 0 0-1-1h-6a1 1 0 0 0-1 1v6M18 22H4a2 2 0 0 1-2-2V6M8 18a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h9.17a2 2 0 0 1 1.42.59l2.82 2.82A2 2 0 0 1 22 6.83V16a2 2 0 0 1-2 2z"/>"#
);
pub const CLOCK: &str = icon_src!(r#"<circle cx="12" cy="12" r="10"/><path d="M12 6v6l4 2"/>"#);
pub const UNDO: &str = icon_src!(r#"<path d="M9 14 4 9l5-5M4 9h10.5a5.5 5.5 0 0 1 0 11H11"/>"#);
pub const REDO: &str = icon_src!(r#"<path d="m15 14 5-5-5-5M20 9H9.5a5.5 5.5 0 0 0 0 11H13"/>"#);
pub const HISTORY: &str = icon_src!(
    r#"<path d="M3 12a9 9 0 1 0 9-9 9.75 9.75 0 0 0-6.74 2.74L3 8M3 3v5h5M12 7v5l4 2"/>"#
);
pub const RESTORE: &str =
    icon_src!(r#"<path d="M3 12a9 9 0 1 0 9-9 9.75 9.75 0 0 0-6.74 2.74L3 8M3 3v5h5"/>"#);
pub const FILE_PLUS: &str = icon_src!(
    r#"<path d="M15 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V7ZM14 2v4a2 2 0 0 0 2 2h4M9 15h6M12 18v-6"/>"#
);
pub const FOLDER_OPEN: &str = icon_src!(
    r#"<path d="m6 14 1.5-2.9A2 2 0 0 1 9.24 10H20a2 2 0 0 1 1.94 2.5l-1.54 6a2 2 0 0 1-1.95 1.5H4a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h3.9a2 2 0 0 1 1.69.9l.81 1.2a2 2 0 0 0 1.67.9H18a2 2 0 0 1 2 2v2"/>"#
);
pub const TRASH: &str = icon_src!(
    r#"<path d="M3 6h18M19 6v14c0 1-1 2-2 2H7c-1 0-2-1-2-2V6M8 6V4c0-1 1-2 2-2h4c1 0 2 1 2 2v2"/>"#
);
pub const LANGUAGES: &str =
    icon_src!(r#"<path d="m5 8 6 6M4 14l6-6 2-3M2 5h12M7 2h1M22 22l-5-10-5 10M14 18h6"/>"#);
pub const CAPTIONS: &str = icon_src!(
    r#"<rect x="3" y="5" width="18" height="14" rx="2"/><path d="M7 15h4M15 15h2M7 11h2M13 11h4"/>"#
);
pub const FILM: &str = icon_src!(
    r#"<rect x="3" y="3" width="18" height="18" rx="2"/><path d="M7 3v18M3 7.5h4M3 12h18M3 16.5h4M17 3v18M17 7.5h4M17 16.5h4"/>"#
);
pub const LIST: &str =
    icon_src!(r#"<path d="M3 12h.01M3 18h.01M3 6h.01M8 12h13M8 18h13M8 6h13"/>"#);
pub const SUN: &str = icon_src!(
    r#"<circle cx="12" cy="12" r="4"/><path d="M12 2v2M12 20v2M4.93 4.93l1.41 1.41M17.66 17.66l1.41 1.41M2 12h2M20 12h2M6.34 17.66l-1.41 1.41M19.07 4.93l-1.41 1.41"/>"#
);
pub const MOON: &str = icon_src!(r#"<path d="M12 3a6 6 0 0 0 9 9 9 9 0 1 1-9-9Z"/>"#);
pub const MONITOR: &str =
    icon_src!(r#"<rect x="2" y="3" width="20" height="14" rx="2"/><path d="M8 21h8M12 17v4"/>"#);

// The player page: Phosphor Icons (MIT licence, assets/icons/phosphor/LICENSE).
pub const PLAY_SOLID: &str = include_str!("../../../../assets/icons/phosphor/play-fill.svg");
pub const PAUSE: &str = include_str!("../../../../assets/icons/phosphor/pause-fill.svg");
pub const STOP: &str = include_str!("../../../../assets/icons/phosphor/stop-fill.svg");
pub const SKIP_BACK: &str = include_str!("../../../../assets/icons/phosphor/skip-back-fill.svg");
pub const SKIP_FORWARD: &str =
    include_str!("../../../../assets/icons/phosphor/skip-forward-fill.svg");
pub const REWIND: &str = include_str!("../../../../assets/icons/phosphor/rewind-fill.svg");
pub const FAST_FORWARD: &str =
    include_str!("../../../../assets/icons/phosphor/fast-forward-fill.svg");
pub const VOLUME: &str = include_str!("../../../../assets/icons/phosphor/speaker-high-fill.svg");
pub const VOLUME_OFF: &str = include_str!("../../../../assets/icons/phosphor/speaker-x-fill.svg");
pub const FLAG: &str = include_str!("../../../../assets/icons/phosphor/flag.svg");
pub const FLAG_SOLID: &str = include_str!("../../../../assets/icons/phosphor/flag-fill.svg");
pub const MARK_PLUS: &str = include_str!("../../../../assets/icons/phosphor/plus.svg");
pub const CLOSE: &str = include_str!("../../../../assets/icons/phosphor/x.svg");
pub const BACK: &str = include_str!("../../../../assets/icons/phosphor/arrow-left.svg");
pub const BOOKMARK: &str = include_str!("../../../../assets/icons/phosphor/bookmark-simple.svg");
pub const REFRESH: &str = include_str!("../../../../assets/icons/phosphor/arrow-clockwise.svg");
pub const FOLLOW: &str = include_str!("../../../../assets/icons/phosphor/crosshair-simple.svg");

// Window buttons (minimize / maximize / restore / close). A separate 10 x 10 grid with 1 px strokes:
// the same proportions as the Windows caption glyphs, and much crisper than the 24 px line icons at this size.
macro_rules! win_src {
    ($body:expr) => {
        concat!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10" fill="none" stroke="white" "#,
            r#"stroke-width="1.1" stroke-linecap="round" stroke-linejoin="round">"#,
            $body,
            "</svg>"
        )
    };
}

pub const WIN_MINIMIZE: &str = win_src!(r#"<path d="M0.5 5.5h9"/>"#);
pub const WIN_MAXIMIZE: &str =
    win_src!(r#"<rect x="0.55" y="0.55" width="8.9" height="8.9" rx="1.4"/>"#);
pub const WIN_RESTORE: &str = win_src!(
    r#"<path d="M2.6 2.5V2A1.45 1.45 0 0 1 4.05.55H8A1.45 1.45 0 0 1 9.45 2V6A1.45 1.45 0 0 1 8 7.45H7.5"/><rect x="0.55" y="2.55" width="6.9" height="6.9" rx="1.4"/>"#
);
pub const WIN_CLOSE: &str = win_src!(r#"<path d="M0.9 0.9 9.1 9.1M9.1 0.9 0.9 9.1"/>"#);

/// Draw an icon `size` px wide, tinted `color`. A back arrow points the other way in a right-to-left interface.
pub fn icon<'a, M: 'a>(src: &'static str, size: f32, color: Color) -> Element<'a, M> {
    let backwards = std::ptr::eq(src, ARROW_LEFT) || std::ptr::eq(src, BACK);
    let turn = if backwards && crate::i18n::rtl() {
        std::f32::consts::PI
    } else {
        0.0
    };
    svg(svg::Handle::from_memory(src.as_bytes()))
        .width(Length::Fixed(size))
        .height(Length::Fixed(size))
        .style(move |_, _| svg::Style { color: Some(color) })
        .rotation(iced::Rotation::Floating(iced::Radians(turn)))
        .into()
}

/// What a button with words shows: `src` before `label`, tinted as the words are (`color`, which for a disabled
/// button is the faint one). Mirrored with the rest of a right-to-left interface.
pub fn labelled<'a, M: 'a>(
    src: &'static str,
    label: impl iced::widget::text::IntoFragment<'a>,
    size: f32,
    color: Color,
) -> Element<'a, M> {
    row![icon(src, size + 1.0, color), text(label).size(size)]
        .spacing(6)
        .align_y(iced::Alignment::Center)
        .into()
}

/// Where the spinner's arc starts and ends after `clock` seconds, in radians clockwise from 12 o'clock.
///
/// The whole spinner turns steadily while, in each cycle, the arc's head runs ahead (the arc grows) and then its
/// tail catches up (the arc shrinks), as the Material and Fluent spinners do. Each cycle starts where the last one
/// stopped, so the arc never jumps.
pub fn arc_span(clock: f32) -> (f32, f32) {
    use std::f32::consts::{FRAC_PI_2, TAU};
    /// One grow and one shrink, in seconds.
    const CYCLE: f32 = 1.5;
    /// Shortest and longest arc: about 20 and 270 degrees.
    const SHORTEST: f32 = 0.35;
    const LONGEST: f32 = 4.7;
    /// Seconds for one steady turn of the whole spinner.
    const TURN: f32 = 2.2;

    let grow = LONGEST - SHORTEST;
    let smooth = |x: f32| x * x * (3.0 - 2.0 * x);
    let cycles = clock.max(0.0) / CYCLE;
    let done = cycles.floor();
    let p = cycles - done;
    let (tail, head) = if p < 0.5 {
        (0.0, SHORTEST + grow * smooth(p * 2.0))
    } else {
        (grow * smooth((p - 0.5) * 2.0), LONGEST)
    };
    // Every finished cycle leaves the tail `grow` further on; fold that into one turn to keep the numbers small.
    let base = (clock.max(0.0) * TAU / TURN + done * grow) % TAU - FRAC_PI_2;
    (base + tail, base + head)
}

/// An info mark that shows `tip` on hover: help that is there when wanted and out of the way otherwise.
pub fn info_tip<'a, M: 'a>(tip: &'a str, t: Tokens) -> Element<'a, M> {
    tooltip(
        icon(INFO, 14.0, t.faint),
        container(text(tip).size(12).color(t.text))
            .padding([6, 10])
            .max_width(320)
            .style(theme::toast(t)),
        tooltip::Position::Bottom,
    )
    .gap(6)
    .into()
}

/// `content` (an icon-only button, say) with `tip` shown under it on hover, so a button with no words still says what
/// it does.
pub fn tip<'a, M: 'a>(
    content: impl Into<Element<'a, M>>,
    tip: &'a str,
    t: Tokens,
) -> Element<'a, M> {
    tooltip(
        content,
        container(text(tip).size(12).color(t.text))
            .padding([4, 8])
            .style(theme::toast(t)),
        tooltip::Position::Bottom,
    )
    .gap(6)
    .into()
}

/// The loading spinner as it is after `clock` seconds: a faint track with an arc running round it (call again with
/// a later clock to animate it). Drawn as vector paths, so it stays sharp at any size and screen scale.
pub fn spinner<'a, M: 'a>(clock: f32, size: f32, color: Color) -> Element<'a, M> {
    canvas(Spinner { clock, color })
        .width(Length::Fixed(size))
        .height(Length::Fixed(size))
        .into()
}

struct Spinner {
    clock: f32,
    color: Color,
}

impl<M> canvas::Program<M> for Spinner {
    type State = ();

    fn draw(
        &self,
        _state: &(),
        renderer: &iced::Renderer,
        _theme: &iced::Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<canvas::Geometry> {
        let mut frame = canvas::Frame::new(renderer, bounds.size());
        let size = bounds.width.min(bounds.height);
        // About 1/9 of the size: 2 px at 18 px, the weight of the line icons next to it.
        let width = (size / 9.0).max(1.5);
        let radius = (size - width) / 2.0;
        let center = frame.center();
        frame.stroke(
            &Path::circle(center, radius),
            Stroke::default()
                .with_color(theme::with_alpha(self.color, 0.2))
                .with_width(width),
        );
        let (start, end) = arc_span(self.clock);
        let arc = Path::new(|b| {
            b.arc(path::Arc {
                center,
                radius,
                start_angle: Radians(start),
                end_angle: Radians(end),
            });
        });
        frame.stroke(
            &arc,
            Stroke::default()
                .with_color(self.color)
                .with_width(width)
                .with_line_cap(LineCap::Round),
        );
        vec![frame.into_geometry()]
    }
}

#[cfg(test)]
mod tests {
    use super::arc_span;

    #[test]
    fn the_arc_never_jumps_and_stays_between_its_shortest_and_longest() {
        let step = 1.0 / 240.0;
        let mut last = arc_span(0.0);
        for i in 1..(240 * 10) {
            let now = arc_span(i as f32 * step);
            let length = now.1 - now.0;
            assert!(
                (0.3..=4.75).contains(&length),
                "length {length} at frame {i}"
            );
            // Compare both ends on the circle, so the fold back into one turn doesn't count as a jump.
            for (a, b) in [(last.0, now.0), (last.1, now.1)] {
                let moved = (b - a).rem_euclid(std::f32::consts::TAU);
                let moved = moved.min(std::f32::consts::TAU - moved);
                assert!(moved < 0.1, "an end moved {moved} rad at frame {i}");
            }
            last = now;
        }
    }
}
