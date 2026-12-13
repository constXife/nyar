use std::collections::HashMap;

use cosmic::Element;
use cosmic::iced::widget::scrollable;
use cosmic::iced::{Alignment, Background, Border, Color, Length};
use cosmic::widget;
use nyar_client::{PresenceState, WorkspaceMemberInfo};
use nyar_core::{CardStatus, ChannelKind, EntityId};
use nyar_ui_core::{AppState, ConnectionState, Tone};

use crate::message::{CenterView, Message, PresenceStatus, RailTab, RightView, WorkspaceProfile};
use crate::widgets::popup::{PopupPlacement, anchored_popup, popup_card};
use crate::widgets::{
    BtnKind, SVG_CHAT, SVG_CLOSE, SVG_GEAR, SVG_PLUS, TOKENS, alpha, brand_mark, colored_caption,
    elevated_box, flat_hover_button_class, h_hairline, muted_caption, nyar_button, render_avatar,
    to_color, tone_caption, tone_pill,
};

pub const RAIL_WIDTH: f32 = 68.0;

fn presence_color(status: PresenceStatus) -> Color {
    match status {
        PresenceStatus::Online => to_color(TOKENS.success),
        PresenceStatus::OnCall => to_color(TOKENS.danger),
        PresenceStatus::Focus => to_color(TOKENS.warning),
        PresenceStatus::Dnd => to_color(TOKENS.text_muted),
    }
}

pub fn view_workspace_rail<'a>(
    workspaces: &'a [WorkspaceProfile],
    active_idx: usize,
    active_tab: RailTab,
    profile_menu_open: bool,
    connection: &'a ConnectionState,
    avatar_cache: &'a HashMap<String, widget::image::Handle>,
) -> Element<'a, Message> {
    let mut ws_col = widget::column::with_capacity(workspaces.len() + 1)
        .spacing(12)
        .align_x(Alignment::Center);

    for (idx, ws) in workspaces.iter().enumerate() {
        let is_active = idx == active_idx;
        let inner: Element<'a, Message> = if ws.use_logo {
            brand_mark()
        } else {
            widget::text::title3(ws.short_mark.as_str()).into()
        };

        let icon_box = widget::container(inner)
            .width(Length::Fixed(44.0))
            .height(Length::Fixed(44.0))
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .style(move |theme: &cosmic::Theme| {
                let ct = theme.cosmic();
                let (bg, border) = if is_active {
                    let accent = Color::from(ct.accent_color());
                    (alpha(accent, 0.22), accent)
                } else {
                    (
                        Color::from(ct.secondary_container_color()),
                        Color::from(ct.bg_divider()),
                    )
                };
                cosmic::iced::widget::container::Style {
                    background: Some(Background::Color(bg)),
                    border: Border {
                        color: border,
                        width: if is_active { 1.5 } else { 1.0 },
                        radius: 12.0.into(),
                    },
                    ..Default::default()
                }
            });

        let has_alert = ws.has_urgent_alert;
        let pill_height = if is_active {
            26.0
        } else if has_alert {
            10.0
        } else {
            0.0
        };
        let pill_bar = widget::container(widget::space::vertical())
            .width(Length::Fixed(3.5))
            .height(Length::Fixed(pill_height))
            .style(move |theme: &cosmic::Theme| {
                let color = if is_active {
                    Color::from(theme.cosmic().accent_color())
                } else {
                    to_color(TOKENS.danger)
                };
                cosmic::iced::widget::container::Style {
                    background: Some(Background::Color(color)),
                    border: Border {
                        radius: 2.0.into(),
                        ..Border::default()
                    },
                    ..Default::default()
                }
            });

        let ws_btn = widget::button::custom(icon_box)
            .padding(0)
            .class(flat_hover_button_class(12.0))
            .on_press(Message::SelectWorkspace(idx));

        let row = widget::row::with_children(vec![
            pill_bar.into(),
            widget::space::horizontal().width(Length::Fixed(7.0)).into(),
            ws_btn.into(),
            widget::space::horizontal()
                .width(Length::Fixed(10.0))
                .into(),
        ])
        .align_y(Alignment::Center);

        ws_col = ws_col.push(row);
    }

    let add_ws_btn = rail_svg_button(SVG_PLUS, false, Message::ToggleCreateWorkspace);
    ws_col = ws_col.push(add_ws_btn);

    let nav_col = widget::column::with_children(vec![rail_svg_button(
        SVG_CHAT,
        active_tab == RailTab::Channels,
        Message::SelectRailTab(RailTab::Channels),
    )])
    .spacing(10)
    .align_x(Alignment::Center);

    let active_ws = workspaces.get(active_idx).unwrap_or(&workspaces[0]);

    let avatar_initial = active_ws
        .display_name
        .chars()
        .next()
        .unwrap_or('?')
        .to_uppercase()
        .to_string();
    let dot_color = match connection {
        ConnectionState::Connected => presence_color(active_ws.presence),
        ConnectionState::Connecting => to_color(TOKENS.warning),
        ConnectionState::Disconnected(_) => to_color(TOKENS.danger),
    };

    let self_avatar_handle = active_ws
        .avatar_blob_sha256
        .as_deref()
        .and_then(|sha| avatar_cache.get(sha));
    let avatar_box = render_avatar(
        42.0,
        12.0,
        avatar_initial,
        16.0,
        self_avatar_handle,
        Tone::Brand,
    );

    let status_dot = widget::container(widget::space::horizontal().width(Length::Fixed(0.0)))
        .width(Length::Fixed(13.0))
        .height(Length::Fixed(13.0))
        .style(
            move |theme: &cosmic::Theme| cosmic::iced::widget::container::Style {
                background: Some(Background::Color(dot_color)),
                border: Border {
                    color: Color::from(theme.cosmic().bg_color()),
                    width: 2.5,
                    radius: 7.0.into(),
                },
                ..Default::default()
            },
        );

    let avatar_stack = cosmic::iced::widget::stack![
        widget::container(avatar_box)
            .width(Length::Fixed(46.0))
            .height(Length::Fixed(46.0))
            .align_x(Alignment::Center)
            .align_y(Alignment::Center),
        widget::container(status_dot)
            .width(Length::Fixed(46.0))
            .height(Length::Fixed(46.0))
            .align_x(Alignment::End)
            .align_y(Alignment::End),
    ];

    let avatar_btn = widget::button::custom(avatar_stack)
        .padding(0)
        .class(flat_hover_button_class(12.0))
        .on_press(Message::ToggleSelfProfileMenu);

    let avatar_with_popup = anchored_popup(
        avatar_btn,
        profile_menu_open.then(|| view_self_profile_popup(active_ws)),
        PopupPlacement::TopStart { gap: 10.0 },
        true,
        Some(Message::CloseSelfProfileMenu),
    );

    let settings_btn = rail_svg_button(SVG_GEAR, false, Message::OpenSettings);

    let rail_col = widget::column::with_children(vec![
        ws_col.into(),
        widget::container(h_hairline()).padding([6, 14]).into(),
        nav_col.into(),
        widget::space::vertical().into(),
        settings_btn,
        avatar_with_popup,
    ])
    .spacing(12)
    .align_x(Alignment::Center)
    .height(Length::Fill);

    widget::container(rail_col)
        .width(Length::Fixed(RAIL_WIDTH))
        .height(Length::Fill)
        .padding([16, 0])
        .style(
            |theme: &cosmic::Theme| cosmic::iced::widget::container::Style {
                background: Some(Background::Color(Color::from(theme.cosmic().bg_color()))),
                ..Default::default()
            },
        )
        .into()
}

