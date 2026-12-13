use cosmic::Element;
use cosmic::iced::widget::text_editor;
use cosmic::iced::{Alignment, Background, Border, Color, Length, keyboard};
use cosmic::widget;
use nyar_client::WorkspaceMemberInfo;
use nyar_ui_core::Tone;

use crate::message::{ComposerPopover, Message};
use crate::widgets::popup::{PopupPlacement, anchored_popup, popup_card};
use crate::widgets::{
    BtnKind, SVG_PLUS, SVG_SEND, SVG_SMILE, TOKENS, alpha, composer_svg_btn, elevated_box,
    flat_hover_button_class, muted_caption, nyar_icon_button, quick_emoji_btn, tone_caption,
    tone_pill,
};

/// Extracts the active `@query` token at the end of `draft_text` (e.g. `"hi @al"` -> `Some("al")`).
pub fn active_mention_query(draft_text: &str) -> Option<&str> {
    if draft_text.ends_with(char::is_whitespace) {
        return None;
    }
    let last_token = draft_text
        .rsplit(|c: char| c.is_whitespace())
        .next()
        .unwrap_or("");
    last_token.strip_prefix('@')
}

pub fn view_composer<'a>(
    ch_name: &str,
    draft_content: &'a text_editor::Content,
    draft_text: &str,
    attachments: &'a [(String, Option<String>)],
    popover_state: ComposerPopover,
    members: &'a [WorkspaceMemberInfo],
    compact: bool,
) -> Element<'a, Message> {
    let mut box_col = widget::column::with_capacity(4).spacing(10);

    if !attachments.is_empty() {
        let chips: Vec<Element<'a, Message>> = attachments
            .iter()
            .enumerate()
            .map(|(idx, (name, _))| {
                let chip = widget::row::with_children(vec![
                    muted_caption(&format!("📎 {name}")),
                    widget::button::link("×")
                        .on_press(Message::RemoveAttachment(idx))
                        .into(),
                ])
                .spacing(6)
                .align_y(Alignment::Center);
                widget::container(chip)
                    .padding([3, 8])
                    .style(|theme: &cosmic::Theme| elevated_box(theme, TOKENS.radius_sm))
                    .into()
            })
            .collect();
        box_col = box_col.push(widget::row::with_children(chips).spacing(6));
    }

    let line_count = draft_content.line_count().clamp(1, 6);
    let editor_height = (line_count as f32 * 24.0 + 16.0).max(40.0);

    let editor = widget::text_editor::TextEditor::new(draft_content)
        .font(cosmic::font::default())
        .placeholder(format!(
            "Message #{ch_name}…  (/ commands, @ mentions, Markdown)"
        ))
        .size(16)
        .padding([6, 4])
        .height(Length::Fixed(editor_height))
        .on_action(Message::DraftAction)
        .key_binding(|key_press| {
            if key_press.key == keyboard::Key::Named(keyboard::key::Named::Enter)
                && !key_press.modifiers.shift()
            {
                Some(text_editor::Binding::Custom(Message::SendMessage))
            } else {
                text_editor::Binding::from_key_press(key_press)
            }
        })
        .style(|theme: &cosmic::Theme, _status| {
            let ct = theme.cosmic();
            let on = Color::from(ct.on_bg_color());
            text_editor::Style {
                background: Background::Color(Color::TRANSPARENT),
                border: Border {
                    color: Color::TRANSPARENT,
                    width: 0.0,
                    radius: TOKENS.radius_md.into(),
                },
                placeholder: alpha(on, 0.45),
                value: on,
                selection: alpha(Color::from(ct.accent_color()), 0.30),
            }
        });

    box_col = box_col.push(editor);

    // Anchor `+` Attach menu and `☺` Emoji/GIF picker left-aligned above their buttons
    // so they never spill into the left sidebar.
    let plus_btn = anchored_popup(
        composer_svg_btn(
            SVG_PLUS,
            Message::ToggleComposerPopover(ComposerPopover::Attach),
        ),
        (popover_state == ComposerPopover::Attach).then(view_attach_popup),
        PopupPlacement::TopStart { gap: 8.0 },
        true,
        Some(Message::CloseComposerPopover),
    );

    let smile_btn = anchored_popup(
        composer_svg_btn(
            SVG_SMILE,
            Message::ToggleComposerPopover(ComposerPopover::Emoji),
        ),
        (popover_state == ComposerPopover::Emoji).then(view_emoji_popup),
        PopupPlacement::TopStart { gap: 8.0 },
        true,
        Some(Message::CloseComposerPopover),
    );

    let can_send = !draft_text.trim().is_empty() || !attachments.is_empty();
    let primary_action = nyar_icon_button(
        SVG_SEND,
        if can_send {
            BtnKind::Primary
        } else {
            BtnKind::Subtle
        },
        Message::SendMessage,
    );

    let mut action_items: Vec<Element<'_, Message>> =
        vec![plus_btn, smile_btn, widget::space::horizontal().into()];
    if !compact && !draft_text.trim().is_empty() {
        action_items.push(muted_caption("Shift+Enter — new line"));
    }
    action_items.push(primary_action);

    let action_bar = widget::row::with_children(action_items)
        .spacing(6)
        .align_y(Alignment::Center);

    box_col = box_col.push(action_bar);

    let card = widget::container(box_col)
        .width(Length::Fill)
        .padding([10, 14])
        .style(|theme: &cosmic::Theme| elevated_box(theme, TOKENS.radius_md));

    // Anchor `/` slash commands and live-filtered `@` mention popovers above the composer card.
    let trigger_popup = if draft_text.starts_with('/') {
        Some(view_slash_popup(draft_text))
    } else {
        active_mention_query(draft_text).map(|q| view_mention_popup(q, members))
    };

    anchored_popup(
        card,
        trigger_popup,
        PopupPlacement::TopStart { gap: 8.0 },
        false,
        None,
    )
}

