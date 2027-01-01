//! Design tokens and widget styles. Three layers of soft neutral grey: the window chrome (sidebar and title bar) is
//! the darkest, the page is a step lighter and the cards on it a step lighter again, so a card reads as raised without
//! a heavy edge. Corners are rounded the same way on buttons, inputs and cards, and there is one blue.

use iced::theme::Palette;
use iced::widget::{
    button, container, pick_list, progress_bar, scrollable, slider, text_editor, text_input,
};
use iced::{Background, Border, Color, Shadow, Theme, border};

#[derive(Clone, Copy, Debug)]
pub struct Tokens {
    pub dark: bool,
    /// The page behind the content.
    pub bg: Color,
    /// The window chrome: sidebar and title bar.
    pub surface: Color,
    /// Cards and dialogs: a step lighter than the page (white on a light page).
    pub raised: Color,
    pub hover: Color,
    /// Hairlines and tracks.
    pub rule: Color,
    /// The gap between panels.
    pub gutter: Color,
    /// Where something is typed, darker than the panel around it.
    pub well: Color,
    pub text: Color,
    pub muted: Color,
    pub faint: Color,
    /// Blue for text and icons on a panel.
    pub accent: Color,
    /// Blue to fill something with. Darker than `accent`, so `on_accent` reads on it.
    pub accent_fill: Color,
    pub on_accent: Color,
    pub ok: Color,
    pub warn: Color,
    pub bad: Color,
    pub bubble: Color,
}

const fn hex(v: u32) -> Color {
    Color::from_rgb8((v >> 16) as u8, (v >> 8) as u8, v as u8)
}

pub const DARK: Tokens = Tokens {
    dark: true,
    bg: hex(0x17171A),
    surface: hex(0x101012),
    raised: hex(0x1F1F23),
    hover: hex(0x2A2A30),
    rule: hex(0x2B2B31),
    gutter: hex(0x25252A),
    well: hex(0x111113),
    text: hex(0xE6E6EA),
    muted: hex(0xA6A6B0),
    faint: hex(0x8A8A95),
    accent: hex(0x6AA9FF),
    accent_fill: hex(0x2E6BEA),
    on_accent: hex(0xFFFFFF),
    ok: hex(0x7BCF95),
    warn: hex(0xE2BA55),
    bad: hex(0xE57A7A),
    bubble: hex(0x202024),
};

/// The same layers and blue, for a light window: a light grey page with white cards on it.
pub const LIGHT: Tokens = Tokens {
    dark: false,
    bg: hex(0xF6F6F8),
    surface: hex(0xECECF0),
    raised: hex(0xFFFFFF),
    hover: hex(0xE6E6EB),
    rule: hex(0xDEDEE4),
    gutter: hex(0xD4D4DB),
    well: hex(0xF1F1F5),
    text: hex(0x1C1C20),
    muted: hex(0x52525B),
    faint: hex(0x61616C),
    accent: hex(0x1D5FD1),
    accent_fill: hex(0x2E6BEA),
    on_accent: hex(0xFFFFFF),
    ok: hex(0x19703B),
    warn: hex(0x845D00),
    bad: hex(0xB1362C),
    bubble: hex(0xFFFFFF),
};

/// The player page in any app theme: dark, as an editor's panels are.
pub const PLAYER: Tokens = DARK;

pub const RADIUS_S: f32 = 6.0;
pub const RADIUS_M: f32 = 10.0;
pub const RADIUS_L: f32 = 14.0;
/// Buttons, inputs and pickers.
pub const RADIUS_CONTROL: f32 = 8.0;
pub const PILL: f32 = 999.0;

impl Tokens {
    pub fn theme(self) -> Theme {
        Theme::custom(
            if self.dark { "Dark" } else { "Light" },
            Palette {
                background: self.bg,
                text: self.text,
                primary: self.accent,
                success: self.ok,
                warning: self.warn,
                danger: self.bad,
            },
        )
    }

    /// Colour for speaker `i` (avatar, name, legend).
    pub fn speaker(self, i: usize) -> Color {
        const DARKS: [u32; 6] = [0x8AB4F8, 0x7BCF95, 0xE2BA55, 0xE59ACB, 0xB59BF0, 0x6FD0D0];
        const LIGHTS: [u32; 6] = [0x3563C0, 0x19703B, 0x845D00, 0xA33D80, 0x6B45C2, 0x1B7F86];
        hex(if self.dark {
            DARKS[i % 6]
        } else {
            LIGHTS[i % 6]
        })
    }
}

