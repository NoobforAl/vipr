//! A button the keyboard can reach. It wraps iced's own button, so it looks and clicks the same, and adds what
//! iced's lacks: it takes part in Tab / Shift+Tab, shows a ring while it has focus, and Enter or Space presses it.
//!
//! Use `kbutton::button` where `iced::widget::button` was used; the builder methods are the same.

use std::cell::Cell;

use iced::advanced::layout::{self, Layout};
use iced::advanced::overlay;
use iced::advanced::renderer;
use iced::advanced::widget::operation::Focusable;
use iced::advanced::widget::{Operation, Tree, tree};
use iced::advanced::{Clipboard, Shell, Widget};
use iced::keyboard::{self, Key, key::Named};
use iced::widget::button::{self as native, Button};
use iced::{
    Border, Color, Element, Event, Length, Padding, Rectangle, Shadow, Size, Theme, Vector,
};
use iced::{Renderer, mouse};

thread_local! {
    /// While set, buttons built are left out of the Tab order: they sit under a dialog, where Tab must not go.
    static INERT: Cell<bool> = const { Cell::new(false) };
}

/// Runs `build` with every button it makes left out of the Tab order when `inert` is true.
pub fn while_inert<R>(inert: bool, build: impl FnOnce() -> R) -> R {
    let before = INERT.replace(inert);
    let built = build();
    INERT.set(before);
    built
}

/// A button. Same builder methods as iced's.
pub struct KButton<'a, M> {
    inner: Button<'a, M>,
    enabled: bool,
    focusable: bool,
}

pub fn button<'a, M: Clone + 'a>(content: impl Into<Element<'a, M>>) -> KButton<'a, M> {
    KButton {
        inner: Button::new(content),
        enabled: false,
        focusable: !INERT.get(),
    }
}

impl<'a, M: Clone + 'a> KButton<'a, M> {
    pub fn width(mut self, width: impl Into<Length>) -> Self {
        self.inner = self.inner.width(width);
        self
    }

    pub fn height(mut self, height: impl Into<Length>) -> Self {
        self.inner = self.inner.height(height);
        self
    }

    pub fn padding<P: Into<Padding>>(mut self, padding: P) -> Self {
        self.inner = self.inner.padding(padding);
        self
    }

    pub fn clip(mut self, clip: bool) -> Self {
        self.inner = self.inner.clip(clip);
        self
    }

    pub fn on_press(mut self, message: M) -> Self {
        self.enabled = true;
        self.inner = self.inner.on_press(message);
        self
    }

    pub fn on_press_maybe(mut self, message: Option<M>) -> Self {
        self.enabled = message.is_some();
        self.inner = self.inner.on_press_maybe(message);
        self
    }

    pub fn style(mut self, style: impl Fn(&Theme, native::Status) -> native::Style + 'a) -> Self {
        self.inner = self.inner.style(style);
        self
    }
}

impl<'a, M: Clone + 'a> From<KButton<'a, M>> for Element<'a, M> {
    fn from(button: KButton<'a, M>) -> Self {
        Element::new(Focus {
            child: button.inner.into(),
            enabled: button.enabled,
            focusable: button.focusable,
        })
    }
}

/// The wrapper that does the work: the button inside is untouched.
struct Focus<'a, M> {
    child: Element<'a, M>,
    enabled: bool,
    focusable: bool,
}

#[derive(Default)]
struct State {
    focused: bool,
}

impl Focusable for State {
    fn is_focused(&self) -> bool {
        self.focused
    }

    fn focus(&mut self) {
        self.focused = true;
    }

    fn unfocus(&mut self) {
        self.focused = false;
    }
}

impl<'a, M: Clone + 'a> Widget<M, Theme, Renderer> for Focus<'a, M> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<State>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(State::default())
    }

    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.child)]
    }

    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_ref(&self.child));
    }

    fn size(&self) -> Size<Length> {
        self.child.as_widget().size()
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        self.child
            .as_widget_mut()
            .layout(&mut tree.children[0], renderer, limits)
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &Renderer,
        operation: &mut dyn Operation,
    ) {
        if self.enabled && self.focusable {
            let state = tree.state.downcast_mut::<State>();
            operation.focusable(None, layout.bounds(), state);
        }
        self.child
            .as_widget_mut()
            .operate(&mut tree.children[0], layout, renderer, operation);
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
        let focused = tree.state.downcast_ref::<State>().focused;

        // Enter or Space on the focused button: give the button inside a click on itself. Each half goes
        // through a shell of its own, because the press captures the event and the release would be skipped.
        if let Event::Keyboard(keyboard::Event::KeyPressed { key, .. }) = event
            && focused
            && self.enabled
            && matches!(key.as_ref(), Key::Named(Named::Enter | Named::Space))
        {
            let on_it = mouse::Cursor::Available(layout.bounds().center());
            for click in [
                mouse::Event::ButtonPressed(mouse::Button::Left),
                mouse::Event::ButtonReleased(mouse::Button::Left),
            ] {
                let mut messages = Vec::new();
                let mut inner = Shell::new(&mut messages);
                self.child.as_widget_mut().update(
                    &mut tree.children[0],
                    &Event::Mouse(click),
                    layout,
                    on_it,
                    renderer,
                    clipboard,
                    &mut inner,
                    viewport,
                );
                for message in messages {
                    shell.publish(message);
                }
            }
            shell.request_redraw();
            shell.capture_event();
            return;
        }

        // a click anywhere hands the keyboard back to the mouse
        if focused && matches!(event, Event::Mouse(mouse::Event::ButtonPressed(_))) {
            tree.state.downcast_mut::<State>().focused = false;
            shell.request_redraw();
        }

        self.child.as_widget_mut().update(
            &mut tree.children[0],
            event,
            layout,
            cursor,
            renderer,
            clipboard,
            shell,
            viewport,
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
        self.child.as_widget().draw(
            &tree.children[0],
            renderer,
            theme,
            style,
            layout,
            cursor,
            viewport,
        );
        if self.enabled && tree.state.downcast_ref::<State>().focused {
            use iced::advanced::Renderer as _;
            renderer.fill_quad(
                renderer::Quad {
                    bounds: layout.bounds(),
                    border: Border {
                        // the text colour, so the ring shows on a blue button as well as a grey one
                        color: theme.palette().text,
                        width: 2.0,
                        radius: 4.0.into(),
                    },
                    shadow: Shadow::default(),
                    snap: false,
                },
                Color::TRANSPARENT,
            );
        }
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &Renderer,
    ) -> mouse::Interaction {
        self.child.as_widget().mouse_interaction(
            &tree.children[0],
            layout,
            cursor,
            viewport,
            renderer,
        )
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, M, Theme, Renderer>> {
        self.child.as_widget_mut().overlay(
            &mut tree.children[0],
            layout,
            renderer,
            viewport,
            translation,
        )
    }
}
