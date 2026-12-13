use cosmic::Element;
use cosmic::iced::{Alignment, Background, Border, Color, Length};
use cosmic::widget;
use nyar_core::{AttentionLevel, CardStatus, LiveCard, PhaseState};
use nyar_ui_core::{CardEntry, phase_glyph, phase_tone, status_label};

use crate::message::Message;
use crate::widgets::{
    BtnKind, SVG_ALERT, SVG_TICK, SVG_WAVE, TOKENS, alpha, flat_hover_button_class, nyar_button,
    nyar_tokens, to_color, tone_caption,
};

#[derive(Debug, Clone, Copy)]
enum StatusVisual {
    Live,
    Success,
    Warning,
    Danger,
    Muted,
}

fn status_visual(
    status: CardStatus,
    attention: AttentionLevel,
) -> (Option<&'static [u8]>, &'static str, StatusVisual) {
    match (status, attention) {
        (CardStatus::Failed, _) | (_, AttentionLevel::WakeUp) => {
            (Some(SVG_ALERT), "Failed", StatusVisual::Danger)
        }
        (CardStatus::Degraded, _) => (Some(SVG_ALERT), "Degraded", StatusVisual::Warning),
        (CardStatus::Succeeded, _) => (Some(SVG_TICK), "Succeeded", StatusVisual::Success),
        (CardStatus::Running, _) => (Some(SVG_WAVE), "Live", StatusVisual::Live),
        (CardStatus::Pending, _) => (None, "Pending", StatusVisual::Muted),
        (CardStatus::Cancelled, _) => (None, "Cancelled", StatusVisual::Muted),
    }
}

fn status_color(theme: &cosmic::Theme, visual: StatusVisual) -> Color {
    let tokens = nyar_tokens(theme);
    match visual {
        StatusVisual::Live => to_color(tokens.live),
        StatusVisual::Success => to_color(tokens.success),
        StatusVisual::Warning => to_color(tokens.warning),
        StatusVisual::Danger => to_color(tokens.danger),
        StatusVisual::Muted => alpha(Color::from(theme.cosmic().on_bg_color()), 0.62),
    }
}

fn status_meta<'a>(
    svg: Option<&'static [u8]>,
    label: &'static str,
    visual: StatusVisual,
) -> Element<'a, Message> {
    let mut row = widget::row::with_capacity(2)
        .spacing(5)
        .align_y(Alignment::Center);

    if let Some(bytes) = svg {
        let icon = widget::icon::icon(widget::icon::from_svg_bytes(bytes).symbolic(true))
            .size(14)
            .class(cosmic::theme::Svg::Custom(std::rc::Rc::new(
                move |theme: &cosmic::Theme| cosmic::iced::widget::svg::Style {
                    color: Some(status_color(theme, visual)),
                },
            )));
        row = row.push(icon);
    }

    row = row.push(
        widget::container(
            widget::text::caption(label)
                .size(12)
                .font(cosmic::font::semibold()),
        )
        .style(
            move |theme: &cosmic::Theme| cosmic::iced::widget::container::Style {
                text_color: Some(status_color(theme, visual)),
                ..Default::default()
            },
        ),
    );

    row.into()
}

fn phase_progress_bar<'a>(card: &'a LiveCard) -> Option<Element<'a, Message>> {
    if card.phases.is_empty() {
        return None;
    }

    let segments: Vec<Element<'a, Message>> = card
        .phases
        .iter()
        .map(|phase| {
            let state = phase.state;
            widget::container(widget::space::horizontal())
                .width(Length::FillPortion(1))
                .height(Length::Fixed(4.0))
                .style(move |theme: &cosmic::Theme| {
                    let tokens = nyar_tokens(theme);
                    let color = match state {
                        PhaseState::Done => to_color(tokens.live),
                        PhaseState::Active => to_color(tokens.brand_active),
                        PhaseState::Failed => to_color(tokens.danger),
                        PhaseState::Warning => to_color(tokens.warning),
                        PhaseState::Pending | PhaseState::Skipped => {
                            Color::from(theme.cosmic().bg_divider())
                        }
                    };
                    cosmic::iced::widget::container::Style {
                        background: Some(Background::Color(color)),
                        border: Border {
                            radius: 4.0.into(),
                            ..Border::default()
                        },
                        ..Default::default()
                    }
                })
                .into()
        })
        .collect();

    Some(
        widget::row::with_children(segments)
            .spacing(4)
            .width(Length::Fill)
            .into(),
    )
}

fn format_metric_value(value: &str, unit: Option<&str>) -> String {
    match unit {
        Some("%") => format!("{value}%"),
        Some(u) if !u.is_empty() => format!("{value} {u}"),
        _ => value.to_string(),
    }
}

