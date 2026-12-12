//! Draggable vertical split handle for resizing the channel sidebar.
//!
//! Renders a subtle 1px hairline inside a comfortable 5px pointer hit target,
//! highlights with the system accent on hover/drag, and clamps the resulting
//! width between `min_width` and `max_width`.

use cosmic::Element;
use cosmic::iced::advanced::layout::{self, Layout};
use cosmic::iced::advanced::renderer::{self, Renderer as _};
use cosmic::iced::advanced::widget::{Tree, tree};
use cosmic::iced::advanced::{Clipboard, Shell, Widget};
use cosmic::iced::{Background, Border, Color, Event, Length, Rectangle, Size, mouse};

use crate::message::Message;
use crate::widgets::alpha;

pub const SIDEBAR_MIN_WIDTH: f32 = 220.0;
pub const SIDEBAR_DEFAULT_WIDTH: f32 = 272.0;
pub const SIDEBAR_MAX_WIDTH: f32 = 400.0;

#[derive(Debug, Default)]
struct DragState {
    /// `(start_cursor_x, start_sidebar_width)` while dragging.
    dragging: Option<(f32, f32)>,
}

pub fn sidebar_resize_handle<'a>(
    current_width: f32,
    on_resize: fn(f32) -> Message,
) -> Element<'a, Message> {
    ResizeHandle {
        current_width,
        min_width: SIDEBAR_MIN_WIDTH,
        max_width: SIDEBAR_MAX_WIDTH,
        on_resize,
    }
    .into()
}

struct ResizeHandle {
    current_width: f32,
    min_width: f32,
    max_width: f32,
    on_resize: fn(f32) -> Message,
}

impl Widget<Message, cosmic::Theme, cosmic::Renderer> for ResizeHandle {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<DragState>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(DragState::default())
    }

    fn size(&self) -> Size<Length> {
        Size::new(Length::Fixed(5.0), Length::Fill)
    }

    fn layout(
        &mut self,
        _tree: &mut Tree,
        _renderer: &cosmic::Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        layout::Node::new(limits.resolve(Length::Fixed(5.0), Length::Fill, Size::ZERO))
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _renderer: &cosmic::Renderer,
        _clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        _viewport: &Rectangle,
    ) {
        let state = tree.state.downcast_mut::<DragState>();

        match event {
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                if let Some(pos) = cursor.position_over(layout.bounds()) {
                    state.dragging = Some((pos.x, self.current_width));
                    shell.capture_event();
                }
            }
            Event::Mouse(mouse::Event::CursorMoved { position }) => {
                if let Some((start_x, start_w)) = state.dragging {
                    let next = (start_w + (position.x - start_x))
                        .clamp(self.min_width, self.max_width)
                        .round();
                    if (next - self.current_width).abs() >= 0.5 {
                        shell.publish((self.on_resize)(next));
                    }
                    shell.capture_event();
                }
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left))
                if state.dragging.is_some() =>
            {
                state.dragging = None;
                shell.capture_event();
            }
            _ => {}
        }
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _viewport: &Rectangle,
        _renderer: &cosmic::Renderer,
    ) -> mouse::Interaction {
        let state = tree.state.downcast_ref::<DragState>();
        if state.dragging.is_some() || cursor.is_over(layout.bounds()) {
            mouse::Interaction::ResizingHorizontally
        } else {
            mouse::Interaction::default()
        }
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut cosmic::Renderer,
        theme: &cosmic::Theme,
        _style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _viewport: &Rectangle,
    ) {
        let bounds = layout.bounds();
        let state = tree.state.downcast_ref::<DragState>();
        let is_active = state.dragging.is_some() || cursor.is_over(bounds);
        let ct = theme.cosmic();

        // Fill subtle background matching sidebar edge so there's no seam.
        renderer.fill_quad(
            renderer::Quad {
                bounds,
                border: Border::default(),
                shadow: Default::default(),
                snap: true,
            },
            Background::Color(Color::from(ct.bg_color())),
        );

        let (line_w, line_color) = if state.dragging.is_some() {
            (2.0, Color::from(ct.accent_color()))
        } else if is_active {
            (2.0, alpha(Color::from(ct.accent_color()), 0.65))
        } else {
            (1.0, Color::from(ct.bg_divider()))
        };

        let line_bounds = Rectangle {
            x: bounds.x + ((bounds.width - line_w) * 0.5).floor(),
            y: bounds.y,
            width: line_w,
            height: bounds.height,
        };

        renderer.fill_quad(
            renderer::Quad {
                bounds: line_bounds,
                border: Border::default(),
                shadow: Default::default(),
                snap: true,
            },
            Background::Color(line_color),
        );
    }
}

impl<'a> From<ResizeHandle> for Element<'a, Message> {
    fn from(handle: ResizeHandle) -> Self {
        Element::new(handle)
    }
}
