pub mod composer;
pub mod live_card;
pub mod login;
pub mod message;
pub mod panels;
pub mod popup;
pub mod resize;
pub mod search;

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
pub const SVG_USERS: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><circle cx="6" cy="5.2" r="2.3"/><path d="M2 12.8c.4-2 2-3.2 4-3.2s3.6 1.2 4 3.2"/><circle cx="11.2" cy="5.8" r="1.8"/><path d="M11.6 9.8c1.3.3 2.2 1.2 2.5 2.7"/></svg>"#;
pub const SVG_CLOSE: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="14" height="14" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"><path d="M4 4l8 8M12 4l-8 8"/></svg>"#;
pub const SVG_CHAT: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="18" height="18" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M2.5 3.5h11a1 1 0 0 1 1 1v6.5a1 1 0 0 1-1 1H6l-3.5 2v-2h0a1 1 0 0 1-1-1V4.5a1 1 0 0 1 1-1z"/></svg>"#;
pub const SVG_GEAR: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="18" height="18" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><circle cx="8" cy="8" r="2.2"/><path d="M8 2v1.4M8 12.6V14M2 8h1.4M12.6 8H14M3.8 3.8l1 1M11.2 11.2l1 1M12.2 3.8l-1 1M4.8 11.2l-1 1"/></svg>"#;
pub const SVG_KEY: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><circle cx="5.5" cy="8" r="3"/><path d="M8.5 8h5.5M11.8 8v2.2M13.8 8v1.6"/></svg>"#;
pub const SVG_SIDEBAR: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><rect x="2" y="2.5" width="12" height="11" rx="2"/><path d="M6 2.5v11"/></svg>"#;
pub const SVG_SEARCH: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><circle cx="7" cy="7" r="4.5"/><path d="M10.4 10.4L14 14"/></svg>"#;
pub const SVG_COMMAND: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round"><path d="M9 9H6a3 3 0 1 1 3-3v12a3 3 0 1 1-3-3h12a3 3 0 1 1-3 3V6a3 3 0 1 1 3 3H9"/></svg>"#;
pub const SVG_WAVE: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M2 13h5l3-9 4 16 3-10 2 3h3"/></svg>"#;
pub const SVG_TICK: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M4 12l5 5L20 6"/></svg>"#;
pub const SVG_ALERT: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M12 3 2 21h20zM12 9v5m0 3v.25"/></svg>"#;

#[derive(Debug, Clone, Copy)]
pub enum BtnKind {
    Primary,
    Danger,
    Subtle,
}

pub const fn to_color(c: Rgba) -> Color {
    Color::from_rgba(c.r, c.g, c.b, c.a)
}

pub fn nyar_tokens(theme: &cosmic::Theme) -> ThemeTokens {
    ThemeTokens::for_dark(theme.cosmic().is_dark)
}

pub fn build_nyar_cosmic_theme(is_dark: bool) -> cosmic::Theme {
    use cosmic::cosmic_theme::ThemeBuilder;
    use cosmic::cosmic_theme::palette::{Srgb, Srgba};

    let tokens = ThemeTokens::for_dark(is_dark);
    let to_srgb = |c: Rgba| Srgb::new(c.r, c.g, c.b);
    let to_srgba = |c: Rgba| Srgba::new(c.r, c.g, c.b, c.a);

    let mut builder = if is_dark {
        ThemeBuilder::dark()
    } else {
        ThemeBuilder::light()
    };
    builder.bg_color = Some(to_srgba(tokens.bg_sidebar));
    builder.primary_container_bg = Some(to_srgba(tokens.bg_canvas));
    builder.secondary_container_bg = Some(to_srgba(tokens.bg_surface));
    builder.text_tint = Some(to_srgb(tokens.text_primary));
    builder.accent = Some(to_srgb(tokens.brand));
    builder.success = Some(to_srgb(tokens.success));
    builder.warning = Some(to_srgb(tokens.warning));
    builder.destructive = Some(to_srgb(tokens.danger));

    let built = builder.build();
    cosmic::Theme::custom(std::sync::Arc::new(built))
}

pub fn alpha(c: Color, a: f32) -> Color {
    Color { a, ..c }
}