fn rail_svg_button<'a>(
    svg_bytes: &'static [u8],
    active: bool,
    on_press: Message,
) -> Element<'a, Message> {
    let icon = widget::svg(widget::svg::Handle::from_memory(svg_bytes))
        .width(Length::Fixed(22.0))
        .height(Length::Fixed(22.0))
        .class(cosmic::theme::Svg::Custom(std::rc::Rc::new(move |theme| {
            let ct = theme.cosmic();
            let color = if active {
                Color::from(ct.accent_color())
            } else {
                alpha(Color::from(ct.on_bg_color()), 0.72)
            };
            cosmic::iced::widget::svg::Style { color: Some(color) }
        })));

    let content = widget::container(icon)
        .width(Length::Fixed(42.0))
        .height(Length::Fixed(42.0))
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
        .style(move |theme: &cosmic::Theme| {
            let bg = if active {
                alpha(Color::from(theme.cosmic().accent_color()), 0.16)
            } else {
                Color::TRANSPARENT
            };
            cosmic::iced::widget::container::Style {
                background: Some(Background::Color(bg)),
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

fn view_self_profile_popup<'a>(ws: &'a WorkspaceProfile) -> Element<'a, Message> {
    let dot_color = presence_color(ws.presence);

    let header = widget::column::with_children(vec![
        muted_caption(&format!("WORKSPACE · {}", ws.name.to_uppercase())),
        widget::text::title4(ws.display_name.as_str()).into(),
        widget::row::with_children(vec![
            tone_pill(&format!("@{}", ws.effective_handle()), Tone::Brand),
            colored_caption("●", dot_color),
            muted_caption(&ws.custom_status),
        ])
        .spacing(8)
        .align_y(Alignment::Center)
        .into(),
    ])
    .spacing(5);

    let statuses = [
        PresenceStatus::Online,
        PresenceStatus::OnCall,
        PresenceStatus::Focus,
        PresenceStatus::Dnd,
    ];

    let mut status_col = widget::column::with_capacity(statuses.len() + 1)
        .spacing(2)
        .push(muted_caption("PRESENCE IN THIS WORKSPACE"));

    for st in statuses {
        let selected = ws.presence == st;
        let row = widget::row::with_children(vec![
            colored_caption("●", presence_color(st)),
            widget::text::body(st.label()).size(15).into(),
            widget::space::horizontal().into(),
            if selected {
                tone_caption("✓", Tone::Brand)
            } else {
                widget::space::horizontal().width(Length::Fixed(1.0)).into()
            },
        ])
        .spacing(8)
        .align_y(Alignment::Center);

        status_col = status_col.push(
            widget::button::custom(widget::container(row).width(Length::Fill).padding([8, 10]))
                .width(Length::Fill)
                .padding(0)
                .class(flat_hover_button_class(TOKENS.radius_sm))
                .on_press(Message::SetPresence(st)),
        );
    }

    let action_btn = |label: &'static str, msg: Message| -> Element<'a, Message> {
        widget::button::custom(
            widget::container(widget::text::body(label).size(15))
                .width(Length::Fill)
                .padding([8, 10]),
        )
        .width(Length::Fill)
        .padding(0)
        .class(flat_hover_button_class(TOKENS.radius_sm))
        .on_press(msg)
        .into()
    };

    let col = widget::column::with_children(vec![
        header.into(),
        h_hairline(),
        status_col.into(),
        h_hairline(),
        action_btn("Edit workspace profile", Message::OpenSettings),
        action_btn("Settings & active devices", Message::OpenSettings),
        h_hairline(),
        widget::button::custom(
            widget::container(tone_caption("Sign out", Tone::Danger))
                .width(Length::Fill)
                .padding([8, 10]),
        )
        .width(Length::Fill)
        .padding(0)
        .class(flat_hover_button_class(TOKENS.radius_sm))
        .on_press(Message::SignOut)
        .into(),
    ])
    .spacing(8);

    popup_card(col, Length::Fixed(310.0))
}

#[derive(Debug, Clone)]
pub struct CreateChannelError {
    pub message: String,
    pub existing_channel: Option<(EntityId, String)>,
}

pub struct SidebarOptions<'a> {
    pub width: f32,
    pub scroll_id: &'a widget::Id,
    pub channels_collapsed: bool,
    pub payments_collapsed: bool,
    pub creating_channel: bool,
    pub new_channel_name: &'a str,
    pub create_channel_input_id: &'a widget::Id,
    pub create_channel_error: Option<&'a CreateChannelError>,
    pub creating_workspace: bool,
    pub new_workspace_name: &'a str,
    pub create_workspace_input_id: &'a widget::Id,
    pub is_live_server: bool,
}

