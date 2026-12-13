use cosmic::Element;
use cosmic::iced::{Alignment, Background, Color, Length};
use cosmic::widget;
use nyar_client::AuthProvidersInfo;
use nyar_ui_core::Tone;

use crate::message::{AuthMode, LoginStep, Message};
use crate::widgets::{
    BtnKind, SVG_KEY, TOKENS, alpha, brand_mark, elevated_box, flat_hover_button_class, h_hairline,
    muted_caption, nyar_button, to_color, tone_caption, tone_colors,
};

#[derive(Debug, Clone)]
pub struct LoginFormState {
    pub step: LoginStep,
    pub mode: AuthMode,
    pub server_url: String,
    pub handle: String,
    pub display_name: String,
    pub password: String,
    pub invite_code: String,
    pub token_paste: String,
    pub oidc_pending_url: Option<String>,
    pub providers: Option<AuthProvidersInfo>,
    pub submitting: bool,
    pub error: Option<String>,
}

impl LoginFormState {
    pub fn new(step: LoginStep, server_url: String, handle: String) -> Self {
        Self {
            step,
            mode: AuthMode::Login,
            server_url,
            handle,
            display_name: String::new(),
            password: String::new(),
            invite_code: String::new(),
            token_paste: String::new(),
            oidc_pending_url: None,
            providers: None,
            submitting: false,
            error: None,
        }
    }
}

/// Normalizes a user-typed server address (`nyar.example.com` -> `https://nyar.example.com`,
/// `127.0.0.1:8080` -> `http://127.0.0.1:8080`).
pub fn normalize_server_url(raw: &str) -> String {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return String::new();
    }
    if trimmed.starts_with("https://") || trimmed.starts_with("http://") {
        return trimmed.to_string();
    }
    let is_local = trimmed.starts_with("localhost")
        || trimmed.starts_with("127.0.0.1")
        || trimmed.starts_with("[::1]");
    if is_local {
        format!("http://{trimmed}")
    } else {
        format!("https://{trimmed}")
    }
}

fn display_host(url: &str) -> &str {
    url.strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .unwrap_or(url)
}

pub fn view_login_screen<'a>(form: &'a LoginFormState) -> Element<'a, Message> {
    let fields = match form.step {
        LoginStep::ServerSelect => build_server_select_fields(form),
        LoginStep::Credentials => build_credentials_fields(form),
    };

    let card = widget::container(
        widget::column::with_children(fields)
            .spacing(12)
            .width(Length::Fill),
    )
    .width(Length::Fixed(400.0))
    .padding(24)
    .style(|theme: &cosmic::Theme| elevated_box(theme, TOKENS.radius_md));

    widget::container(card)
        .width(Length::Fill)
        .height(Length::Fill)
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
        .style(|theme: &cosmic::Theme| {
            let ct = theme.cosmic();
            cosmic::iced::widget::container::Style {
                background: Some(Background::Color(Color::from(ct.primary_container_color()))),
                text_color: Some(alpha(Color::from(ct.on_bg_color()), 0.95)),
                ..Default::default()
            }
        })
        .into()
}

fn build_server_select_fields<'a>(form: &'a LoginFormState) -> Vec<Element<'a, Message>> {
    let header = widget::row::with_children(vec![
        brand_mark(),
        widget::column::with_children(vec![
            widget::text::title3("Connect to nyar").into(),
            muted_caption("Enter your workspace server address"),
        ])
        .spacing(2)
        .into(),
    ])
    .spacing(12)
    .align_y(Alignment::Center);

    let mut fields: Vec<Element<'a, Message>> = vec![
        header.into(),
        h_hairline(),
        field_block(
            "Server address",
            widget::text_input("nyar.example.com", &form.server_url)
                .on_input(Message::AuthServerUrlChanged)
                .on_submit(|_| Message::AuthConnectServer)
                .into(),
        ),
    ];

    if let Some(ref err) = form.error {
        fields.push(error_banner(err));
    }

    fields.push(full_width_button(
        if form.submitting {
            "Connecting..."
        } else {
            "Continue"
        },
        None,
        BtnKind::Primary,
        Message::AuthConnectServer,
    ));

    fields
}