pub fn tone_colors(theme: &cosmic::Theme, tone: Tone) -> (Color, Color, Color) {
    let ct = theme.cosmic();
    let tokens = nyar_tokens(theme);
    match tone {
        Tone::Brand => {
            let fg = to_color(tokens.brand_text);
            (fg, to_color(tokens.bg_active), alpha(to_color(tokens.brand_active), 0.40))
        }
        Tone::Danger => {
            let fg = to_color(tokens.danger);
            (fg, alpha(fg, 0.15), alpha(fg, 0.42))
        }
        Tone::Warning => {
            let fg = to_color(tokens.warning);
            (fg, alpha(fg, 0.15), alpha(fg, 0.40))
        }
        Tone::Success => {
            let fg = to_color(tokens.success);
            (fg, alpha(fg, 0.15), alpha(fg, 0.40))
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
        widget::container(
            widget::text::body(initial)
                .size(font_size)
                .font(cosmic::font::semibold()),
        )
        .width(Length::Fixed(size))
        .height(Length::Fixed(size))
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
        .style(move |theme: &cosmic::Theme| {
            let (fg, bg, _) = tone_colors(theme, tone);
            cosmic::iced::widget::container::Style {
                background: Some(Background::Color(bg)),
                text_color: Some(fg),
                border: Border {
                    radius: radius.into(),
                    ..Border::default()
                },
                ..Default::default()
            }
        })
        .into()
    }
}

pub fn nyar_button<'a>(label: &str, kind: BtnKind, on_press: Message) -> Element<'a, Message> {
    let mut text = widget::text::body(label.to_string()).size(14);
    if matches!(kind, BtnKind::Primary) {
        text = text.font(cosmic::font::semibold());
    }
    let content = widget::container(text)
        .padding([8, 14])
        .style(move |theme: &cosmic::Theme| {
            let ct = theme.cosmic();
            let tokens = nyar_tokens(theme);
            let (bg, fg, border) = match kind {
                BtnKind::Primary => {
                    let fill = to_color(tokens.brand_primary);
                    (fill, Color::WHITE, fill)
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
        .size(18)
        .class(cosmic::theme::Svg::Custom(std::rc::Rc::new(
            move |theme: &cosmic::Theme| {
                let ct = theme.cosmic();
                let color = match kind {
                    BtnKind::Primary => Color::WHITE,
                    BtnKind::Danger => tone_colors(theme, Tone::Danger).0,
                    BtnKind::Subtle => alpha(Color::from(ct.on_bg_color()), 0.70),
                };
                cosmic::iced::widget::svg::Style { color: Some(color) }
            },
        )));
    let content = widget::container(icon)
        .padding([8, 9])
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
        .style(move |theme: &cosmic::Theme| {
            let ct = theme.cosmic();
            let tokens = nyar_tokens(theme);
            let (bg, fg, border) = match kind {
                BtnKind::Primary => {
                    let fill = to_color(tokens.brand_primary);
                    (fill, Color::WHITE, fill)
                }
                BtnKind::Danger => {
                    let (fg, bg, border) = tone_colors(theme, Tone::Danger);
                    (bg, fg, border)
                }
                BtnKind::Subtle => (
                    alpha(Color::from(ct.on_bg_color()), 0.06),
                    alpha(Color::from(ct.on_bg_color()), 0.70),
                    Color::TRANSPARENT,
                ),
            };
            cosmic::iced::widget::container::Style {
                background: Some(Background::Color(bg)),
                text_color: Some(fg),
                border: Border {
                    color: border,
                    width: if border == Color::TRANSPARENT {
                        0.0
                    } else {
                        1.0
                    },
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

pub fn composer_svg_btn<'a>(svg: &'static [u8], on_press: Message) -> Element<'a, Message> {
    let icon = widget::icon::icon(widget::icon::from_svg_bytes(svg).symbolic(true))
        .size(18)
        .class(cosmic::theme::Svg::Custom(std::rc::Rc::new(
            |theme: &cosmic::Theme| cosmic::iced::widget::svg::Style {
                color: Some(alpha(Color::from(theme.cosmic().on_bg_color()), 0.72)),
            },
        )));
    let content = widget::container(icon)
        .padding([7, 8])
        .align_x(Alignment::Center)
        .align_y(Alignment::Center);

    widget::button::custom(content)
        .padding(0)
        .class(flat_hover_button_class(TOKENS.radius_sm))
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
