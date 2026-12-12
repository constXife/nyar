//! Custom widget-anchored popup overlay for `nyar-cosmic`.
//!
//! Replaces `cosmic::widget::popover` to fix three real-world desktop issues:
//! 1. Supports edge-aligned placements (`BottomEnd` under `⋯`, `TopStart` above
//!    `+`/`☺`) and exact widget-local right-click (`AtCursor`) with automatic
//!    flipping & viewport clamping.
//! 2. Properly fires `on_close` on outside click and `Escape` even when modal
//!    (in `libcosmic::widget::popover`, `modal(true)` suppresses `on_close`).
//! 3. Uses iced's native `Layout` + `translation` + overlay `bounds`, so it is
//!    100% immune to window resizing, maximizing, COSMIC headerbar height, and
//!    scroll offsets.

use cosmic::Element;
use cosmic::iced::advanced::layout::{self, Layout};
use cosmic::iced::advanced::overlay;
use cosmic::iced::advanced::renderer;
use cosmic::iced::advanced::widget::{self as adv_widget, Operation, Tree, tree};
use cosmic::iced::advanced::{Clipboard, Shell, Widget};
use cosmic::iced::{
    Background, Border, Color, Event, Length, Point, Rectangle, Shadow, Size, Vector, keyboard,
    mouse, touch,
};
use cosmic::widget;

use crate::message::Message;

const VIEWPORT_MARGIN: f32 = 8.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PopupPlacement {
    /// Right-aligned below the anchor widget (flips above if near bottom).
    BottomEnd { gap: f32 },
    /// Left-aligned above the anchor widget (flips below if near top).
    TopStart { gap: f32 },
    /// Anchored at the exact widget-local point of the last right-click.
    AtCursor,
}

#[derive(Debug, Default)]
struct PopupState {
    cursor_offset: Option<Vector>,
}

/// Wraps `anchor` so that when `popup_content` is `Some`, it renders as a
/// floating Z-layered card positioned relative to `anchor` (or the exact
/// right-click cursor point for `PopupPlacement::AtCursor`).
pub fn anchored_popup<'a>(
    anchor: impl Into<Element<'a, Message>>,
    popup_content: Option<Element<'a, Message>>,
    placement: PopupPlacement,
    modal: bool,
    on_close: Option<Message>,
) -> Element<'a, Message> {
    AnchoredPopup {
        content: anchor.into(),
        popup: popup_content,
        placement,
        modal,
        on_close,
        on_right_click: None,
    }
    .into()
}

/// Wraps `anchor` with right-click detection that captures the exact
/// widget-local click position and opens `popup_content` right at the cursor.
pub fn context_menu_popup<'a>(
    anchor: impl Into<Element<'a, Message>>,
    popup_content: Option<Element<'a, Message>>,
    on_right_click: Message,
    on_close: Message,
) -> Element<'a, Message> {
    AnchoredPopup {
        content: anchor.into(),
        popup: popup_content,
        placement: PopupPlacement::AtCursor,
        modal: true,
        on_close: Some(on_close),
        on_right_click: Some(on_right_click),
    }
    .into()
}

struct AnchoredPopup<'a> {
    content: Element<'a, Message>,
    popup: Option<Element<'a, Message>>,
    placement: PopupPlacement,
    modal: bool,
    on_close: Option<Message>,
    on_right_click: Option<Message>,
}