fn view_attach_popup<'a>() -> Element<'a, Message> {
    let items: [(&str, &str, Message); 2] = [
        ("↑", "File or Image", Message::PickAttachmentFile),
        (
            "</>",
            "Code / Log Snippet",
            Message::InsertDraftSnippet("```\n\n```".into()),
        ),
    ];
    let mut pop = widget::column::with_capacity(items.len() + 1)
        .spacing(4)
        .push(muted_caption("ATTACH"));
    for (glyph, label, msg) in items {
        let row = widget::row::with_children(vec![
            widget::container(widget::text::body(glyph).size(15))
                .width(Length::Fixed(24.0))
                .align_x(Alignment::Center)
                .into(),
            widget::text::body(label).size(15).into(),
        ])
        .spacing(10)
        .align_y(Alignment::Center);

        let btn =
            widget::button::custom(widget::container(row).width(Length::Fill).padding([8, 10]))
                .width(Length::Fill)
                .padding(0)
                .class(flat_hover_button_class(TOKENS.radius_md))
                .on_press(msg);
        pop = pop.push(btn);
    }
    popup_card(pop, Length::Fixed(256.0))
}

fn view_emoji_popup<'a>() -> Element<'a, Message> {
    let tabs = widget::row::with_children(vec![
        tone_pill("Emoji", Tone::Brand),
        tone_pill("GIF", Tone::Muted),
        tone_pill("Custom", Tone::Muted),
    ])
    .spacing(6);
    let emojis = ["👀", "🚀", "✅", "🔥", "👍", "⚡", "🛠️", "🎯"];
    let row = widget::row::with_children(
        emojis
            .into_iter()
            .map(|e| quick_emoji_btn(e, Message::InsertDraftSnippet(e.into())))
            .collect::<Vec<_>>(),
    )
    .spacing(6);
    let pop = widget::column::with_children(vec![tabs.into(), row.into()]).spacing(10);
    popup_card(pop, Length::Fixed(332.0))
}

fn view_slash_popup<'a>(draft_text: &str) -> Element<'a, Message> {
    let filter = draft_text.trim_start_matches('/').to_lowercase();
    let commands = [
        ("/triage", "Correlate & triage alerts via @ops-agent"),
        ("/incident", "Open an ICM war-room LiveCard"),
        ("/silence", "Mute noisy alerts (15m / 1h)"),
        ("/remind", "Set a reminder"),
    ];
    let mut pop = widget::column::with_capacity(commands.len() + 1)
        .spacing(4)
        .push(muted_caption("COMMANDS"));
    for (cmd, desc) in commands {
        if filter.is_empty() || cmd.contains(&filter) {
            let row = widget::row::with_children(vec![
                tone_caption(cmd, Tone::Brand),
                muted_caption(desc),
            ])
            .spacing(10)
            .align_y(Alignment::Center);
            let btn =
                widget::button::custom(widget::container(row).width(Length::Fill).padding([7, 10]))
                    .width(Length::Fill)
                    .padding(0)
                    .class(flat_hover_button_class(TOKENS.radius_md))
                    .on_press(Message::InsertDraftSnippet(cmd.into()));
            pop = pop.push(btn);
        }
    }
    popup_card(pop, Length::Fixed(420.0))
}

fn view_mention_popup<'a>(query: &str, members: &'a [WorkspaceMemberInfo]) -> Element<'a, Message> {
    let q = query.to_lowercase();

    let mut pop = widget::column::with_capacity(members.len() + 2)
        .spacing(4)
        .push(muted_caption("WORKSPACE MEMBERS"));

    let mut count = 0usize;

    for member in members {
        let effective = member.effective_handle();
        let handle = format!("@{effective}");
        let matches = q.is_empty()
            || effective.to_lowercase().contains(&q)
            || member.handle.to_lowercase().contains(&q)
            || member.display_name.to_lowercase().contains(&q)
            || member.roles.iter().any(|r| r.to_lowercase().contains(&q));
        if !matches {
            continue;
        }
        count += 1;
        let mut row = widget::row::with_capacity(4)
            .spacing(8)
            .align_y(Alignment::Center)
            .push(tone_caption(&handle, Tone::Brand));
        if !member.display_name.eq_ignore_ascii_case(effective) {
            row = row.push(muted_caption(&member.display_name));
        }
        row = row.push(widget::space::horizontal());
        if let Some(first_role) = member.roles.first() {
            let role_tone = if first_role == "owner" || first_role == "@oncall" {
                Tone::Danger
            } else {
                Tone::Muted
            };
            row = row.push(tone_pill(first_role, role_tone));
        }
        let btn =
            widget::button::custom(widget::container(row).width(Length::Fill).padding([7, 10]))
                .width(Length::Fill)
                .padding(0)
                .class(flat_hover_button_class(TOKENS.radius_md))
                .on_press(Message::InsertDraftSnippet(handle));
        pop = pop.push(btn);
    }

    if count == 0 {
        let empty_msg = if members.is_empty() {
            "No workspace members loaded yet".to_string()
        } else {
            format!("No matching members for \"@{query}\"")
        };
        pop = pop.push(widget::container(muted_caption(&empty_msg)).padding([6, 10]));
    }

    popup_card(pop, Length::Fixed(380.0))
}
