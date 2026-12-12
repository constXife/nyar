use cosmic::Element;
use cosmic::iced::{Alignment, Background, Border, Color, Length};
use cosmic::widget;
use nyar_core::{CardStatus, PhaseState};
use nyar_ui_core::{
    CardEntry, Tone, attention_label, card_tone, phase_glyph, phase_tone, status_label,
};

use crate::message::Message;
use crate::widgets::{
    BtnKind, TOKENS, flat_hover_button_class, muted_caption, nyar_button, tone_caption,
    tone_colors, tone_pill,
};

pub fn view_compact_card_chip(entry: &CardEntry) -> Element<'_, Message> {
    let card = &entry.card;
    let tone = card_tone(card.status, entry.attention);

    let glyph = match card.status {
        CardStatus::Failed => "✕",
        CardStatus::Succeeded => "✓",
        _ => "◉",
    };

    let active_phase = card
        .phases
        .iter()
        .find(|p| matches!(p.state, PhaseState::Active | PhaseState::Failed))
        .map(|p| p.label.as_str())
        .unwrap_or(status_label(card.status));

    let content = widget::container(
        widget::row::with_children(vec![
            tone_caption(glyph, tone),
            widget::column::with_children(vec![
                widget::text::body(&card.title).size(14).into(),
                muted_caption(&format!(
                    "{} · {}",
                    active_phase,
                    attention_label(entry.attention)
                )),
            ])
            .spacing(2)
            .into(),
        ])
        .spacing(10)
        .align_y(Alignment::Center),
    )
    .padding([8, 12])
    .style(move |theme: &cosmic::Theme| {
        let (_, bg, border) = tone_colors(theme, tone);
        cosmic::iced::widget::container::Style {
            background: Some(Background::Color(bg)),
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
        .on_press(Message::OpenCardRoom {
            channel_id: card.channel_id,
            entity_key: card.entity_key.clone(),
            title: card.title.clone(),
        })
        .into()
}

pub fn view_full_live_card(entry: &CardEntry) -> Element<'_, Message> {
    let card = &entry.card;
    let tone_kind = card_tone(card.status, entry.attention);

    let badge_text = format!(
        "{} · {}",
        status_label(card.status),
        attention_label(entry.attention)
    );

    let phase_items: Vec<Element<'_, Message>> = card
        .phases
        .iter()
        .map(|phase| {
            let p_tone = phase_tone(phase.state);
            let label = match &phase.detail {
                Some(d) => format!("{} ({})", phase.label, d),
                None => phase.label.clone(),
            };
            widget::row::with_children(vec![
                tone_caption(phase_glyph(phase.state), p_tone),
                widget::text::body(label).into(),
            ])
            .spacing(6)
            .align_y(Alignment::Center)
            .into()
        })
        .collect();

    let metric_pills: Vec<Element<'_, Message>> = card
        .metrics
        .iter()
        .map(|m| {
            let s = match &m.unit {
                Some(unit) => format!("{}: {}{}", m.label, m.value, unit),
                None => format!("{}: {}", m.label, m.value),
            };
            tone_pill(&s, Tone::Muted)
        })
        .collect();

    let actions_row: Element<'_, Message> = if card.status == CardStatus::Failed {
        widget::row::with_children(vec![
            nyar_button(
                "Ack",
                BtnKind::Primary,
                Message::CardActionClicked(format!("Ack {}", card.entity_key)),
            ),
            nyar_button(
                "Rollback",
                BtnKind::Danger,
                Message::CardActionClicked(format!("Rollback {}", card.entity_key)),
            ),
            nyar_button(
                "Silence 1h",
                BtnKind::Subtle,
                Message::CardActionClicked("Silence 1h".into()),
            ),
        ])
        .spacing(8)
        .into()
    } else {
        widget::row::with_children(vec![
            nyar_button(
                "Promote 100%",
                BtnKind::Primary,
                Message::CardActionClicked(format!("Promote {}", card.entity_key)),
            ),
            nyar_button(
                "Rollback",
                BtnKind::Subtle,
                Message::CardActionClicked(format!("Rollback {}", card.entity_key)),
            ),
        ])
        .spacing(8)
        .into()
    };

    let inner = widget::column::with_children(vec![
        widget::row::with_children(vec![
            tone_pill(&badge_text, tone_kind),
            widget::space::horizontal().into(),
            widget::row::with_children(metric_pills).spacing(6).into(),
        ])
        .align_y(Alignment::Center)
        .into(),
        widget::row::with_children(phase_items).spacing(16).into(),
        actions_row,
    ])
    .spacing(10);

    widget::container(inner)
        .width(Length::Fill)
        .padding(14)
        .style(move |theme: &cosmic::Theme| {
            let (_, _, border) = tone_colors(theme, tone_kind);
            cosmic::iced::widget::container::Style {
                background: Some(Background::Color(Color::from(
                    theme.cosmic().secondary_container_color(),
                ))),
                border: Border {
                    color: border,
                    width: 1.0,
                    radius: TOKENS.radius_lg.into(),
                },
                ..Default::default()
            }
        })
        .into()
}
