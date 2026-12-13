pub mod composer;
pub mod live_card;
pub mod login;
pub mod message;
pub mod panels;
pub mod popup;
pub mod resize;

use cosmic::Element;
use cosmic::iced::{Alignment, Background, Border, Color, Length};
use cosmic::widget;
use nyar_ui_core::{Rgba, ThemeTokens, Tone};

use crate::message::Message;

pub const TOKENS: ThemeTokens = ThemeTokens::dark();
pub const LOGO_BYTES: &[u8] = include_bytes!("../../../../assets/icons/io.nyar.Cosmic.png");

pub const SVG_PLUS: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"><path d="M8 3.2v9.6M3.2 8h9.6"/></svg>"#;
pub const SVG_SMILE: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><circle cx="8" cy="8" r="6"/><path d="M5.6 9.6c.6 1 1.4 1.5 2.4 1.5s1.8-.5 2.4-1.5"/><circle cx="6" cy="6.4" r="0.6" fill="currentColor"/><circle cx="10" cy="6.4" r="0.6" fill="currentColor"/></svg>"#;
pub const SVG_SEND: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M8 12.5V3.5M4 7.5L8 3.5L12 7.5"/></svg>"#;
pub const SVG_MIC: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><rect x="5.7" y="2.2" width="4.6" height="7.4" rx="2.3"/><path d="M3.6 7.8a4.4 4.4 0 0 0 8.8 0M8 12.2v1.8"/></svg>"#;
pub const SVG_USERS: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><circle cx="6" cy="5.2" r="2.3"/><path d="M2 12.8c.4-2 2-3.2 4-3.2s3.6 1.2 4 3.2"/><circle cx="11.2" cy="5.8" r="1.8"/><path d="M11.6 9.8c1.3.3 2.2 1.2 2.5 2.7"/></svg>"#;
pub const SVG_CLOSE: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="14" height="14" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"><path d="M4 4l8 8M12 4l-8 8"/></svg>"#;
pub const SVG_CHAT: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="18" height="18" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M2.5 3.5h11a1 1 0 0 1 1 1v6.5a1 1 0 0 1-1 1H6l-3.5 2v-2h0a1 1 0 0 1-1-1V4.5a1 1 0 0 1 1-1z"/></svg>"#;
pub const SVG_BELL: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="18" height="18" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M4.2 6.8a3.8 3.8 0 1 1 7.6 0c0 3 1.2 4 1.7 4.4H2.5c.5-.4 1.7-1.4 1.7-4.4z"/><path d="M6.4 13a1.7 1.7 0 0 0 3.2 0"/></svg>"#;
pub const SVG_PULSE: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="18" height="18" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M1.8 8h2.6l1.7-4.2 3.2 8.4L11.2 8h3"/></svg>"#;
pub const SVG_GEAR: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="18" height="18" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><circle cx="8" cy="8" r="2.2"/><path d="M8 2v1.4M8 12.6V14M2 8h1.4M12.6 8H14M3.8 3.8l1 1M11.2 11.2l1 1M12.2 3.8l-1 1M4.8 11.2l-1 1"/></svg>"#;
pub const SVG_VOICE: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M2.5 6.2h2.4l3.1-2.7v9L4.9 9.8H2.5z"/><path d="M10.8 5.6a3.4 3.4 0 0 1 0 4.8"/><path d="M12.7 3.8a6 6 0 0 1 0 8.4"/></svg>"#;
pub const SVG_KEY: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><circle cx="5.5" cy="8" r="3"/><path d="M8.5 8h5.5M11.8 8v2.2M13.8 8v1.6"/></svg>"#;

#[derive(Debug, Clone, Copy)]
pub enum BtnKind {
    Primary,
    Danger,
    Subtle,
}

pub const fn to_color(c: Rgba) -> Color {
    Color::from_rgba(c.r, c.g, c.b, c.a)
}