fn metrics_footer<'a>(card: &'a LiveCard, include_phase: bool) -> Element<'a, Message> {
    let mut items: Vec<Element<'a, Message>> = Vec::new();

    if include_phase {
        let phase_label = card
            .phases
            .iter()
            .find(|p| matches!(p.state, PhaseState::Failed | PhaseState::Active))
            .map(|p| p.label.as_str())
            .unwrap_or(status_label(card.status));

        items.push(
            widget::container(widget::text::caption(phase_label).size(12))
                .style(
                    |theme: &cosmic::Theme| cosmic::iced::widget::container::Style {
                        text_color: Some(alpha(Color::from(theme.cosmic().on_bg_color()), 0.62)),
                        ..Default::default()
                    },
                )
                .into(),
        );
    }

    for metric in card.metrics.iter().take(3) {
        let val = format_metric_value(&metric.value, metric.unit.as_deref());
        let pair = widget::row::with_children(vec![
            widget::container(widget::text::caption(&metric.label).size(12))
                .style(
                    |theme: &cosmic::Theme| cosmic::iced::widget::container::Style {
                        text_color: Some(alpha(Color::from(theme.cosmic().on_bg_color()), 0.58)),
                        ..Default::default()
                    },
                )
                .into(),
            widget::container(
                widget::text::caption(val)
                    .size(12)
                    .font(cosmic::font::semibold()),
            )
            .style(
                |theme: &cosmic::Theme| cosmic::iced::widget::container::Style {
                    text_color: Some(Color::from(theme.cosmic().on_bg_color())),
                    ..Default::default()
                },
            )
            .into(),
        ])
        .spacing(5)
        .align_y(Alignment::Center);
        items.push(pair.into());
    }

    widget::row::with_children(items)
        .spacing(12)
        .align_y(Alignment::Center)
        .into()
}

fn live_card_container_style(
    theme: &cosmic::Theme,
    visual: StatusVisual,
) -> cosmic::iced::widget::container::Style {
    let ct = theme.cosmic();
    let tokens = nyar_tokens(theme);
    let border_color = match visual {
        StatusVisual::Danger => alpha(to_color(tokens.danger), 0.36),
        StatusVisual::Warning => alpha(to_color(tokens.warning), 0.32),
        _ => Color::from(ct.bg_divider()),
    };
    cosmic::iced::widget::container::Style {
        background: Some(Background::Color(Color::from(
            ct.secondary_container_color(),
        ))),
        border: Border {
            color: border_color,
            width: 1.0,
            radius: TOKENS.radius_lg.into(),
        },
        ..Default::default()
    }
}

pub fn view_compact_card_chip(entry: &CardEntry) -> Element<'_, Message> {
    let card = &entry.card;
    let (svg, label, visual) = status_visual(card.status, entry.attention);

    let header = widget::row::with_children(vec![
        widget::text::body(&card.title)
            .size(14)
            .font(cosmic::font::semibold())
            .into(),
        widget::space::horizontal().into(),
        status_meta(svg, label, visual),
    ])
    .spacing(10)
    .align_y(Alignment::Center);

    let mut body = widget::column::with_capacity(3).spacing(10).push(header);
    if let Some(bar) = phase_progress_bar(card) {
        body = body.push(bar);
    }
    body = body.push(metrics_footer(card, true));

    let content = widget::container(body)
        .width(Length::Fixed(316.0))
        .padding([12, 14])
        .style(move |theme: &cosmic::Theme| live_card_container_style(theme, visual));

    widget::button::custom(content)
        .padding(0)
        .class(flat_hover_button_class(TOKENS.radius_lg))
        .on_press(Message::OpenCardRoom {
            channel_id: card.channel_id,
            entity_key: card.entity_key.clone(),
            title: card.title.clone(),
        })
        .into()
}

pub fn view_full_live_card(entry: &CardEntry) -> Element<'_, Message> {
    let card = &entry.card;
    let (svg, label, visual) = status_visual(card.status, entry.attention);

    let header = widget::row::with_children(vec![
        widget::text::body(&card.title)
            .size(15)
            .font(cosmic::font::semibold())
            .into(),
        widget::space::horizontal().into(),
        status_meta(svg, label, visual),
    ])
    .spacing(12)
    .align_y(Alignment::Center);

    let phase_items: Vec<Element<'_, Message>> = card
        .phases
        .iter()
        .map(|phase| {
            let p_tone = phase_tone(phase.state);
            let text = match &phase.detail {
                Some(d) => format!("{} ({})", phase.label, d),
                None => phase.label.clone(),
            };
            widget::row::with_children(vec![
                tone_caption(phase_glyph(phase.state), p_tone),
                widget::text::body(text).size(13).into(),
            ])
            .spacing(6)
            .align_y(Alignment::Center)
            .into()
        })
        .collect();

    let actions_row: Option<Element<'_, Message>> = if card.actions.is_empty() {
        None
    } else {
        let buttons: Vec<Element<'_, Message>> = card
            .actions
            .iter()
            .enumerate()
            .map(|(idx, action)| {
                let kind = if action.require_confirm {
                    BtnKind::Danger
                } else if idx == 0 {
                    BtnKind::Primary
                } else {
                    BtnKind::Subtle
                };
                nyar_button(
                    &action.label,
                    kind,
                    Message::ExecuteCardAction {
                        workspace_id: card.workspace_id,
                        entity_key: card.entity_key.clone(),
                        action_id: action.id.clone(),
                        label: action.label.clone(),
                        expected_version: card.version,
                    },
                )
            })
            .collect();
        Some(widget::row::with_children(buttons).spacing(8).into())
    };

    let mut inner = widget::column::with_capacity(5).spacing(12).push(header);
    if let Some(bar) = phase_progress_bar(card) {
        inner = inner.push(bar);
    }
    if !card.metrics.is_empty() {
        inner = inner.push(metrics_footer(card, false));
    }
    if !phase_items.is_empty() {
        inner = inner.push(widget::row::with_children(phase_items).spacing(16));
    }
    if let Some(actions) = actions_row {
        inner = inner.push(actions);
    }

    widget::container(inner)
        .width(Length::Fill)
        .padding(16)
        .style(move |theme: &cosmic::Theme| live_card_container_style(theme, visual))
        .into()
}