pub fn is_payments_channel(name: &str) -> bool {
    name == "payments-dev" || name == "rfc-architecture"
}

pub fn view_sidebar<'a>(
    state: &'a AppState,
    workspace: &'a WorkspaceProfile,
    center_view: &'a CenterView,
    opts: SidebarOptions<'a>,
) -> Element<'a, Message> {
    let mut ws_header_items: Vec<Element<'_, Message>> = vec![
        widget::row::with_children(vec![widget::text::title4(workspace.name.as_str()).into()])
            .spacing(8)
            .align_y(Alignment::Center)
            .into(),
    ];
    match &state.connection {
        ConnectionState::Connected => {}
        ConnectionState::Connecting => {
            ws_header_items.push(
                widget::row::with_children(vec![
                    colored_caption("●", to_color(TOKENS.warning)),
                    muted_caption("Connecting…"),
                ])
                .spacing(6)
                .align_y(Alignment::Center)
                .into(),
            );
        }
        ConnectionState::Disconnected(_) => {
            ws_header_items.push(
                widget::row::with_children(vec![
                    colored_caption("●", to_color(TOKENS.danger)),
                    muted_caption("Reconnecting…"),
                ])
                .spacing(6)
                .align_y(Alignment::Center)
                .into(),
            );
        }
    }
    let workspace_header =
        widget::container(widget::column::with_children(ws_header_items).spacing(4))
            .width(Length::Fill)
            .height(Length::Fixed(42.0))
            .align_y(Alignment::Center);

    let quick_jump = widget::button::custom(
        widget::container(
            widget::row::with_children(vec![
                muted_caption("Search or jump…"),
                widget::space::horizontal().into(),
                tone_pill("Ctrl+K", Tone::Muted),
            ])
            .align_y(Alignment::Center),
        )
        .width(Length::Fill)
        .padding([8, 12])
        .style(|theme: &cosmic::Theme| elevated_box(theme, TOKENS.radius_sm)),
    )
    .width(Length::Fill)
    .padding(0)
    .class(flat_hover_button_class(TOKENS.radius_sm))
    .on_press(Message::OpenPalette(String::new()));

    let add_ch_btn = widget::button::custom(
        widget::container(muted_caption("+"))
            .padding([0, 6])
            .align_y(Alignment::Center),
    )
    .padding(0)
    .class(flat_hover_button_class(TOKENS.radius_sm))
    .on_press(Message::ToggleCreateChannel);

    let channels_chevron = if opts.channels_collapsed {
        "▸  CHANNELS"
    } else {
        "▾  CHANNELS"
    };
    let channels_header_btn = widget::button::custom(
        widget::container(muted_caption(channels_chevron))
            .padding([2, 4])
            .align_y(Alignment::Center),
    )
    .padding(0)
    .class(flat_hover_button_class(TOKENS.radius_sm))
    .on_press(Message::ToggleChannelsSection);

    let mut general_col = widget::column::with_capacity(state.channels.len() + 8)
        .spacing(4)
        .push(
            widget::container(
                widget::row::with_children(vec![
                    channels_header_btn.into(),
                    widget::space::horizontal().into(),
                    add_ch_btn.into(),
                ])
                .align_y(Alignment::Center),
            )
            .padding([0, 4, 4, 0]),
        );

    if opts.creating_channel {
        let mut form_col = widget::column::with_capacity(3).spacing(6).push(
            widget::text_input("new-channel", opts.new_channel_name)
                .id(opts.create_channel_input_id.clone())
                .on_input(Message::NewChannelNameChanged)
                .on_submit(|_| Message::SubmitCreateChannel),
        );
        if let Some(err) = opts.create_channel_error {
            form_col = form_col.push(colored_caption(&err.message, to_color(TOKENS.danger)));
            if let Some((existing_id, ref existing_name)) = err.existing_channel {
                let open_existing_btn = widget::button::custom(
                    widget::container(tone_caption(&format!("Open #{existing_name}"), Tone::Brand))
                        .padding([4, 8])
                        .style(|theme: &cosmic::Theme| elevated_box(theme, TOKENS.radius_sm)),
                )
                .padding(0)
                .class(flat_hover_button_class(TOKENS.radius_sm))
                .on_press(Message::SelectChannel(existing_id));
                form_col = form_col.push(open_existing_btn);
            }
        } else {
            form_col = form_col.push(muted_caption("a-z, 0-9, -, _ · Enter / Esc"));
        }
        general_col = general_col.push(widget::container(form_col).padding([0, 2, 6, 2]));
    }

    if opts.creating_workspace {
        general_col = general_col.push(
            widget::column::with_children(vec![
                muted_caption("NEW WORKSPACE"),
                widget::text_input("workspace name", opts.new_workspace_name)
                    .id(opts.create_workspace_input_id.clone())
                    .on_input(Message::NewWorkspaceNameChanged)
                    .on_submit(|_| Message::SubmitCreateWorkspace)
                    .into(),
            ])
            .spacing(4)
            .padding([0, 2, 6, 2]),
        );
    }

    let payments_chevron = if opts.payments_collapsed {
        "▸  PAYMENTS"
    } else {
        "▾  PAYMENTS"
    };
    let payments_header_btn = widget::button::custom(
        widget::container(muted_caption(payments_chevron))
            .padding([2, 4])
            .align_y(Alignment::Center),
    )
    .padding(0)
    .class(flat_hover_button_class(TOKENS.radius_sm))
    .on_press(Message::TogglePaymentsSection);

    let mut payments_team_col = widget::column::with_capacity(state.channels.len() + 2)
        .spacing(4)
        .push(widget::container(payments_header_btn).padding([4, 4, 4, 0]));
    let mut has_payments_channels = false;

    let all_cards = state.all_cards();
    let active_thread_key = match center_view {
        CenterView::Thread { entity_key, .. } => entity_key.as_deref(),
        CenterView::Channel | CenterView::Settings => None,
    };

    for ch in &state.channels {
        if ch.name.starts_with("dm:") {
            continue;
        }
        let is_payments = is_payments_channel(&ch.name);
        if is_payments {
            has_payments_channels = true;
            if opts.payments_collapsed {
                continue;
            }
        } else if opts.channels_collapsed {
            continue;
        }
        let prefix = match ch.kind {
            ChannelKind::Text => "#",
            ChannelKind::Forum => "▤",
            ChannelKind::Voice => "🔊",
        };
        let is_active = state.active_channel_id == Some(ch.id) && active_thread_key.is_none();
        let row = sidebar_item_row(
            &format!("{prefix}  {}", ch.name),
            is_active,
            None,
            Some(Message::SelectChannel(ch.id)),
        );

        if is_payments {
            payments_team_col = payments_team_col.push(row);
        } else {
            general_col = general_col.push(row);
        }

        for entry in all_cards.iter().filter(|e| {
            e.card.channel_id == ch.id
                && matches!(
                    e.card.status,
                    CardStatus::Running | CardStatus::Degraded | CardStatus::Failed
                )
        }) {
            let (glyph, tone) = match entry.card.status {
                CardStatus::Failed => ("✕", Tone::Danger),
                CardStatus::Degraded => ("▲", Tone::Warning),
                _ => ("◉", Tone::Brand),
            };
            let short_label = entry
                .card
                .entity_key
                .split(':')
                .skip(1)
                .collect::<Vec<_>>()
                .join(":");
            let short_label = if short_label.is_empty() {
                entry.card.entity_key.clone()
            } else {
                short_label
            };
            let trailing: Option<Element<'_, Message>> = None;
            let is_room_active = active_thread_key == Some(entry.card.entity_key.as_str());
            let sub = sidebar_subroom_row(
                glyph,
                tone,
                &short_label,
                is_room_active,
                trailing,
                Message::OpenCardRoom {
                    channel_id: ch.id,
                    entity_key: entry.card.entity_key.clone(),
                    title: entry.card.title.clone(),
                },
            );
            if is_payments {
                payments_team_col = payments_team_col.push(sub);
            } else {
                general_col = general_col.push(sub);
            }
        }
    }

    let mut dms_col = widget::column::with_capacity(8)
        .spacing(4)
        .push(widget::container(muted_caption("DIRECT MESSAGES")).padding([0, 4, 4, 4]));
    let mut dm_count = 0usize;
    for ch in &state.channels {
        if let Some(rest) = ch.name.strip_prefix("dm:") {
            let peer = rest
                .split(':')
                .find(|h| !h.eq_ignore_ascii_case(&state.username))
                .unwrap_or(rest);
            let is_active = state.active_channel_id == Some(ch.id) && active_thread_key.is_none();
            dms_col = dms_col.push(sidebar_item_row(
                &format!("@  {peer}"),
                is_active,
                None,
                Some(Message::SelectChannel(ch.id)),
            ));
            dm_count += 1;
        }
    }
    if dm_count == 0 {
        let _ = opts.is_live_server;
        dms_col = dms_col
            .push(widget::container(muted_caption("No direct messages yet")).padding([2, 6]));
    }

    let mut scroll_items: Vec<Element<'_, Message>> = vec![general_col.into()];
    if has_payments_channels {
        scroll_items.push(payments_team_col.into());
    }
    scroll_items.push(widget::container(h_hairline()).padding([4, 0]).into());
    scroll_items.push(dms_col.into());

    let list_scroller = widget::scrollable(
        widget::column::with_children(scroll_items)
            .spacing(14)
            .padding([0, 4, 12, 0]),
    )
    .id(opts.scroll_id.clone())
    .height(Length::Fill)
    .direction(scrollable::Direction::Vertical(
        scrollable::Scrollbar::new().width(6).scroller_width(4),
    ));

    let col = widget::column::with_children(vec![
        workspace_header.into(),
        h_hairline(),
        quick_jump.into(),
        list_scroller.into(),
    ])
    .spacing(14)
    .height(Length::Fill);

    widget::container(col)
        .width(Length::Fixed(opts.width))
        .height(Length::Fill)
        .padding([18, 14])
        .style(
            |theme: &cosmic::Theme| cosmic::iced::widget::container::Style {
                background: Some(Background::Color(Color::from(theme.cosmic().bg_color()))),
                ..Default::default()
            },
        )
        .into()
}