pub fn alpha(c: Color, a: f32) -> Color {
    Color { a, ..c }
}

pub fn tone_colors(theme: &cosmic::Theme, tone: Tone) -> (Color, Color, Color) {
    let ct = theme.cosmic();
    match tone {
        Tone::Brand => {
            let fg = Color::from(ct.accent_color());
            (fg, alpha(fg, 0.16), alpha(fg, 0.42))
        }
        Tone::Danger => {
            let fg = to_color(TOKENS.danger);
            (fg, alpha(fg, 0.15), alpha(fg, 0.48))
        }
        Tone::Warning => {
            let fg = to_color(TOKENS.warning);
            (fg, alpha(fg, 0.15), alpha(fg, 0.42))
        }
        Tone::Success => {
            let fg = to_color(TOKENS.success);
            (fg, alpha(fg, 0.15), alpha(fg, 0.42))
        }
        Tone::Muted => {
            let on = Color::from(ct.on_bg_color());
            (
                alpha(on, 0.68),
                alpha(on, 0.06),
                Color::from(ct.bg_divider()),
            )
        }
    }
}

pub fn flat_hover_button_class(radius: f32) -> cosmic::theme::Button {
    let make = move |alpha_val: f32| {
        Box::new(move |_focused: bool, theme: &cosmic::Theme| {
            let mut style = cosmic::widget::button::Style::new();
            style.border_radius = radius.into();
            if alpha_val > 0.0 {
                style.background = Some(Background::Color(alpha(
                    Color::from(theme.cosmic().on_bg_color()),
                    alpha_val,
                )));
            }
            style
        })
    };
    cosmic::theme::Button::Custom {
        active: make(0.0),
        disabled: Box::new(move |_theme: &cosmic::Theme| {
            let mut style = cosmic::widget::button::Style::new();
            style.border_radius = radius.into();
            style
        }),
        hovered: make(0.08),
        pressed: make(0.14),
    }
}

pub fn brand_mark<'a>() -> Element<'a, Message> {
    widget::image(widget::image::Handle::from_bytes(LOGO_BYTES))
        .width(Length::Fixed(30.0))
        .height(Length::Fixed(30.0))
        .into()
}

pub fn render_avatar<'a>(
    size: f32,
    radius: f32,
    initial: String,
    font_size: f32,
    image_handle: Option<&widget::image::Handle>,
    tone: Tone,
) -> Element<'a, Message> {
    if let Some(handle) = image_handle {
        widget::container(
            widget::image(handle.clone())
                .width(Length::Fixed(size))
                .height(Length::Fixed(size))
                .content_fit(cosmic::iced::ContentFit::Cover),
        )
        .width(Length::Fixed(size))
        .height(Length::Fixed(size))
        .clip(true)
        .style(move |theme: &cosmic::Theme| {
            let (_, bg, border) = tone_colors(theme, tone);
            cosmic::iced::widget::container::Style {
                background: Some(Background::Color(bg)),
                border: Border {
                    color: border,
                    width: 1.0,
                    radius: radius.into(),
                },
                ..Default::default()
            }
        })
        .into()
    } else {
        widget::container(widget::text::body(initial).size(font_size))
            .width(Length::Fixed(size))
            .height(Length::Fixed(size))
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .style(move |theme: &cosmic::Theme| {
                let (fg, bg, border) = tone_colors(theme, tone);
                cosmic::iced::widget::container::Style {
                    background: Some(Background::Color(bg)),
                    text_color: Some(fg),
                    border: Border {
                        color: border,
                        width: 1.0,
                        radius: radius.into(),
                    },
                    ..Default::default()
                }
            })
            .into()
    }
}

