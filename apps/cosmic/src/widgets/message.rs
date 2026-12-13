use std::collections::HashMap;

use cosmic::Element;
use cosmic::iced::{Alignment, Background, Color, Length};
use cosmic::widget;
use nyar_client::WorkspaceMemberInfo;
use nyar_core::Message as ChatMessage;
use nyar_ui_core::Tone;

use crate::message::{MenuAnchor, Message};
use crate::widgets::popup::{PopupPlacement, anchored_popup, context_menu_popup, popup_card};
use crate::widgets::{
    TOKENS, alpha, elevated_box, flat_hover_button_class, h_hairline, muted_caption,
    quick_emoji_btn, render_avatar, to_color, tone_pill,
};

#[derive(Debug, Clone, Copy, Default)]
pub struct MessageRowState {
    pub reply_count: usize,
    pub is_hovered: bool,
    pub is_highlighted: bool,
    pub menu_anchor: Option<MenuAnchor>,
}

pub fn view_message_row<'a>(
    msg: &'a ChatMessage,
    row_state: MessageRowState,
    reactions: &'a [(String, u32, bool)],
    members: &'a [WorkspaceMemberInfo],
    avatar_cache: &'a HashMap<String, widget::image::Handle>,
) -> Element<'a, Message> {
    let MessageRowState {
        reply_count,
        is_hovered,
        is_highlighted,
        menu_anchor,
    } = row_state;
    let is_menu_open = menu_anchor.is_some();
    let author_handle = msg.author.display_name().to_string();
    let member = members
        .iter()
        .find(|m| m.handle.eq_ignore_ascii_case(&author_handle));
    let author_label = member
        .map(|m| m.display_name.clone())
        .unwrap_or_else(|| author_handle.clone());
    let avatar_handle = member
        .and_then(|m| m.avatar_blob_sha256.as_deref())
        .and_then(|sha| avatar_cache.get(sha));
    let body_text = msg
        .content
        .as_plaintext()
        .unwrap_or("[encrypted message]")
        .to_string();
    let initials: String = author_label
        .split_whitespace()
        .filter_map(|w| w.chars().next())
        .take(2)
        .collect::<String>()
        .to_uppercase();
    let initial = if initials.is_empty() {
        "?".to_string()
    } else {
        initials
    };

    let avatar_tone = match author_handle
        .bytes()
        .fold(0usize, |acc, b| acc.wrapping_add(b as usize))
        % 4
    {
        0 => Tone::Success,
        1 => Tone::Warning,
        2 => Tone::Brand,
        _ => Tone::Danger,
    };

    let avatar_box = render_avatar(
        34.0,
        TOKENS.radius_lg,
        initial,
        13.0,
        avatar_handle,
        avatar_tone,
    );
    let avatar = widget::button::custom(avatar_box)
        .padding(0)
        .class(flat_hover_button_class(TOKENS.radius_lg))
        .on_press(Message::OpenProfile(author_handle.clone()));

    let msg_id = msg.id;

    let author_btn = widget::button::custom(
        widget::container(
            widget::text::body(author_label)
                .size(14)
                .font(cosmic::font::semibold()),
        )
        .style(
            |theme: &cosmic::Theme| cosmic::iced::widget::container::Style {
                text_color: Some(Color::from(theme.cosmic().on_bg_color())),
                ..Default::default()
            },
        ),
    )
    .padding(0)
    .class(flat_hover_button_class(4.0))
    .on_press(Message::OpenProfile(author_handle));

    let mut header_row = widget::row::with_children(vec![
        author_btn.into(),
        muted_caption(&msg.created_at.format("%H:%M").to_string()),
        widget::space::horizontal().into(),
    ])
    .spacing(8)
    .align_y(Alignment::Center);

    if is_hovered || is_menu_open {
        // When opened via `⋯`, anchor right-aligned below `⋯` so it stays
        // cleanly inside the center panel and never spills into Members.
        let more_btn = anchored_popup(
            quick_emoji_btn(
                "⋯",
                Message::OpenMessageMenu {
                    id: msg_id,
                    anchor: MenuAnchor::Button,
                },
            ),
            (menu_anchor == Some(MenuAnchor::Button)).then(|| view_message_context_menu(msg)),
            PopupPlacement::BottomEnd { gap: 6.0 },
            true,
            Some(Message::CloseMessageMenu),
        );

        let quick_bar = widget::container(
            widget::row::with_children(vec![
                quick_emoji_btn(
                    "👀",
                    Message::AddReaction {
                        message_id: msg_id,
                        emoji: "👀".into(),
                    },
                ),
                quick_emoji_btn(
                    "🚀",
                    Message::AddReaction {
                        message_id: msg_id,
                        emoji: "🚀".into(),
                    },
                ),
                quick_emoji_btn(
                    "✅",
                    Message::AddReaction {
                        message_id: msg_id,
                        emoji: "✅".into(),
                    },
                ),
                quick_emoji_btn(
                    "↩",
                    Message::OpenMessageThread {
                        thread_id: msg_id,
                        title: body_text.clone(),
                    },
                ),
                more_btn,
            ])
            .spacing(4)
            .align_y(Alignment::Center),
        )
        .padding([2, 4])
        .style(|theme: &cosmic::Theme| elevated_box(theme, TOKENS.radius_md));

        header_row = header_row.push(quick_bar);
    }

    // Constant height prevents any vertical jump when hover toolbar appears.
    let header_slot = widget::container(header_row)
        .width(Length::Fill)
        .height(Length::Fixed(24.0))
        .align_y(Alignment::Center);

    let mut content = widget::column::with_capacity(5)
        .spacing(2)
        .width(Length::Fill)
        .push(header_slot)
        .push(widget::text::body(body_text.clone()).size(15));

    if !reactions.is_empty() || reply_count > 0 {
        let mut meta_items: Vec<Element<'a, Message>> = reactions
            .iter()
            .map(|(emoji, count, reacted_by_me)| {
                let tone = if *reacted_by_me {
                    Tone::Brand
                } else {
                    Tone::Muted
                };
                widget::button::custom(tone_pill(&format!("{emoji} {count}"), tone))
                    .padding(0)
                    .class(flat_hover_button_class(TOKENS.radius_sm))
                    .on_press(Message::AddReaction {
                        message_id: msg_id,
                        emoji: emoji.clone(),
                    })
                    .into()
            })
            .collect();

        if reply_count > 0 {
            let label = if reply_count == 1 {
                "1 reply →".to_string()
            } else {
                format!("{reply_count} replies →")
            };
            meta_items.push(
                widget::button::link(label)
                    .padding(0)
                    .on_press(Message::OpenMessageThread {
                        thread_id: msg_id,
                        title: body_text,
                    })
                    .into(),
            );
        }

        content = content.push(
            widget::row::with_children(meta_items)
                .spacing(6)
                .align_y(Alignment::Center),
        );
    }

    let row = widget::row::with_children(vec![avatar.into(), content.into()])
        .spacing(12)
        .align_y(Alignment::Start);

    let boxed = widget::container(row)
        .width(Length::Fill)
        .padding([7, 22])
        .style(move |theme: &cosmic::Theme| {
            let ct = theme.cosmic();
            if is_highlighted {
                let accent = Color::from(ct.accent_color());
                cosmic::iced::widget::container::Style {
                    background: Some(Background::Color(alpha(accent, 0.14))),
                    border: cosmic::iced::Border {
                        color: alpha(accent, 0.45),
                        width: 1.0,
                        radius: TOKENS.radius_sm.into(),
                    },
                    ..Default::default()
                }
            } else {
                let bg = if is_hovered || is_menu_open {
                    alpha(Color::from(ct.on_bg_color()), 0.045)
                } else {
                    Color::TRANSPARENT
                };
                cosmic::iced::widget::container::Style {
                    background: Some(Background::Color(bg)),
                    ..Default::default()
                }
            }
        });

    let hover_area = widget::mouse_area(boxed)
        .on_enter(Message::HoverMessage(Some(msg_id)))
        .on_exit(Message::HoverMessage(None));

    // Right-click anywhere on the message row captures the exact widget-local
    // cursor position and opens the context menu right under the cursor.
    context_menu_popup(
        hover_area,
        (menu_anchor == Some(MenuAnchor::Cursor)).then(|| view_message_context_menu(msg)),
        Message::OpenMessageMenu {
            id: msg_id,
            anchor: MenuAnchor::Cursor,
        },
        Message::CloseMessageMenu,
    )
}