pub const RIGHT_PANEL_WIDTH: f32 = 300.0;

pub fn view_right_panel<'a>(
    right_view: &'a RightView,
    members: &'a [WorkspaceMemberInfo],
    member_presence: &'a HashMap<EntityId, PresenceState>,
    invite_handle: &'a str,
    avatar_cache: &'a HashMap<String, widget::image::Handle>,
    overlay: bool,
) -> Option<Element<'a, Message>> {
    let content = match right_view {
        RightView::Hidden | RightView::Search => return None,
        RightView::Members => {
            view_members_panel(members, member_presence, invite_handle, avatar_cache)
        }
        RightView::Profile(username) => view_profile_panel(username, members, avatar_cache),
    };

    Some(
        widget::container(content)
            .width(Length::Fixed(RIGHT_PANEL_WIDTH))
            .height(Length::Fill)
            .padding([16, 14])
            .style(move |theme: &cosmic::Theme| {
                let ct = theme.cosmic();
                cosmic::iced::widget::container::Style {
                    background: Some(Background::Color(Color::from(ct.bg_color()))),
                    border: if overlay {
                        Border {
                            color: Color::from(ct.bg_divider()),
                            width: 1.0,
                            radius: 0.0.into(),
                        }
                    } else {
                        Border::default()
                    },
                    shadow: if overlay {
                        cosmic::iced::Shadow {
                            color: alpha(Color::BLACK, 0.42),
                            offset: cosmic::iced::Vector::new(-6.0, 0.0),
                            blur_radius: 24.0,
                        }
                    } else {
                        cosmic::iced::Shadow::default()
                    },
                    ..Default::default()
                }
            })
            .into(),
    )
}