pub fn nyar_button<'a>(label: &str, kind: BtnKind, on_press: Message) -> Element<'a, Message> {
    let content = widget::container(widget::text::body(label.to_string()).size(14))
        .padding([8, 14])
        .style(move |theme: &cosmic::Theme| {
            let ct = theme.cosmic();
            let (bg, fg, border) = match kind {
                BtnKind::Primary => {
                    let accent = Color::from(ct.accent_color());
                    (accent, Color::from(ct.on_accent_color()), accent)
                }
                BtnKind::Danger => {
                    let (fg, bg, border) = tone_colors(theme, Tone::Danger);
                    (bg, fg, border)
                }
                BtnKind::Subtle => (
                    Color::from(ct.secondary_container_color()),
                    Color::from(ct.on_secondary_container_color()),
                    Color::from(ct.bg_divider()),
                ),
            };
            cosmic::iced::widget::container::Style {
                background: Some(Background::Color(bg)),
                text_color: Some(fg),
                border: Border {
                    color: border,
                    width: 1.0,
                    radius: TOKENS.radius_sm.into(),
                },
                ..Default::default()
            }
        });

    widget::button::custom(content)
        .padding(0)
        .class(flat_hover_button_class(TOKENS.radius_sm))
        .on_press(on_press)
        .into()
}

pub fn nyar_icon_button<'a>(
    svg: &'static [u8],
    kind: BtnKind,
    on_press: Message,
) -> Element<'a, Message> {
    let icon = widget::icon::icon(widget::icon::from_svg_bytes(svg).symbolic(true))
        .size(22)
        .class(cosmic::theme::Svg::Custom(std::rc::Rc::new(
            move |theme: &cosmic::Theme| {
                let ct = theme.cosmic();
                let color = match kind {
                    BtnKind::Primary => Color::from(ct.on_accent_color()),
                    BtnKind::Danger => tone_colors(theme, Tone::Danger).0,
                    BtnKind::Subtle => Color::from(ct.on_secondary_container_color()),
                };
                cosmic::iced::widget::svg::Style { color: Some(color) }
            },
        )));
    let content = widget::container(icon)
        .padding([9, 11])
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
        .style(move |theme: &cosmic::Theme| {
            let ct = theme.cosmic();
            let (bg, fg, border) = match kind {
                BtnKind::Primary => {
                    let accent = Color::from(ct.accent_color());
                    (accent, Color::from(ct.on_accent_color()), accent)
                }
                BtnKind::Danger => {
                    let (fg, bg, border) = tone_colors(theme, Tone::Danger);
                    (bg, fg, border)
                }
                BtnKind::Subtle => (
                    Color::from(ct.secondary_container_color()),
                    Color::from(ct.on_secondary_container_color()),
                    Color::from(ct.bg_divider()),
                ),
            };
            cosmic::iced::widget::container::Style {
                background: Some(Background::Color(bg)),
                text_color: Some(fg),
                border: Border {
                    color: border,
                    width: 1.0,
                    radius: TOKENS.radius_md.into(),
                },
                ..Default::default()
            }
        });

    widget::button::custom(content)
        .padding(0)
        .class(flat_hover_button_class(TOKENS.radius_md))
        .on_press(on_press)
        .into()
}

pub fn composer_svg_btn<'a>(svg: &'static [u8], on_press: Message) -> Element<'a, Message> {
    let icon = widget::icon::icon(widget::icon::from_svg_bytes(svg).symbolic(true))
        .size(22)
        .class(cosmic::theme::Svg::Custom(std::rc::Rc::new(
            |theme: &cosmic::Theme| cosmic::iced::widget::svg::Style {
                color: Some(alpha(Color::from(theme.cosmic().on_bg_color()), 0.78)),
            },
        )));
    let content = widget::container(icon)
        .padding([9, 11])
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
        .style(|theme: &cosmic::Theme| {
            let ct = theme.cosmic();
            cosmic::iced::widget::container::Style {
                background: Some(Background::Color(alpha(
                    Color::from(ct.on_bg_color()),
                    0.05,
                ))),
                border: Border {
                    radius: TOKENS.radius_md.into(),
                    ..Border::default()
                },
                ..Default::default()
            }
        });

    widget::button::custom(content)
        .padding(0)
        .class(flat_hover_button_class(TOKENS.radius_md))
        .on_press(on_press)
        .into()
}

