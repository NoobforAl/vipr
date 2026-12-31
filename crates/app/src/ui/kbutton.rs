//! A button the keyboard can reach. It wraps iced's own button, so it looks and clicks the same, and adds what
//! iced's lacks: it takes part in Tab / Shift+Tab, shows a ring while it has focus, and Enter or Space presses it.
//!
//! Use `kbutton::button` where `iced::widget::button` was used; the builder methods are the same.

use std::cell::Cell;
use std::rc::Rc;

use iced::advanced::layout::{self, Layout};
use iced::advanced::overlay;
use iced::advanced::renderer;
use iced::advanced::widget::operation::{Focusable, Scrollable, TextInput};
use iced::advanced::widget::{Id, Operation, Tree, tree};
use iced::advanced::{Clipboard, Shell, Widget};
use iced::keyboard::{self, Key, key::Named};
use iced::widget::button::{self as native, Button};
use iced::{
    Border, Color, Element, Event, Length, Padding, Rectangle, Shadow, Size, Theme, Vector,
};
use iced::{Renderer, mouse};

/// Builds a page or dialog, and when `inert` is true leaves everything in it that takes the keyboard (buttons, text
/// inputs, editors) out of the Tab order: it sits under a dialog, where Tab must not go.
pub fn while_inert<'a, M: 'a>(
    inert: bool,
    build: impl FnOnce() -> Element<'a, M>,
) -> Element<'a, M> {
    // wrapped either way, so opening a dialog doesn't change the widget tree and reset what is under it
    Element::new(Inert {
        child: build(),
        inert,
    })
}

/// The wrapper of [`while_inert`]. It has no state of its own and takes no place in the widget tree.
struct Inert<'a, M> {
    child: Element<'a, M>,
    inert: bool,
}

/// Passes an operation on, except for what would give a widget the keyboard.
struct NoFocus<'a> {
    inner: &'a mut dyn Operation,
}

impl Operation for NoFocus<'_> {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
        self.inner
            .traverse(&mut |inner| operate(&mut NoFocus { inner }));
    }

    fn container(&mut self, id: Option<&Id>, bounds: Rectangle) {
        self.inner.container(id, bounds);
    }

    fn scrollable(
        &mut self,
        id: Option<&Id>,
        bounds: Rectangle,
        content_bounds: Rectangle,
        translation: Vector,
        state: &mut dyn Scrollable,
    ) {
        self.inner
            .scrollable(id, bounds, content_bounds, translation, state);
    }

    fn focusable(&mut self, _id: Option<&Id>, _bounds: Rectangle, state: &mut dyn Focusable) {
        // what had the keyboard when the dialog opened gives it up, too
        state.unfocus();
    }

    fn text_input(&mut self, _id: Option<&Id>, _bounds: Rectangle, _state: &mut dyn TextInput) {}

    fn text(&mut self, id: Option<&Id>, bounds: Rectangle, text: &str) {
        self.inner.text(id, bounds, text);
    }

    fn custom(&mut self, id: Option<&Id>, bounds: Rectangle, state: &mut dyn std::any::Any) {
        self.inner.custom(id, bounds, state);
    }
}

impl<M> Widget<M, Theme, Renderer> for Inert<'_, M> {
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
        self.child.as_widget_mut().layout(tree, renderer, limits)
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &Renderer,
        operation: &mut dyn Operation,
    ) {
        let child = self.child.as_widget_mut();
        if self.inert {
            child.operate(tree, layout, renderer, &mut NoFocus { inner: operation });
        } else {
            child.operate(tree, layout, renderer, operation);
        }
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

/// A button. Same builder methods as iced's.
pub struct KButton<'a, M> {
    inner: Button<'a, M>,
    enabled: bool,
    /// The colour of the focus ring: the text colour the button was last drawn with.
    ring: Rc<Cell<Option<Color>>>,
}

pub fn button<'a, M: Clone + 'a>(content: impl Into<Element<'a, M>>) -> KButton<'a, M> {
    KButton {
        inner: Button::new(content),
        enabled: false,
        ring: Rc::default(),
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
        let ring = Rc::clone(&self.ring);
        self.inner = self.inner.style(move |theme, status| {
            let drawn = style(theme, status);
            ring.set(Some(drawn.text_color));
            drawn
        });
        self
    }
}

impl<'a, M: Clone + 'a> From<KButton<'a, M>> for Element<'a, M> {
    fn from(button: KButton<'a, M>) -> Self {
        Element::new(Focus {
            child: button.inner.into(),
            enabled: button.enabled,
            ring: button.ring,
        })
    }
}

/// The wrapper that does the work: the button inside is untouched.
struct Focus<'a, M> {
    child: Element<'a, M>,
    enabled: bool,
    ring: Rc<Cell<Option<Color>>>,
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
        if self.enabled {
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
                        // The button's own text colour: it shows on a blue button as well as a grey one, and on the
                        // always dark player page, where the app theme's text colour is near black in a light app.
                        color: self.ring.get().unwrap_or(theme.palette().text),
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