fn close_panel_btn<'a>() -> Element<'a, Message> {
    let icon = widget::svg(widget::svg::Handle::from_memory(SVG_CLOSE))
        .width(Length::Fixed(14.0))
        .height(Length::Fixed(14.0))
        .class(cosmic::theme::Svg::Custom(std::rc::Rc::new(|theme| {
            cosmic::iced::widget::svg::Style {
                color: Some(alpha(Color::from(theme.cosmic().on_bg_color()), 0.72)),
            }
        })));

    widget::button::custom(
        widget::container(icon)
            .width(Length::Fixed(28.0))
            .height(Length::Fixed(28.0))
            .align_x(Alignment::Center)
            .align_y(Alignment::Center),
    )
    .padding(0)
    .class(flat_hover_button_class(TOKENS.radius_sm))
    .on_press(Message::CloseRightPanel)
    .into()
}

fn view_members_panel<'a>(
    members: &'a [WorkspaceMemberInfo],
    member_presence: &'a HashMap<EntityId, PresenceState>,
    invite_handle: &'a str,
    avatar_cache: &'a HashMap<String, widget::image::Handle>,
) -> Element<'a, Message> {
    let count_str = members.len().to_string();

    let mut col = widget::column::with_capacity(members.len() + 12)
        .spacing(5)
        .height(Length::Fill)
        .push(
            widget::row::with_children(vec![
                widget::text::title4("Members").into(),
                tone_pill(&count_str, Tone::Muted),
                widget::space::horizontal().into(),
                close_panel_btn(),
            ])
            .spacing(8)
            .align_y(Alignment::Center),
        )
        .push(h_hairline());

    if members.is_empty() {
        col = col.push(widget::container(muted_caption("No members loaded yet.")).padding([8, 4]));
    } else {
        let mut online_members = Vec::new();
        let mut offline_members = Vec::new();
        for m in members {
            let is_online = member_presence
                .get(&m.user_id)
                .is_some_and(|st| *st != PresenceState::Offline);
            if is_online {
                online_members.push(m);
            } else {
                offline_members.push(m);
            }
        }
        if !online_members.is_empty() {
            col = col.push(muted_caption(&format!("ONLINE — {}", online_members.len())));
            for m in online_members {
                let role_tag = m.roles.first().map(|r| r.as_str());
                let avatar_handle = m
                    .avatar_blob_sha256
                    .as_deref()
                    .and_then(|sha| avatar_cache.get(sha));
                col = col.push(member_row(
                    &m.handle,
                    &m.display_name,
                    avatar_handle,
                    true,
                    role_tag,
                ));
            }
        }
        if !offline_members.is_empty() {
            col = col.push(muted_caption(&format!(
                "OFFLINE — {}",
                offline_members.len()
            )));
            for m in offline_members {
                let role_tag = m.roles.first().map(|r| r.as_str());
                let avatar_handle = m
                    .avatar_blob_sha256
                    .as_deref()
                    .and_then(|sha| avatar_cache.get(sha));
                col = col.push(member_row(
                    &m.handle,
                    &m.display_name,
                    avatar_handle,
                    false,
                    role_tag,
                ));
            }
        }
    }

    col = col
        .push(widget::space::vertical())
        .push(h_hairline())
        .push(muted_caption("ADD MEMBER BY HANDLE"))
        .push(
            widget::row::with_children(vec![
                widget::text_input("@handle", invite_handle)
                    .on_input(Message::InviteHandleChanged)
                    .on_submit(|_| Message::SubmitAddMember)
                    .width(Length::Fill)
                    .into(),
                nyar_button("Add", BtnKind::Primary, Message::SubmitAddMember),
            ])
            .spacing(6)
            .align_y(Alignment::Center),
        );

    col.into()
}