pub fn with_alpha(c: Color, a: f32) -> Color {
    Color { a, ..c }
}

pub fn mix(a: Color, b: Color, t: f32) -> Color {
    Color {
        r: a.r + (b.r - a.r) * t,
        g: a.g + (b.g - a.g) * t,
        b: a.b + (b.b - a.b) * t,
        a: a.a + (b.a - a.a) * t,
    }
}

fn outline(c: Color, radius: f32) -> Border {
    Border {
        color: c,
        width: 1.0,
        radius: border::radius(radius),
    }
}

/// The edge of anything that is clicked or typed into: lighter than a panel hairline, so it is seen at rest.
fn control_edge(t: Tokens) -> Color {
    mix(t.rule, t.faint, 0.45)
}

// ------------------------------------------------------------------ containers

/// Raised panel: the raised colour, hairline border.
pub fn card(t: Tokens) -> impl Fn(&Theme) -> container::Style {
    move |_| container::Style {
        background: Some(Background::Color(t.raised)),
        border: outline(t.rule, RADIUS_M),
        ..Default::default()
    }
}

/// A card floating over the page, so it is told apart from what's under it.
pub fn toast(t: Tokens) -> impl Fn(&Theme) -> container::Style {
    move |_| container::Style {
        background: Some(Background::Color(t.raised)),
        border: outline(t.rule, RADIUS_M),
        shadow: Shadow {
            color: Color::from_rgba(0.0, 0.0, 0.0, 0.45),
            offset: iced::Vector::new(0.0, 6.0),
            blur_radius: 20.0,
        },
        ..Default::default()
    }
}

pub fn panel(t: Tokens) -> impl Fn(&Theme) -> container::Style {
    move |_| container::Style {
        background: Some(Background::Color(t.surface)),
        border: Border {
            color: t.gutter,
            width: 1.0,
            radius: border::radius(0),
        },
        ..Default::default()
    }
}

pub fn bubble(t: Tokens) -> impl Fn(&Theme) -> container::Style {
    move |_| container::Style {
        background: Some(Background::Color(t.bubble)),
        border: outline(t.rule, RADIUS_M),
        ..Default::default()
    }
}

/// Small rounded label tinted with `color`.
pub fn chip(color: Color) -> impl Fn(&Theme) -> container::Style {
    move |_| container::Style {
        background: Some(Background::Color(with_alpha(color, 0.14))),
        border: Border {
            color: with_alpha(color, 0.35),
            width: 1.0,
            radius: border::radius(PILL),
        },
        ..Default::default()
    }
}

pub fn disc(color: Color) -> impl Fn(&Theme) -> container::Style {
    move |_| container::Style {
        background: Some(Background::Color(color)),
        border: Border {
            radius: border::radius(PILL),
            ..Default::default()
        },
        ..Default::default()
    }
}

pub fn rounded_fill(color: Color, radius: f32) -> impl Fn(&Theme) -> container::Style {
    move |_| container::Style {
        background: Some(Background::Color(color)),
        border: Border {
            radius: border::radius(radius),
            ..Default::default()
        },
        ..Default::default()
    }
}

pub fn scrim() -> impl Fn(&Theme) -> container::Style {
    |_| container::Style {
        background: Some(Background::Color(Color {
            a: 0.62,
            ..Color::BLACK
        })),
        ..Default::default()
    }
}

pub fn dialog(t: Tokens) -> impl Fn(&Theme) -> container::Style {
    move |_| container::Style {
        background: Some(Background::Color(t.raised)),
        border: outline(t.rule, RADIUS_L),
        shadow: Shadow {
            color: Color {
                a: 0.45,
                ..Color::BLACK
            },
            offset: iced::Vector::new(0.0, 12.0),
            blur_radius: 40.0,
        },
        ..Default::default()
    }
}

// ------------------------------------------------------------------ buttons

fn press_dim(c: Color, status: button::Status, t: Tokens) -> Color {
    match status {
        button::Status::Hovered => mix(c, if t.dark { Color::WHITE } else { Color::BLACK }, 0.10),
        button::Status::Pressed => mix(c, Color::BLACK, 0.12),
        _ => c,
    }
}

