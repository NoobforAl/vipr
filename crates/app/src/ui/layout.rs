//! What changes in a narrow window: where things move to, and the row that carries on onto another line.

use iced::advanced::layout::{self, Layout};
use iced::advanced::widget::{Operation, Tree, tree};
use iced::advanced::{Clipboard, Shell, Widget, overlay, renderer};
use iced::widget::Row;
use iced::{Alignment, Element, Event, Length, Point, Rectangle, Renderer, Size, Theme, Vector};
use iced::{mouse, window};

use super::i18n;

/// Below this window width the sidebar goes away.
pub const NARROW_WINDOW: f32 = 760.0;
/// The sidebar and the line beside it.
pub const SIDEBAR: f32 = 243.0 + 1.0;
/// The widest a page of cards gets.
pub const PAGE_WIDTH: f32 = 980.0;
/// Below this width the marks panel goes under the video: beside it, too little picture is left.
pub const PANEL_BESIDE_FROM: f32 = 900.0;

/// The width a page has in a window `window` wide.
pub fn page_width(window: f32) -> f32 {
    if window < NARROW_WINDOW {
        window
    } else {
        window - SIDEBAR
    }
}

/// Where the player's marks panel goes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PlayerLayout {
    Beside,
    /// Under the video, this tall.
    Stacked(f32),
}

pub fn player_layout(page: Size) -> PlayerLayout {
    if page.width >= PANEL_BESIDE_FROM {
        PlayerLayout::Beside
    } else {
        PlayerLayout::Stacked((page.height * 0.36).clamp(150.0, 340.0))
    }
}

/// The transcript header's buttons need a line of their own, or they leave the file name no room.
pub fn stack_transcript_header(page: f32) -> bool {
    page < 700.0
}

/// A finished recording's buttons go under its summary instead of beside it.
pub fn stack_result_buttons(page: f32) -> bool {
    // the page's padding and the card's, on both sides
    page.min(PAGE_WIDTH) - 2.0 * (28.0 + 16.0) < 600.0
}

/// The review page's filters and "Use ... for undecided" buttons don't fit beside its title.
pub fn stack_review_header(page: f32) -> bool {
    page < 1100.0
}

/// A row of `items`, given in reading order, that carries on onto another line when it runs out of room. Right to left,
/// each line starts at the right edge and the first line holds the first items; reversing the items of a wrapping row
/// (as [`i18n::row`] does) would put the last items on the first line.
pub fn flow<'a, M: 'a>(items: Vec<Element<'a, M>>, spacing: f32, width: Length) -> Element<'a, M> {
    let line = Row::with_children(items)
        .spacing(spacing)
        .width(width)
        .align_y(Alignment::Center)
        .wrap()
        .vertical_spacing(spacing);
    Element::new(Mirror {
        child: line.into(),
        mirrored: i18n::rtl(),
    })
}

/// `node` with its children flipped left to right.
fn mirror(node: layout::Node) -> layout::Node {
    let size = node.size();
    let children = node
        .children()
        .iter()
        .map(|child| {
            let bounds = child.bounds();
            child
                .clone()
                .move_to(Point::new(size.width - bounds.x - bounds.width, bounds.y))
        })
        .collect();
    layout::Node::with_children(size, children)
}

/// Draws its child mirrored when `mirrored`. It takes no place of its own in the widget tree.
struct Mirror<'a, M> {
    child: Element<'a, M>,
    mirrored: bool,
}

impl<M> Widget<M, Theme, Renderer> for Mirror<'_, M> {
    fn tag(&self) -> tree::Tag {
        self.child.as_widget().tag()
    }

    fn state(&self) -> tree::State {
        self.child.as_widget().state()
    }

    fn children(&self) -> Vec<Tree> {
        self.child.as_widget().children()
    }

    fn diff(&self, tree: &mut Tree) {
        self.child.as_widget().diff(tree);
    }

    fn size(&self) -> Size<Length> {
        self.child.as_widget().size()
    }

    fn size_hint(&self) -> Size<Length> {
        self.child.as_widget().size_hint()
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        let node = self.child.as_widget_mut().layout(tree, renderer, limits);
        if self.mirrored { mirror(node) } else { node }
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &Renderer,
        operation: &mut dyn Operation,
    ) {
        self.child
            .as_widget_mut()
            .operate(tree, layout, renderer, operation);
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, M>,
        viewport: &Rectangle,
    ) {
        self.child.as_widget_mut().update(
            tree, event, layout, cursor, renderer, clipboard, shell, viewport,
        );
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut Renderer,
        theme: &Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        self.child
            .as_widget()
            .draw(tree, renderer, theme, style, layout, cursor, viewport);
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &Renderer,
    ) -> mouse::Interaction {
        self.child
            .as_widget()
            .mouse_interaction(tree, layout, cursor, viewport, renderer)
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, M, Theme, Renderer>> {
        self.child
            .as_widget_mut()
            .overlay(tree, layout, renderer, viewport, translation)
    }
}

/// Whether a window event starts or ends a file drag over the window: `Some(true)` while files hover over it.
pub fn file_drag(event: &window::Event) -> Option<bool> {
    match event {
        window::Event::FileHovered(_) => Some(true),
        window::Event::FilesHoveredLeft => Some(false),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mirrored_line_starts_at_the_right_and_keeps_its_lines() {
        let item = |x: f32, y: f32, w: f32| {
            layout::Node::new(Size::new(w, 10.0)).move_to(Point::new(x, y))
        };
        let line = layout::Node::with_children(
            Size::new(100.0, 26.0),
            vec![
                item(0.0, 0.0, 40.0),
                item(46.0, 0.0, 30.0),
                item(0.0, 16.0, 20.0),
            ],
        );
        let at: Vec<(f32, f32)> = mirror(line)
            .children()
            .iter()
            .map(|c| (c.bounds().x, c.bounds().y))
            .collect();
        assert_eq!(at, [(60.0, 0.0), (24.0, 0.0), (80.0, 16.0)]);
    }

    #[test]
    fn the_player_panel_goes_under_the_video_when_the_window_is_narrow() {
        assert_eq!(player_layout(Size::new(900.0, 600.0)), PlayerLayout::Beside);
        let under = player_layout(Size::new(899.0, 600.0));
        assert!(matches!(under, PlayerLayout::Stacked(h) if (h - 216.0).abs() < 0.01));
        // the smallest window, and a tall one
        assert_eq!(
            player_layout(Size::new(560.0, 400.0)),
            PlayerLayout::Stacked(150.0)
        );
        assert_eq!(
            player_layout(Size::new(800.0, 1400.0)),
            PlayerLayout::Stacked(340.0)
        );
    }

    #[test]
    fn narrow_pages_move_their_buttons_to_another_line() {
        assert_eq!(page_width(759.0), 759.0);
        assert_eq!(page_width(1040.0), 796.0);
        assert!(stack_transcript_header(560.0));
        assert!(!stack_transcript_header(page_width(1040.0)));
        assert!(stack_result_buttons(560.0));
        assert!(!stack_result_buttons(page_width(1040.0)));
        assert!(stack_review_header(page_width(1040.0)));
        assert!(!stack_review_header(page_width(1600.0)));
    }
}