impl Widget<Message, cosmic::Theme, cosmic::Renderer> for AnchoredPopup<'_> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<PopupState>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(PopupState::default())
    }

    fn children(&self) -> Vec<Tree> {
        if let Some(popup) = &self.popup {
            vec![Tree::new(&self.content), Tree::new(popup)]
        } else {
            vec![Tree::new(&self.content)]
        }
    }

    fn diff(&mut self, tree: &mut Tree) {
        if let Some(popup) = &mut self.popup {
            tree.diff_children(&mut [&mut self.content, popup]);
        } else {
            tree.diff_children(&mut [&mut self.content]);
        }
    }

    fn size(&self) -> Size<Length> {
        self.content.as_widget().size()
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &cosmic::Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        self.content
            .as_widget_mut()
            .layout(&mut tree.children[0], renderer, limits)
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &cosmic::Renderer,
        operation: &mut dyn Operation,
    ) {
        if self.modal && self.popup.is_some() {
            return;
        }
        self.content
            .as_widget_mut()
            .operate(&mut tree.children[0], layout, renderer, operation);
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &cosmic::Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        viewport: &Rectangle,
    ) {
        if let Some(on_right) = &self.on_right_click
            && matches!(
                event,
                Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Right))
            )
            && let Some(pos) = cursor.position_over(layout.bounds())
        {
            let state = tree.state.downcast_mut::<PopupState>();
            state.cursor_offset = Some(pos - layout.bounds().position());
            shell.publish(on_right.clone());
            shell.capture_event();
            return;
        }

        self.content.as_widget_mut().update(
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

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &cosmic::Renderer,
    ) -> mouse::Interaction {
        self.content.as_widget().mouse_interaction(
            &tree.children[0],
            layout,
            cursor,
            viewport,
            renderer,
        )
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut cosmic::Renderer,
        theme: &cosmic::Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        self.content.as_widget().draw(
            &tree.children[0],
            renderer,
            theme,
            style,
            layout,
            cursor,
            viewport,
        );
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &cosmic::Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, Message, cosmic::Theme, cosmic::Renderer>> {
        if let Some(popup) = &mut self.popup {
            let bounds = layout.bounds();
            let anchor_rect = Rectangle {
                x: (bounds.x + translation.x).round(),
                y: (bounds.y + translation.y).round(),
                width: bounds.width,
                height: bounds.height,
            };
            let cursor_offset = tree.state.downcast_ref::<PopupState>().cursor_offset;

            Some(overlay::Element::new(Box::new(PopupOverlay {
                tree: &mut tree.children[1],
                content: popup,
                anchor_rect,
                placement: self.placement,
                cursor_offset,
                modal: self.modal,
                on_close: self.on_close.clone(),
            })))
        } else {
            self.content.as_widget_mut().overlay(
                &mut tree.children[0],
                layout,
                renderer,
                viewport,
                translation,
            )
        }
    }
}

impl<'a> From<AnchoredPopup<'a>> for Element<'a, Message> {
    fn from(popup: AnchoredPopup<'a>) -> Self {
        Element::new(popup)
    }
}

struct PopupOverlay<'a, 'b> {
    tree: &'a mut Tree,
    content: &'a mut Element<'b, Message>,
    anchor_rect: Rectangle,
    placement: PopupPlacement,
    cursor_offset: Option<Vector>,
    modal: bool,
    on_close: Option<Message>,
}

impl overlay::Overlay<Message, cosmic::Theme, cosmic::Renderer> for PopupOverlay<'_, '_> {
    fn layout(&mut self, renderer: &cosmic::Renderer, bounds: Size) -> layout::Node {
        let limits = layout::Limits::new(Size::UNIT, bounds);
        let node = self
            .content
            .as_widget_mut()
            .layout(self.tree, renderer, &limits);
        let size = node.size();

        let (raw_x, raw_y) = match self.placement {
            PopupPlacement::BottomEnd { gap } => {
                let x = self.anchor_rect.x + self.anchor_rect.width - size.width;
                let below_y = self.anchor_rect.y + self.anchor_rect.height + gap;
                let y = if below_y + size.height + VIEWPORT_MARGIN <= bounds.height {
                    below_y
                } else {
                    self.anchor_rect.y - size.height - gap
                };
                (x, y)
            }
            PopupPlacement::TopStart { gap } => {
                let x = self.anchor_rect.x;
                let above_y = self.anchor_rect.y - size.height - gap;
                let y = if above_y >= VIEWPORT_MARGIN {
                    above_y
                } else {
                    self.anchor_rect.y + self.anchor_rect.height + gap
                };
                (x, y)
            }
            PopupPlacement::AtCursor => {
                let offset = self.cursor_offset.unwrap_or(Vector::new(
                    self.anchor_rect.width * 0.5,
                    self.anchor_rect.height * 0.5,
                ));
                let cx = self.anchor_rect.x + offset.x;
                let cy = self.anchor_rect.y + offset.y;
                let x = if cx + size.width + VIEWPORT_MARGIN <= bounds.width {
                    cx
                } else {
                    cx - size.width
                };
                let y = if cy + size.height + VIEWPORT_MARGIN <= bounds.height {
                    cy
                } else {
                    cy - size.height
                };
                (x, y)
            }
        };

        let max_x = (bounds.width - size.width - VIEWPORT_MARGIN).max(VIEWPORT_MARGIN);
        let max_y = (bounds.height - size.height - VIEWPORT_MARGIN).max(VIEWPORT_MARGIN);
        let pos = Point::new(
            raw_x.clamp(VIEWPORT_MARGIN, max_x).round(),
            raw_y.clamp(VIEWPORT_MARGIN, max_y).round(),
        );

        node.move_to(pos)
    }