fn view_message_context_menu(msg: &ChatMessage) -> Element<'_, Message> {
    let msg_id = msg.id;
    let frequent = ["👀", "🚀", "✅", "🔥", "👍"];

    let mut emoji_strip = widget::row::with_capacity(frequent.len())
        .spacing(6)
        .align_y(Alignment::Center);
    for emoji in frequent {
        emoji_strip = emoji_strip.push(quick_emoji_btn(
            emoji,
            Message::AddReaction {
                message_id: msg_id,
                emoji: emoji.into(),
            },
        ));
    }

    let body_text = msg
        .content
        .as_plaintext()
        .unwrap_or("[encrypted message]")
        .to_string();
    let menu_col = widget::column::with_children(vec![
        widget::container(emoji_strip).padding([2, 2]).into(),
        h_hairline(),
        context_menu_item(
            "↩",
            "Reply",
            false,
            Message::OpenMessageThread {
                thread_id: msg_id,
                title: body_text.clone(),
            },
        ),
        context_menu_item(
            "✎",
            "Edit",
            false,
            Message::StartEditMessage {
                id: msg_id,
                body: body_text.clone(),
            },
        ),
        context_menu_item("⎘", "Copy text", false, Message::CopyMessageText(body_text)),
        h_hairline(),
        context_menu_item("✕", "Delete", true, Message::DeleteMessage(msg_id)),
    ])
    .spacing(4);

    popup_card(menu_col, Length::Fixed(268.0))
}

fn context_menu_item<'a>(
    glyph: &str,
    label: &str,
    danger: bool,
    on_press: Message,
) -> Element<'a, Message> {
    let color_opt = if danger {
        Some(to_color(TOKENS.danger))
    } else {
        None
    };

    let glyph_el: Element<'a, Message> = match color_opt {
        Some(c) => widget::text::body(glyph.to_string())
            .size(15)
            .class(cosmic::theme::Text::Color(c))
            .into(),
        None => widget::text::body(glyph.to_string()).size(15).into(),
    };

    let label_el: Element<'a, Message> = match color_opt {
        Some(c) => widget::text::body(label.to_string())
            .size(15)
            .class(cosmic::theme::Text::Color(c))
            .into(),
        None => widget::text::body(label.to_string()).size(15).into(),
    };

    let row = widget::row::with_children(vec![
        widget::container(glyph_el)
            .width(Length::Fixed(22.0))
            .align_x(Alignment::Center)
            .into(),
        label_el,
    ])
    .spacing(10)
    .align_y(Alignment::Center);

    let content = widget::container(row).width(Length::Fill).padding([9, 10]);

    widget::button::custom(content)
        .width(Length::Fill)
        .padding(0)
        .class(flat_hover_button_class(TOKENS.radius_md))
        .on_press(on_press)
        .into()
}
