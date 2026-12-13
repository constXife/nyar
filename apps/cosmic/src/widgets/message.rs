use cosmic::Element;
use cosmic::iced::{Alignment, Background, Border, Color, Length};
use cosmic::widget;
use nyar_core::Message as ChatMessage;
use nyar_ui_core::Tone;

use crate::message::{MenuAnchor, Message};
use crate::widgets::popup::{PopupPlacement, anchored_popup, context_menu_popup, popup_card};
use crate::widgets::{
    TOKENS, alpha, elevated_box, flat_hover_button_class, h_hairline, muted_caption,
    quick_emoji_btn, to_color, tone_colors, tone_pill,
};

pub fn view_message_row<'a>(
    msg: &'a ChatMessage,
    reply_count: usize,
    is_hovered: bool,
    menu_anchor: Option<MenuAnchor>,
    reactions: &'a [(String, u32, bool)],
) -> Element<'a, Message> {
    let is_menu_open = menu_anchor.is_some();
    let author_name = msg.author.display_name().to_string();
    let body_text = msg
        .content
        .as_plaintext()
        .unwrap_or("[encrypted message]")
        .to_string();
    let initial = author_name
        .chars()
        .next()
        .unwrap_or('?')
        .to_uppercase()
        .to_string();

    let avatar_box = widget::container(widget::text::body(initial).size(15))
        .width(Length::Fixed(36.0))
        .height(Length::Fixed(36.0))
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
        .style(|theme: &cosmic::Theme| {
            let (fg, bg, border) = tone_colors(theme, Tone::Brand);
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
    let avatar = widget::button::custom(avatar_box)
        .padding(0)
        .class(flat_hover_button_class(TOKENS.radius_md))
        .on_press(Message::OpenProfile(author_name.clone()));

    let msg_id = msg.id;

    let mut header_row = widget::row::with_children(vec![
        widget::button::link(author_name.clone())
            .padding(0)
            .on_press(Message::OpenProfile(author_name))
            .into(),
        muted_caption(&msg.created_at.format("%H:%M").to_string()),
        widget::space::horizontal().into(),
    ])
    .spacing(6)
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
        .height(Length::Fixed(34.0))
        .align_y(Alignment::Center);

    let mut content = widget::column::with_capacity(5)
        .spacing(3)
        .width(Length::Fill)
        .push(header_slot)
        .push(widget::text::body(body_text.clone()).size(16));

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
        .spacing(14)
        .align_y(Alignment::Start);

    let boxed = widget::container(row)
        .width(Length::Fill)
        .padding([14, 22])
        .style(move |theme: &cosmic::Theme| {
            let bg = if is_hovered || is_menu_open {
                alpha(Color::from(theme.cosmic().on_bg_color()), 0.045)
            } else {
                Color::TRANSPARENT
            };
            cosmic::iced::widget::container::Style {
                background: Some(Background::Color(bg)),
                ..Default::default()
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

    let mut emoji_strip = widget::row::with_capacity(frequent.len() + 2)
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
    emoji_strip = emoji_strip.push(quick_emoji_btn(
        "+",
        Message::CardActionClicked("Open full reaction picker".into()),
    ));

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
                body: body_text,
            },
        ),
        context_menu_item(
            "◉",
            "Live Card",
            false,
            Message::CardActionClicked("Create Live Card".into()),
        ),
        context_menu_item(
            "⏰",
            "Remind",
            false,
            Message::CardActionClicked("Remind (1h)".into()),
        ),
        context_menu_item(
            "📌",
            "Pin",
            false,
            Message::CardActionClicked("Pinned".into()),
        ),
        context_menu_item(
            "📋",
            "Copy",
            false,
            Message::CardActionClicked("Copied".into()),
        ),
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