fn build_credentials_fields<'a>(form: &'a LoginFormState) -> Vec<Element<'a, Message>> {
    let local_enabled = form.providers.as_ref().map(|p| p.local).unwrap_or(true);
    let registration_policy = form
        .providers
        .as_ref()
        .map(|p| p.registration.as_str())
        .unwrap_or("open");
    let allow_register = local_enabled && registration_policy != "disabled";
    let oidc_provider = form
        .providers
        .as_ref()
        .and_then(|p| p.oidc_provider_id.as_deref());

    let host = display_host(&form.server_url);

    let header = widget::row::with_children(vec![
        brand_mark(),
        widget::column::with_children(vec![
            widget::text::title3("Sign in to nyar").into(),
            muted_caption(host),
        ])
        .spacing(2)
        .into(),
        widget::space::horizontal().into(),
        widget::button::link("Change")
            .padding(0)
            .on_press(Message::AuthChangeServer)
            .into(),
    ])
    .spacing(12)
    .align_y(Alignment::Center);

    let mut fields: Vec<Element<'a, Message>> = vec![header.into(), h_hairline()];

    if local_enabled {
        if allow_register {
            let mode_tabs: Element<'a, Message> = widget::container(
                widget::row::with_children(vec![
                    segmented_tab(
                        "Sign In",
                        form.mode == AuthMode::Login,
                        Message::AuthModeChanged(AuthMode::Login),
                    ),
                    segmented_tab(
                        "Create Account",
                        form.mode == AuthMode::Register,
                        Message::AuthModeChanged(AuthMode::Register),
                    ),
                ])
                .spacing(4)
                .width(Length::Fill),
            )
            .width(Length::Fill)
            .padding(4)
            .style(|theme: &cosmic::Theme| {
                let ct = theme.cosmic();
                cosmic::iced::widget::container::Style {
                    background: Some(Background::Color(alpha(
                        Color::from(ct.on_bg_color()),
                        0.05,
                    ))),
                    border: cosmic::iced::Border {
                        color: Color::from(ct.bg_divider()),
                        width: 1.0,
                        radius: TOKENS.radius_sm.into(),
                    },
                    ..Default::default()
                }
            })
            .into();
            fields.push(mode_tabs);
        }

        fields.push(field_block(
            "Handle",
            widget::text_input("alice", &form.handle)
                .on_input(Message::AuthHandleChanged)
                .on_submit(|_| Message::AuthSubmit)
                .into(),
        ));

        if form.mode == AuthMode::Register && allow_register {
            fields.push(field_block(
                "Display Name (optional)",
                widget::text_input("Alice K.", &form.display_name)
                    .on_input(Message::AuthDisplayNameChanged)
                    .on_submit(|_| Message::AuthSubmit)
                    .into(),
            ));
        }

        fields.push(field_block(
            "Password",
            widget::text_input("At least 10 characters", &form.password)
                .password()
                .on_input(Message::AuthPasswordChanged)
                .on_submit(|_| Message::AuthSubmit)
                .into(),
        ));

        if form.mode == AuthMode::Register && registration_policy == "invite_only" {
            fields.push(field_block(
                "Invite Code",
                widget::text_input("Enter workspace invite code", &form.invite_code)
                    .on_input(Message::AuthInviteCodeChanged)
                    .on_submit(|_| Message::AuthSubmit)
                    .into(),
            ));
        }
    }

    if let Some(ref err) = form.error {
        fields.push(error_banner(err));
    }

    if local_enabled {
        let submit_label = if form.submitting {
            "Connecting..."
        } else if form.mode == AuthMode::Register {
            "Create Account"
        } else {
            "Sign In"
        };
        fields.push(full_width_button(
            submit_label,
            None,
            BtnKind::Primary,
            Message::AuthSubmit,
        ));
    }

    if let Some(provider_id) = oidc_provider {
        if local_enabled {
            fields.push(h_hairline());
        } else {
            fields.push(muted_caption("Single Sign-On is required on this server."));
        }
        let label = if !local_enabled && form.submitting {
            "Opening browser...".to_string()
        } else {
            format!("Continue with {}", capitalize_provider(provider_id))
        };
        let btn_kind = if local_enabled {
            BtnKind::Subtle
        } else {
            BtnKind::Primary
        };
        fields.push(full_width_button(
            &label,
            Some(SVG_KEY),
            btn_kind,
            Message::AuthStartOidc,
        ));

        if form.oidc_pending_url.is_some() {
            fields.push(muted_caption(
                "Waiting for browser sign-in... (or paste nyar_sess_ token below):",
            ));
            fields.push(
                widget::row::with_children(vec![
                    widget::text_input("nyar_sess_...", &form.token_paste)
                        .password()
                        .on_input(Message::AuthTokenPasteChanged)
                        .on_submit(|_| Message::AuthApplyPastedToken)
                        .into(),
                    nyar_button("Use Token", BtnKind::Primary, Message::AuthApplyPastedToken),
                ])
                .spacing(8)
                .align_y(Alignment::Center)
                .into(),
            );
        }
    } else if !local_enabled {
        fields.push(error_banner(
            "No sign-in methods are enabled on this server.",
        ));
    }

    fields
}