fn view_profile_panel<'a>(
    username: &str,
    members: &'a [WorkspaceMemberInfo],
    avatar_cache: &'a HashMap<String, widget::image::Handle>,
) -> Element<'a, Message> {
    let real_member = members
        .iter()
        .find(|m| m.handle.eq_ignore_ascii_case(username));

    let handle_str = real_member
        .map(|m| m.handle.clone())
        .unwrap_or_else(|| username.to_string());
    let effective_nick = real_member
        .map(|m| m.effective_handle().to_string())
        .unwrap_or_else(|| handle_str.clone());
    let full_name = real_member
        .map(|m| m.display_name.clone())
        .unwrap_or_else(|| handle_str.clone());
    let avatar_handle = real_member
        .and_then(|m| m.avatar_blob_sha256.as_deref())
        .and_then(|sha| avatar_cache.get(sha));
    let roles: Vec<String> = real_member.map(|m| m.roles.clone()).unwrap_or_default();

    let initial = full_name
        .chars()
        .next()
        .unwrap_or('?')
        .to_uppercase()
        .to_string();

    let big_avatar = render_avatar(
        52.0,
        TOKENS.radius_lg,
        initial,
        22.0,
        avatar_handle,
        Tone::Brand,
    );

    let role_pills: Vec<Element<'a, Message>> = roles
        .iter()
        .map(|r| {
            let tone = if r == "owner" || r == "@oncall" {
                Tone::Danger
            } else {
                Tone::Brand
            };
            tone_pill(r, tone)
        })
        .collect();

    let actions = widget::row::with_children(vec![nyar_button(
        "Message",
        BtnKind::Primary,
        Message::OpenDm(handle_str.clone()),
    )])
    .spacing(8);

    let back_members_btn = widget::button::custom(
        widget::container(widget::text::body("← Members").size(14))
            .padding([6, 8])
            .style(
                |theme: &cosmic::Theme| cosmic::iced::widget::container::Style {
                    text_color: Some(alpha(Color::from(theme.cosmic().on_bg_color()), 0.78)),
                    ..Default::default()
                },
            ),
    )
    .padding(0)
    .class(flat_hover_button_class(TOKENS.radius_sm))
    .on_press(Message::BackToMembers);

    let mut col = widget::column::with_capacity(8)
        .spacing(10)
        .height(Length::Fill)
        .push(
            widget::row::with_children(vec![
                back_members_btn.into(),
                widget::space::horizontal().into(),
                close_panel_btn(),
            ])
            .align_y(Alignment::Center),
        )
        .push(h_hairline())
        .push(
            widget::row::with_children(vec![
                big_avatar,
                widget::column::with_children(vec![
                    widget::text::title4(full_name).into(),
                    muted_caption(&if effective_nick != handle_str {
                        format!("@{effective_nick} · @{handle_str}")
                    } else {
                        format!("@{handle_str}")
                    }),
                ])
                .spacing(2)
                .into(),
            ])
            .spacing(12)
            .align_y(Alignment::Center),
        );

    if !role_pills.is_empty() {
        col = col.push(widget::row::with_children(role_pills).spacing(6));
    }

    col.push(widget::space::vertical()).push(actions).into()
}