/// Filled accent button (main action).
pub fn primary(t: Tokens) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_, status| {
        if matches!(status, button::Status::Disabled) {
            return button::Style {
                background: Some(Background::Color(t.hover)),
                text_color: t.faint,
                border: Border {
                    radius: border::radius(RADIUS_CONTROL),
                    ..Default::default()
                },
                ..Default::default()
            };
        }
        button::Style {
            background: Some(Background::Color(press_dim(t.accent_fill, status, t))),
            text_color: t.on_accent,
            border: Border {
                radius: border::radius(RADIUS_CONTROL),
                ..Default::default()
            },
            ..Default::default()
        }
    }
}

/// Bordered button (secondary action).
pub fn outline_btn(t: Tokens) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_, status| {
        let (bg, fg) = match status {
            button::Status::Hovered => (Some(Background::Color(t.hover)), t.text),
            button::Status::Pressed => (Some(Background::Color(mix(t.hover, t.rule, 0.5))), t.text),
            button::Status::Disabled => (None, t.faint),
            button::Status::Active => (None, t.text),
        };
        // a disabled button keeps a dim edge
        let edge = match status {
            button::Status::Disabled => with_alpha(t.rule, 0.6),
            button::Status::Hovered | button::Status::Pressed => t.faint,
            button::Status::Active => control_edge(t),
        };
        button::Style {
            background: bg,
            text_color: fg,
            border: outline(edge, RADIUS_CONTROL),
            ..Default::default()
        }
    }
}

/// Borderless button that only shows a background on hover.
pub fn ghost(t: Tokens) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_, status| {
        let (bg, fg) = match status {
            button::Status::Hovered | button::Status::Pressed => {
                (Some(Background::Color(t.hover)), t.text)
            }
            button::Status::Disabled => (None, t.faint),
            button::Status::Active => (None, t.text),
        };
        button::Style {
            background: bg,
            text_color: fg,
            border: Border {
                radius: border::radius(RADIUS_CONTROL),
                ..Default::default()
            },
            ..Default::default()
        }
    }
}

/// Sidebar item; `active` shows the accent tint.
pub fn nav_item(t: Tokens, active: bool) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_, status| {
        let raised = active || matches!(status, button::Status::Hovered | button::Status::Pressed);
        let bg = raised.then_some(Background::Color(t.hover));
        button::Style {
            background: bg,
            text_color: if active { t.text } else { t.muted },
            border: Border {
                radius: border::radius(RADIUS_CONTROL),
                ..Default::default()
            },
            ..Default::default()
        }
    }
}

/// Segmented-control button. A disabled one is dimmed, its text as well as its edge.
pub fn segment(t: Tokens, selected: bool) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_, status| {
        let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
        let disabled = matches!(status, button::Status::Disabled);
        let (background, text_color, edge) = match (disabled, selected) {
            (true, true) => (t.hover, t.muted, with_alpha(t.rule, 0.6)),
            (true, false) => (
                Color::TRANSPARENT,
                with_alpha(t.faint, 0.6),
                with_alpha(t.rule, 0.6),
            ),
            (false, true) => (t.accent_fill, t.on_accent, t.accent_fill),
            (false, false) if hovered => (t.hover, t.muted, t.faint),
            (false, false) => (Color::TRANSPARENT, t.muted, control_edge(t)),
        };
        button::Style {
            background: Some(Background::Color(background)),
            text_color,
            border: outline(edge, RADIUS_CONTROL),
            ..Default::default()
        }
    }
}

/// The fill of a chosen [`choice_card`]: a light tint, so the card's text keeps its ordinary colours and still reads.
fn choice_fill(t: Tokens) -> Color {
    mix(t.bubble, t.accent_fill, 0.14)
}

/// A whole card that is clicked to choose it, such as one side of a comparison. The chosen one has a light accent
/// fill and a 2 px accent edge.
pub fn choice_card(t: Tokens, selected: bool) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_, status| {
        let (background, edge, width) = match status {
            _ if selected => (Some(choice_fill(t)), t.accent, 2.0),
            button::Status::Hovered | button::Status::Pressed => (Some(t.hover), t.faint, 1.0),
            button::Status::Disabled => (None, with_alpha(t.rule, 0.6), 1.0),
            button::Status::Active => (None, control_edge(t), 1.0),
        };
        button::Style {
            background: background.map(Background::Color),
            text_color: t.text,
            border: Border {
                color: edge,
                width,
                radius: border::radius(RADIUS_CONTROL),
            },
            ..Default::default()
        }
    }
}

// ------------------------------------------------------------------ player