pub fn quick_emoji_btn<'a>(label: &str, on_press: Message) -> Element<'a, Message> {
    let content = widget::container(widget::text::body(label.to_string()).size(15))
        .padding([2, 7])
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
        .style(|theme: &cosmic::Theme| {
            let ct = theme.cosmic();
            cosmic::iced::widget::container::Style {
                background: Some(Background::Color(alpha(
                    Color::from(ct.on_bg_color()),
                    0.06,
                ))),
                text_color: Some(Color::from(ct.on_bg_color())),
                border: Border {
                    radius: TOKENS.radius_sm.into(),
                    ..Border::default()
                },
                ..Default::default()
            }
        });

    widget::button::custom(content)
        .padding(0)
        .class(flat_hover_button_class(TOKENS.radius_sm))
        .on_press(on_press)
        .into()
}

pub fn muted_caption<'a>(text: &str) -> Element<'a, Message> {
    widget::container(widget::text::caption(text.to_string()).size(13))
        .style(
            |theme: &cosmic::Theme| cosmic::iced::widget::container::Style {
                text_color: Some(alpha(Color::from(theme.cosmic().on_bg_color()), 0.60)),
                ..Default::default()
            },
        )
        .into()
}

pub fn tone_caption<'a>(text: &str, tone: Tone) -> Element<'a, Message> {
    widget::container(widget::text::caption(text.to_string()).size(13))
        .style(move |theme: &cosmic::Theme| {
            let (fg, _, _) = tone_colors(theme, tone);
            cosmic::iced::widget::container::Style {
                text_color: Some(fg),
                ..Default::default()
            }
        })
        .into()
}

pub fn colored_caption<'a>(text: &str, color: Color) -> Element<'a, Message> {
    widget::text::caption(text.to_string())
        .size(13)
        .class(cosmic::theme::Text::Color(color))
        .into()
}

pub fn tone_pill<'a>(text: &str, tone: Tone) -> Element<'a, Message> {
    widget::container(widget::text::caption(text.to_string()).size(13))
        .padding([3, 8])
        .style(move |theme: &cosmic::Theme| {
            let (fg, bg, _) = tone_colors(theme, tone);
            cosmic::iced::widget::container::Style {
                background: Some(Background::Color(bg)),
                text_color: Some(fg),
                border: Border {
                    radius: TOKENS.radius_sm.into(),
                    ..Border::default()
                },
                ..Default::default()
            }
        })
        .into()
}

pub fn elevated_box(theme: &cosmic::Theme, radius: f32) -> cosmic::iced::widget::container::Style {
    let ct = theme.cosmic();
    cosmic::iced::widget::container::Style {
        background: Some(Background::Color(Color::from(
            ct.secondary_container_color(),
        ))),
        border: Border {
            color: Color::from(ct.bg_divider()),
            width: 1.0,
            radius: radius.into(),
        },
        ..Default::default()
    }
}

pub fn h_hairline<'a>() -> Element<'a, Message> {
    widget::container(widget::space::horizontal())
        .width(Length::Fill)
        .height(Length::Fixed(1.0))
        .style(
            |theme: &cosmic::Theme| cosmic::iced::widget::container::Style {
                background: Some(Background::Color(Color::from(theme.cosmic().bg_divider()))),
                ..Default::default()
            },
        )
        .into()
}

pub fn v_hairline<'a>() -> Element<'a, Message> {
    widget::container(widget::space::vertical())
        .width(Length::Fixed(1.0))
        .height(Length::Fill)
        .style(
            |theme: &cosmic::Theme| cosmic::iced::widget::container::Style {
                background: Some(Background::Color(Color::from(theme.cosmic().bg_divider()))),
                ..Default::default()
            },
        )
        .into()
}