fn sidebar_item_row<'a>(
    label: &str,
    active: bool,
    trailing: Option<Element<'a, Message>>,
    on_press: Option<Message>,
) -> Element<'a, Message> {
    let mut row = widget::row::with_capacity(4)
        .spacing(8)
        .align_y(Alignment::Center)
        .width(Length::Fill);

    if active {
        row = row.push(
            widget::container(widget::space::vertical())
                .width(Length::Fixed(3.0))
                .height(Length::Fixed(18.0))
                .style(|theme: &cosmic::Theme| {
                    let tokens = crate::widgets::nyar_tokens(theme);
                    cosmic::iced::widget::container::Style {
                        background: Some(Background::Color(to_color(tokens.brand_active))),
                        border: Border {
                            radius: 2.0.into(),
                            ..Border::default()
                        },
                        ..Default::default()
                    }
                }),
        );
    }

    let text_el: Element<'a, Message> = if active {
        widget::text::body(label.to_string())
            .size(15)
            .font(cosmic::font::semibold())
            .into()
    } else {
        widget::text::body(label.to_string()).size(15).into()
    };

    row = row.push(text_el).push(widget::space::horizontal());

    if let Some(badge) = trailing {
        row = row.push(badge);
    }

    let content = widget::container(row)
        .width(Length::Fill)
        .padding(if active { [7, 12, 7, 6] } else { [7, 12, 7, 12] })
        .style(move |theme: &cosmic::Theme| {
            let ct = theme.cosmic();
            let tokens = crate::widgets::nyar_tokens(theme);
            let bg = if active {
                to_color(tokens.bg_active)
            } else {
                Color::TRANSPARENT
            };
            let text_color = if active {
                to_color(tokens.brand_text)
            } else {
                alpha(Color::from(ct.on_bg_color()), 0.78)
            };
            cosmic::iced::widget::container::Style {
                background: Some(Background::Color(bg)),
                text_color: Some(text_color),
                border: Border {
                    radius: TOKENS.radius_sm.into(),
                    ..Border::default()
                },
                ..Default::default()
            }
        });

    let mut btn = widget::button::custom(content)
        .width(Length::Fill)
        .padding(0)
        .class(flat_hover_button_class(TOKENS.radius_sm));

    if let Some(msg) = on_press {
        btn = btn.on_press(msg);
    }
    btn.into()
}