/// Square toolbar button: nothing until hovered, tinted when `selected`.
pub fn flat(t: Tokens, selected: bool) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_, status| {
        let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
        let background = if selected {
            Some(Background::Color(with_alpha(t.accent_fill, 0.55)))
        } else if hovered {
            Some(Background::Color(t.hover))
        } else {
            None
        };
        button::Style {
            background,
            text_color: match status {
                button::Status::Disabled => t.faint,
                _ if selected || hovered => t.text,
                _ => t.muted,
            },
            border: Border {
                radius: border::radius(2),
                ..Default::default()
            },
            ..Default::default()
        }
    }
}

/// A labelled toolbar button that shows as a button at rest: a raised fill and a one pixel edge, so it is found
/// without hovering. `selected` tints it with the accent, as `flat` does.
pub fn action(t: Tokens, selected: bool) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_, status| {
        let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
        let disabled = matches!(status, button::Status::Disabled);
        let background = if selected {
            with_alpha(t.accent_fill, if hovered { 0.75 } else { 0.55 })
        } else if hovered {
            mix(t.hover, t.text, 0.12)
        } else if disabled {
            Color::TRANSPARENT
        } else {
            t.hover
        };
        button::Style {
            background: Some(Background::Color(background)),
            text_color: if disabled { t.faint } else { t.text },
            border: Border {
                color: if disabled {
                    with_alpha(t.rule, 0.6)
                } else if selected {
                    t.accent_fill
                } else {
                    mix(t.rule, t.faint, if hovered { 0.8 } else { 0.4 })
                },
                width: 1.0,
                radius: border::radius(RADIUS_S),
            },
            ..Default::default()
        }
    }
}

/// A flat fill with a one pixel edge.
pub fn flat_card(t: Tokens) -> impl Fn(&Theme) -> container::Style {
    move |_| container::Style {
        background: Some(Background::Color(t.bubble)),
        border: Border {
            color: t.rule,
            width: 1.0,
            radius: border::radius(2),
        },
        ..Default::default()
    }
}

/// The subtitle line on screen in the timeline.
pub fn current_line(t: Tokens, strength: f32) -> impl Fn(&Theme) -> container::Style {
    move |_| container::Style {
        background: Some(Background::Color(with_alpha(
            t.accent_fill,
            0.34 * strength,
        ))),
        border: Border {
            radius: border::radius(2),
            ..Default::default()
        },
        ..Default::default()
    }
}

/// A bar as tall as the widget with a thin marker. `filled` is the part already played.
fn bar_slider(
    filled: Color,
    rest: Color,
    edge: Color,
    marker: Color,
    marker_width: u16,
    height: f32,
) -> impl Fn(&Theme, slider::Status) -> slider::Style {
    move |_, _| slider::Style {
        rail: slider::Rail {
            backgrounds: (Background::Color(filled), Background::Color(rest)),
            width: height,
            border: Border {
                color: edge,
                width: 1.0,
                radius: border::radius(0),
            },
        },
        handle: slider::Handle {
            shape: slider::HandleShape::Rectangle {
                width: marker_width,
                border_radius: border::radius(0),
            },
            background: Background::Color(marker),
            border_width: 0.0,
            border_color: Color::TRANSPARENT,
        },
    }
}

/// `height` has to match the widget's: the rail is drawn at this height whatever the layout says.
pub fn seek_slider(t: Tokens, height: f32) -> impl Fn(&Theme, slider::Status) -> slider::Style {
    bar_slider(
        t.rule,
        t.surface,
        t.rule,
        t.accent,
        SEEK_MARKER_WIDTH,
        height,
    )
}

pub fn volume_slider(t: Tokens, height: f32) -> impl Fn(&Theme, slider::Status) -> slider::Style {
    bar_slider(
        with_alpha(t.accent_fill, 0.7),
        t.well,
        t.rule,
        t.accent,
        2,
        height,
    )
}

/// Width of the seek bar's marker. Ticks on the bar have to be inset by half of it to line up.
pub const SEEK_MARKER_WIDTH: u16 = 4;