fn error_banner<'a>(err: &'a str) -> Element<'a, Message> {
    widget::container(tone_caption(err, Tone::Danger))
        .width(Length::Fill)
        .padding([8, 10])
        .style(|theme: &cosmic::Theme| {
            let (_, bg, border) = tone_colors(theme, Tone::Danger);
            cosmic::iced::widget::container::Style {
                background: Some(Background::Color(bg)),
                border: cosmic::iced::Border {
                    color: border,
                    width: 1.0,
                    radius: TOKENS.radius_sm.into(),
                },
                ..Default::default()
            }
        })
        .into()
}

fn field_block<'a>(label: &'a str, input: Element<'a, Message>) -> Element<'a, Message> {
    widget::column::with_children(vec![muted_caption(label), input])
        .spacing(4)
        .width(Length::Fill)
        .into()
}

fn capitalize_provider(id: &str) -> String {
    let mut chars = id.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => "SSO".to_string(),
    }
}

fn segmented_tab<'a>(label: &str, active: bool, on_press: Message) -> Element<'a, Message> {
    let mut text = widget::text::body(label.to_string()).size(13);
    if active {
        text = text.font(cosmic::font::semibold());
    }
    let content = widget::container(text)
        .width(Length::Fill)
        .align_x(Alignment::Center)
        .padding([6, 10])
        .style(move |theme: &cosmic::Theme| {
            let ct = theme.cosmic();
            let tokens = crate::widgets::nyar_tokens(theme);
            if active {
                cosmic::iced::widget::container::Style {
                    background: Some(Background::Color(to_color(tokens.bg_active))),
                    text_color: Some(to_color(tokens.brand_text)),
                    border: cosmic::iced::Border {
                        color: alpha(to_color(tokens.brand_active), 0.35),
                        width: 1.0,
                        radius: (TOKENS.radius_sm - 2.0).max(4.0).into(),
                    },
                    ..Default::default()
                }
            } else {
                cosmic::iced::widget::container::Style {
                    text_color: Some(alpha(Color::from(ct.on_bg_color()), 0.72)),
                    ..Default::default()
                }
            }
        });
    widget::button::custom(content)
        .width(Length::Fill)
        .padding(0)
        .class(flat_hover_button_class((TOKENS.radius_sm - 2.0).max(4.0)))
        .on_press(on_press)
        .into()
}

fn full_width_button<'a>(
    label: &str,
    icon_svg: Option<&'static [u8]>,
    kind: BtnKind,
    on_press: Message,
) -> Element<'a, Message> {
    let mut text = widget::text::body(label.to_string()).size(14);
    if matches!(kind, BtnKind::Primary) {
        text = text.font(cosmic::font::semibold());
    }
    let inner: Element<'a, Message> = if let Some(svg_bytes) = icon_svg {
        let icon = widget::svg(widget::svg::Handle::from_memory(svg_bytes))
            .width(Length::Fixed(15.0))
            .height(Length::Fixed(15.0))
            .class(cosmic::theme::Svg::Custom(std::rc::Rc::new(move |theme| {
                let ct = theme.cosmic();
                let color = match kind {
                    BtnKind::Primary => Color::WHITE,
                    BtnKind::Danger => tone_colors(theme, Tone::Danger).0,
                    BtnKind::Subtle => alpha(Color::from(ct.on_bg_color()), 0.85),
                };
                cosmic::iced::widget::svg::Style { color: Some(color) }
            })));
        widget::row::with_children(vec![icon.into(), text.into()])
            .spacing(8)
            .align_y(Alignment::Center)
            .into()
    } else {
        text.into()
    };

    let content = widget::container(inner)
        .width(Length::Fill)
        .align_x(Alignment::Center)
        .padding([10, 14])
        .style(move |theme: &cosmic::Theme| {
            let ct = theme.cosmic();
            let tokens = crate::widgets::nyar_tokens(theme);
            let (bg, fg, border) = match kind {
                BtnKind::Primary => {
                    let fill = to_color(tokens.brand_primary);
                    (fill, Color::WHITE, fill)
                }
                BtnKind::Danger => {
                    let (fg, bg, border) = tone_colors(theme, Tone::Danger);
                    (bg, fg, border)
                }
                BtnKind::Subtle => {
                    let on = Color::from(ct.on_bg_color());
                    (
                        alpha(on, 0.06),
                        alpha(on, 0.90),
                        Color::from(ct.bg_divider()),
                    )
                }
            };
            cosmic::iced::widget::container::Style {
                background: Some(Background::Color(bg)),
                text_color: Some(fg),
                border: cosmic::iced::Border {
                    color: border,
                    width: 1.0,
                    radius: TOKENS.radius_sm.into(),
                },
                ..Default::default()
            }
        });
    widget::button::custom(content)
        .width(Length::Fill)
        .padding(0)
        .class(flat_hover_button_class(TOKENS.radius_sm))
        .on_press(on_press)
        .into()
}