    fn operate(
        &mut self,
        layout: Layout<'_>,
        renderer: &cosmic::Renderer,
        operation: &mut dyn Operation<()>,
    ) {
        self.content
            .as_widget_mut()
            .operate(self.tree, layout, renderer, operation);
    }

    fn update(
        &mut self,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &cosmic::Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
    ) {
        if let Event::Keyboard(keyboard::Event::KeyPressed {
            key: keyboard::Key::Named(keyboard::key::Named::Escape),
            ..
        }) = event
            && let Some(on_close) = &self.on_close
        {
            shell.publish(on_close.clone());
            shell.capture_event();
            return;
        }

        let is_press = matches!(
            event,
            Event::Mouse(mouse::Event::ButtonPressed(_))
                | Event::Touch(touch::Event::FingerPressed { .. })
        );

        if is_press && !cursor.is_over(layout.bounds()) {
            if let Some(on_close) = &self.on_close {
                shell.publish(on_close.clone());
            }
            if self.modal {
                shell.capture_event();
            }
            return;
        }

        if self.modal
            && matches!(event, Event::Mouse(_) | Event::Touch(_))
            && !cursor.is_over(layout.bounds())
        {
            shell.capture_event();
            return;
        }

        self.content.as_widget_mut().update(
            self.tree,
            event,
            layout,
            cursor,
            renderer,
            clipboard,
            shell,
            &layout.bounds(),
        );
    }

    fn mouse_interaction(
        &self,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &cosmic::Renderer,
    ) -> mouse::Interaction {
        if self.modal && !cursor.is_over(layout.bounds()) {
            return mouse::Interaction::None;
        }
        self.content.as_widget().mouse_interaction(
            self.tree,
            layout,
            cursor,
            &layout.bounds(),
            renderer,
        )
    }

    fn draw(
        &self,
        renderer: &mut cosmic::Renderer,
        theme: &cosmic::Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
    ) {
        let bounds = layout.bounds();
        self.content
            .as_widget()
            .draw(self.tree, renderer, theme, style, layout, cursor, &bounds);
    }

    fn overlay<'c>(
        &'c mut self,
        layout: Layout<'c>,
        renderer: &cosmic::Renderer,
    ) -> Option<overlay::Element<'c, Message, cosmic::Theme, cosmic::Renderer>> {
        self.content.as_widget_mut().overlay(
            self.tree,
            layout,
            renderer,
            &layout.bounds(),
            Vector::ZERO,
        )
    }
}

// Keep `adv_widget` import referenced cleanly if needed in future widget IDs.
#[allow(dead_code)]
fn _widget_id_marker() -> adv_widget::Id {
    adv_widget::Id::unique()
}

/// Standard floating popup card surface with elevation shadow and 12px radius.
pub fn popup_card<'a>(
    content: impl Into<Element<'a, Message>>,
    width: Length,
) -> Element<'a, Message> {
    widget::container(content)
        .width(width)
        .padding(10)
        .style(|theme: &cosmic::Theme| {
            let ct = theme.cosmic();
            cosmic::iced::widget::container::Style {
                background: Some(Background::Color(Color::from(
                    ct.secondary_container_color(),
                ))),
                border: Border {
                    color: Color::from(ct.bg_divider()),
                    width: 1.0,
                    radius: 12.0.into(),
                },
                shadow: Shadow {
                    color: Color::from_rgba(0.0, 0.0, 0.0, 0.45),
                    offset: Vector::new(0.0, 8.0),
                    blur_radius: 24.0,
                },
                ..Default::default()
            }
        })
        .into()
}