/// Scrollbars: a track you can see and a thumb that stands out from it, brighter when the pointer is over it and in
/// the accent colour while it is dragged. The default ones are a dark grey on a dark panel and are hard to find.
pub fn scroll(t: Tokens) -> impl Fn(&Theme, scrollable::Status) -> scrollable::Style {
    move |theme, status| {
        let mut style = scrollable::default(theme, status);
        let thumb = match status {
            scrollable::Status::Dragged { .. } => t.accent,
            scrollable::Status::Hovered { .. } => t.faint,
            scrollable::Status::Active { .. } => mix(t.rule, t.faint, 0.6),
        };
        let rail = scrollable::Rail {
            background: Some(Background::Color(with_alpha(t.well, 0.7))),
            border: Border {
                radius: border::radius(4),
                ..Default::default()
            },
            scroller: scrollable::Scroller {
                background: Background::Color(thumb),
                border: Border {
                    radius: border::radius(4),
                    ..Default::default()
                },
            },
        };
        style.vertical_rail = rail;
        style.horizontal_rail = rail;
        style
    }
}

// ------------------------------------------------------------------ inputs

pub fn input(t: Tokens) -> impl Fn(&Theme, text_input::Status) -> text_input::Style {
    move |_, status| {
        let border_color = match status {
            text_input::Status::Focused { .. } => t.accent,
            text_input::Status::Hovered => t.faint,
            _ => control_edge(t),
        };
        text_input::Style {
            background: Background::Color(t.well),
            border: outline(border_color, RADIUS_CONTROL),
            icon: t.muted,
            placeholder: t.faint,
            value: t.text,
            selection: with_alpha(t.accent_fill, 0.55),
        }
    }
}

pub fn pick(t: Tokens) -> impl Fn(&Theme, pick_list::Status) -> pick_list::Style {
    move |_, status| {
        let border_color = match status {
            pick_list::Status::Opened { .. } => t.accent,
            pick_list::Status::Hovered => t.faint,
            pick_list::Status::Active => control_edge(t),
        };
        pick_list::Style {
            text_color: t.text,
            placeholder_color: t.faint,
            handle_color: t.muted,
            background: Background::Color(t.well),
            border: outline(border_color, RADIUS_CONTROL),
        }
    }
}

/// A multi-line box that is typed into, looking like [`input`].
pub fn editor(t: Tokens) -> impl Fn(&Theme, text_editor::Status) -> text_editor::Style {
    move |_, status| {
        let border_color = match status {
            text_editor::Status::Focused { .. } => t.accent,
            text_editor::Status::Hovered => t.faint,
            _ => control_edge(t),
        };
        text_editor::Style {
            background: Background::Color(t.well),
            border: outline(border_color, RADIUS_CONTROL),
            placeholder: t.faint,
            value: t.text,
            selection: with_alpha(t.accent_fill, 0.55),
        }
    }
}

/// The list that opens under a search box.
pub fn search_menu(t: Tokens) -> impl Fn(&Theme) -> iced::overlay::menu::Style {
    move |_| iced::overlay::menu::Style {
        background: Background::Color(t.raised),
        border: outline(t.rule, RADIUS_CONTROL),
        text_color: t.text,
        selected_text_color: t.on_accent,
        selected_background: Background::Color(t.accent_fill),
        shadow: iced::Shadow::default(),
    }
}

/// Thin outline circle (a step that has not started).
pub fn ring(color: Color) -> impl Fn(&Theme) -> container::Style {
    move |_| container::Style {
        border: Border {
            color,
            width: 1.5,
            radius: border::radius(PILL),
        },
        ..Default::default()
    }
}

/// Progress bar in a chosen colour.
pub fn bar_tint(t: Tokens, color: Color) -> impl Fn(&Theme) -> progress_bar::Style {
    move |_| progress_bar::Style {
        background: Background::Color(t.rule),
        bar: Background::Color(color),
        border: Border {
            radius: border::radius(PILL),
            ..Default::default()
        },
    }
}

pub fn bar(t: Tokens) -> impl Fn(&Theme) -> progress_bar::Style {
    move |_| progress_bar::Style {
        background: Background::Color(t.rule),
        bar: Background::Color(t.accent_fill),
        border: Border {
            radius: border::radius(PILL),
            ..Default::default()
        },
    }
}

// ------------------------------------------------------------------ window chrome

/// Title strip at the top of the window. Same colour as the sidebar, so strip + sidebar form one
/// L-shaped frame around the content (like the VS Code title bar and side bar).
pub fn strip(t: Tokens) -> impl Fn(&Theme) -> container::Style {
    move |_| container::Style {
        background: Some(Background::Color(t.surface)),
        ..Default::default()
    }
}