fn sidebar_subroom_row<'a>(
    glyph: &str,
    glyph_tone: Tone,
    label: &str,
    active: bool,
    trailing: Option<Element<'a, Message>>,
    on_press: Message,
) -> Element<'a, Message> {
    let mut row = widget::row::with_capacity(6)
        .spacing(6)
        .align_y(Alignment::Center)
        .width(Length::Fill);

    if active {
        row = row.push(
            widget::container(widget::space::vertical())
                .width(Length::Fixed(3.0))
                .height(Length::Fixed(16.0))
                .style(|theme: &cosmic::Theme| {
                    let tokens = crate::widgets::nyar_tokens(theme);
                    cosmic::iced::widget::container::Style {
                        background: Some(Background::Color(to_color(tokens.brand_active))),
                        border: Border {
                            radius: 2.0.into(),
                            ..Border::default()
                        },
                        ..Default::default()
                    }
                }),
        );
    }

    let label_el: Element<'a, Message> = if active {
        widget::text::body(label.to_string())
            .size(14)
            .font(cosmic::font::semibold())
            .into()
    } else {
        widget::text::body(label.to_string()).size(14).into()
    };

    row = row
        .push(muted_caption("↳"))
        .push(tone_caption(glyph, glyph_tone))
        .push(label_el)
        .push(widget::space::horizontal());

    if let Some(badge) = trailing {
        row = row.push(badge);
    }

    let content = widget::container(row)
        .width(Length::Fill)
        .padding(if active { [5, 10, 5, 13] } else { [5, 10, 5, 22] })
        .style(move |theme: &cosmic::Theme| {
            let ct = theme.cosmic();
            let tokens = crate::widgets::nyar_tokens(theme);
            let bg = if active {
                to_color(tokens.bg_active)
            } else {
                Color::TRANSPARENT
            };
            let text_color = if active {
                to_color(tokens.brand_text)
            } else {
                alpha(Color::from(ct.on_bg_color()), 0.72)
            };
            cosmic::iced::widget::container::Style {
                background: Some(Background::Color(bg)),
                text_color: Some(text_color),
                border: Border {
                    radius: TOKENS.radius_sm.into(),
                    ..Border::default()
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

fn member_row<'a>(
    handle: &str,
    display_name: &str,
    avatar_handle: Option<&widget::image::Handle>,
    online: bool,
    tag: Option<&str>,
) -> Element<'a, Message> {
    let dot_color = if online {
        to_color(TOKENS.success)
    } else {
        to_color(TOKENS.text_muted)
    };
    let initial = display_name
        .chars()
        .next()
        .unwrap_or('?')
        .to_uppercase()
        .to_string();
    let mini_avatar = render_avatar(22.0, 6.0, initial, 11.0, avatar_handle, Tone::Brand);
    let mut row = widget::row::with_capacity(5)
        .spacing(8)
        .align_y(Alignment::Center)
        .width(Length::Fill)
        .push(colored_caption("●", dot_color))
        .push(mini_avatar)
        .push(widget::text::body(display_name.to_string()).size(15))
        .push(widget::space::horizontal());

    if let Some(t) = tag {
        let tone = if t == "@oncall" {
            Tone::Danger
        } else {
            Tone::Brand
        };
        row = row.push(tone_pill(t, tone));
    }

    let content = widget::container(row)
        .width(Length::Fill)
        .padding([7, 10])
        .style(move |theme: &cosmic::Theme| {
            let on = Color::from(theme.cosmic().on_bg_color());
            cosmic::iced::widget::container::Style {
                text_color: Some(if online { on } else { alpha(on, 0.50) }),
                ..Default::default()
            }
        });

    widget::button::custom(content)
        .width(Length::Fill)
        .padding(0)
        .class(flat_hover_button_class(TOKENS.radius_sm))
        .on_press(Message::OpenProfile(handle.to_string()))
        .into()
}