/// Sidebar: the strip colour, no border (a separate 1 px divider sits on its right edge).
/// `round_bottom_left` follows a rounded window corner.
pub fn sidebar(t: Tokens, round_bottom_left: bool) -> impl Fn(&Theme) -> container::Style {
    move |_| container::Style {
        background: Some(Background::Color(t.surface)),
        border: Border {
            radius: border::Radius::new(0).bottom_left(if round_bottom_left { 7.0 } else { 0.0 }),
            ..Default::default()
        },
        ..Default::default()
    }
}

pub fn divider(t: Tokens) -> impl Fn(&Theme) -> container::Style {
    move |_| container::Style {
        background: Some(Background::Color(t.gutter)),
        ..Default::default()
    }
}

/// One pixel frame around the window (only drawn when we draw the window chrome ourselves).
/// `radius` matches the system's rounded window corners (Windows 11), 0 otherwise.
pub fn window_frame(
    t: Tokens,
    draw_border: bool,
    radius: f32,
) -> impl Fn(&Theme) -> container::Style {
    move |_| container::Style {
        background: Some(Background::Color(t.bg)),
        border: Border {
            color: if draw_border {
                t.gutter
            } else {
                Color::TRANSPARENT
            },
            width: 1.0,
            radius: border::radius(radius),
        },
        ..Default::default()
    }
}

/// Minimize / maximize / close. Flat, square, full height; close turns red on hover.
pub fn win_button(t: Tokens, close: bool) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_, status| {
        let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
        let bg = if !hovered {
            None
        } else if close {
            Some(Background::Color(mix(t.bad, t.bg, 0.55)))
        } else {
            Some(Background::Color(t.hover))
        };
        button::Style {
            background: bg,
            text_color: t.text,
            border: Border::default(),
            ..Default::default()
        }
    }
}

/// Read-only text that can be selected: no background or border, a soft accent highlight for the selection.
pub fn selectable(t: Tokens) -> impl Fn(&Theme, text_editor::Status) -> text_editor::Style {
    move |_, _| text_editor::Style {
        background: Background::Color(Color::TRANSPARENT),
        border: Border {
            width: 0.0,
            radius: border::radius(0),
            color: Color::TRANSPARENT,
        },
        placeholder: t.faint,
        value: t.text,
        selection: with_alpha(t.accent_fill, 0.55),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn luminance(c: Color) -> f32 {
        let linear = |v: f32| {
            if v <= 0.039_28 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * linear(c.r) + 0.7152 * linear(c.g) + 0.0722 * linear(c.b)
    }

    fn contrast(a: Color, b: Color) -> f32 {
        let (x, y) = (luminance(a), luminance(b));
        (x.max(y) + 0.05) / (x.min(y) + 0.05)
    }

    /// 4.5 is the WCAG AA bar for small text, and most text in this app is small.
    #[test]
    fn every_kind_of_text_stays_readable_in_every_theme() {
        for (name, t) in [("dark", DARK), ("light", LIGHT), ("player", PLAYER)] {
            for (what, fg, bg) in [
                ("text on bg", t.text, t.bg),
                ("text on surface", t.text, t.surface),
                ("text on bubble", t.text, t.bubble),
                ("text on hover", t.text, t.hover),
                ("text in a well", t.text, t.well),
                ("muted on bg", t.muted, t.bg),
                ("muted on bubble", t.muted, t.bubble),
                ("faint on bg", t.faint, t.bg),
                ("faint on surface", t.faint, t.surface),
                ("text on raised", t.text, t.raised),
                ("muted on raised", t.muted, t.raised),
                ("muted on surface", t.muted, t.surface),
                ("faint on raised", t.faint, t.raised),
                ("accent on raised", t.accent, t.raised),
                ("ok on raised", t.ok, t.raised),
                ("warn on raised", t.warn, t.raised),
                ("bad on raised", t.bad, t.raised),
                ("accent on bg", t.accent, t.bg),
                ("accent on surface", t.accent, t.surface),
                ("button text on its fill", t.on_accent, t.accent_fill),
                ("ok on bg", t.ok, t.bg),
                ("warn on bg", t.warn, t.bg),
                ("bad on bg", t.bad, t.bg),
                ("text on a chosen card", t.text, choice_fill(t)),
                ("muted on a chosen card", t.muted, choice_fill(t)),
            ] {
                let ratio = contrast(fg, bg);
                assert!(ratio >= 4.5, "{name}: {what} is only {ratio:.2}");
            }
        }
    }
}
