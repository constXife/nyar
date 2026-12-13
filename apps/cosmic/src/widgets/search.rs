use chrono::Utc;
use cosmic::Element;
use cosmic::iced::{Alignment, Background, Border, Color, Length};
use cosmic::widget;
use nyar_client::WorkspaceMemberInfo;
use nyar_core::{
    Channel, EntityId, ParsedSearchQuery, SearchHasFilter, SearchHit, SearchHitKind, SearchPeriod,
    SearchSort, SearchSource, SearchValidationError,
};
use nyar_ui_core::{
    CommandId, FilterKey, FilterMenuLevel, PaletteItem, PaletteMode, Tone, highlight_segments,
};

use crate::message::Message;
use crate::widgets::popup::{PopupPlacement, anchored_popup, popup_card};
use crate::widgets::{
    BtnKind, SVG_CLOSE, SVG_COMMAND, SVG_SEARCH, TOKENS, alpha, colored_caption, elevated_box,
    flat_hover_button_class, h_hairline, muted_caption, nyar_button, to_color, tone_caption,
    tone_pill,
};

pub const SEARCH_PANEL_WIDTH: f32 = 384.0;
pub const SEARCH_PAGE_SIZE: usize = 25;

/// Self-contained UI state for header search, filter dropdown, right results panel,
/// and Quick Jump / Command Palette.
#[derive(Debug, Clone)]
pub struct SearchUiState {
    pub query: String,
    pub header_input_id: widget::Id,
    pub filter_menu_open: bool,
    pub filter_menu_level: FilterMenuLevel,
    pub filter_menu_prefix: String,
    pub filter_menu_cursor: Option<usize>,

    pub submitted_query: Option<String>,
    pub sort: SearchSort,
    pub extra_filters_open: bool,
    pub after_input: String,
    pub before_input: String,
    pub results: Vec<SearchHit>,
    pub total: usize,
    pub has_more: bool,
    pub selected_idx: usize,
    pub loading: bool,
    pub loading_more: bool,
    pub error: Option<String>,
    pub local_only_fallback: bool,

    pub saved_query: String,
    pub saved_selected_id: Option<EntityId>,
    pub origin_channel_id: Option<EntityId>,
    pub origin_highlighted_id: Option<EntityId>,

    pub palette_open: bool,
    pub palette_query: String,
    pub palette_input_id: widget::Id,
    pub palette_selected_idx: usize,
    pub palette_confirm_cmd: Option<CommandId>,
}

impl Default for SearchUiState {
    fn default() -> Self {
        Self {
            query: String::new(),
            header_input_id: widget::Id::unique(),
            filter_menu_open: false,
            filter_menu_level: FilterMenuLevel::Root,
            filter_menu_prefix: String::new(),
            filter_menu_cursor: None,

            submitted_query: None,
            sort: SearchSort::Newest,
            extra_filters_open: false,
            after_input: String::new(),
            before_input: String::new(),
            results: Vec::new(),
            total: 0,
            has_more: false,
            selected_idx: 0,
            loading: false,
            loading_more: false,
            error: None,
            local_only_fallback: false,

            saved_query: String::new(),
            saved_selected_id: None,
            origin_channel_id: None,
            origin_highlighted_id: None,

            palette_open: false,
            palette_query: String::new(),
            palette_input_id: widget::Id::unique(),
            palette_selected_idx: 0,
            palette_confirm_cmd: None,
        }
    }
}

impl SearchUiState {
    pub fn reset_for_workspace_switch(&mut self) {
        self.query.clear();
        self.filter_menu_open = false;
        self.filter_menu_level = FilterMenuLevel::Root;
        self.filter_menu_prefix.clear();
        self.filter_menu_cursor = None;
        self.submitted_query = None;
        self.extra_filters_open = false;
        self.after_input.clear();
        self.before_input.clear();
        self.results.clear();
        self.total = 0;
        self.has_more = false;
        self.selected_idx = 0;
        self.loading = false;
        self.loading_more = false;
        self.error = None;
        self.local_only_fallback = false;
        self.saved_query.clear();
        self.saved_selected_id = None;
        self.origin_channel_id = None;
        self.origin_highlighted_id = None;
        self.palette_open = false;
        self.palette_query.clear();
        self.palette_selected_idx = 0;
        self.palette_confirm_cmd = None;
    }

    pub fn sync_date_inputs_from_query(&mut self) {
        let parsed = ParsedSearchQuery::parse(&self.query);
        self.after_input = parsed
            .filters
            .after
            .map(|d| d.to_string())
            .unwrap_or_default();
        self.before_input = parsed
            .filters
            .before
            .map(|d| d.to_string())
            .unwrap_or_default();
    }
}

/// Option row rendered in the header filter dropdown menu.
#[derive(Debug, Clone)]
pub struct FilterMenuOption {
    pub title: String,
    pub hint: String,
    pub has_chevron: bool,
    pub message: Message,
}

/// Builds the list of selectable options for the currently open header filter dropdown.
pub fn build_filter_menu_options(
    search: &SearchUiState,
    channels: &[Channel],
    members: &[WorkspaceMemberInfo],
    apps: &[(String, Option<String>)],
) -> Vec<FilterMenuOption> {
    let mut opts = Vec::new();
    match search.filter_menu_level {
        FilterMenuLevel::Root => {
            for key in [
                FilterKey::From,
                FilterKey::In,
                FilterKey::Has,
                FilterKey::Mentions,
                FilterKey::Last,
            ] {
                opts.push(FilterMenuOption {
                    title: key.title().into(),
                    hint: key.hint().into(),
                    has_chevron: true,
                    message: Message::SearchFilterMenuNavigate(FilterMenuLevel::Values(key)),
                });
            }
            opts.push(FilterMenuOption {
                title: "More filters".into(),
                hint: "Apps, categories, sources and result types".into(),
                has_chevron: true,
                message: Message::SearchFilterMenuNavigate(FilterMenuLevel::More),
            });
            if !search.query.trim().is_empty() {
                opts.push(FilterMenuOption {
                    title: format!("Search for \"{}\"", search.query.trim()),
                    hint: "Enter".into(),
                    has_chevron: false,
                    message: Message::SubmitSearch,
                });
            }
        }
        FilterMenuLevel::More => {
            for key in [
                FilterKey::App,
                FilterKey::Category,
                FilterKey::Source,
                FilterKey::Type,
            ] {
                opts.push(FilterMenuOption {
                    title: key.title().into(),
                    hint: key.hint().into(),
                    has_chevron: true,
                    message: Message::SearchFilterMenuNavigate(FilterMenuLevel::Values(key)),
                });
            }
        }
        FilterMenuLevel::Values(key) => {
            let prefix = search.filter_menu_prefix.to_ascii_lowercase();
            let raw_choices: Vec<(String, String)> = match key {
                FilterKey::From | FilterKey::Mentions => {
                    let mut v = vec![("all".into(), "Anyone".into())];
                    for m in members {
                        let h = m.effective_handle().to_string();
                        v.push((h.clone(), format!("{} (@{h})", m.display_name)));
                    }
                    v
                }
                FilterKey::In => {
                    let mut v = vec![("all".into(), "All channels".into())];
                    for ch in channels {
                        v.push((ch.name.clone(), format!("#{}", ch.name)));
                    }
                    v
                }
                FilterKey::Has => vec![
                    ("all".into(), "Any content".into()),
                    ("link".into(), "Link".into()),
                    ("file".into(), "File".into()),
                ],
                FilterKey::Last => vec![
                    ("all".into(), "All time".into()),
                    ("today".into(), "Today".into()),
                    ("7d".into(), "Last 7 days".into()),
                    ("30d".into(), "Last 30 days".into()),
                    ("1y".into(), "Last 12 months".into()),
                    ("range".into(), "Date range…".into()),
                ],
                FilterKey::Type => vec![
                    ("all".into(), "All types".into()),
                    ("message".into(), "Messages".into()),
                    ("card".into(), "Live cards".into()),
                ],
                FilterKey::Source => vec![
                    ("all".into(), "All sources".into()),
                    ("people".into(), "People".into()),
                    ("apps".into(), "Apps".into()),
                ],
                FilterKey::Category => {
                    let mut v: Vec<(String, String)> = vec![
                        ("all".into(), "All categories".into()),
                        ("ci".into(), "CI/CD".into()),
                        ("monitoring".into(), "Monitoring".into()),
                        ("incidents".into(), "Incidents".into()),
                    ];
                    for (_, cat) in apps {
                        if let Some(c) = cat
                            && !v.iter().any(|(k, _)| k.eq_ignore_ascii_case(c))
                        {
                            v.push((c.to_ascii_lowercase(), c.clone()));
                        }
                    }
                    v
                }
                FilterKey::App => {
                    let mut v: Vec<(String, String)> = vec![("all".into(), "Any app".into())];
                    for (name, _) in apps {
                        if !v.iter().any(|(k, _)| k.eq_ignore_ascii_case(name)) {
                            v.push((name.to_ascii_lowercase(), name.clone()));
                        }
                    }
                    if v.len() == 1 {
                        v.push(("github".into(), "GitHub".into()));
                        v.push(("grafana".into(), "Grafana".into()));
                        v.push(("buildkite".into(), "Buildkite".into()));
                        v.push(("pagerduty".into(), "PagerDuty".into()));
                    }
                    v
                }
            };

            for (val, label) in raw_choices {
                if !prefix.is_empty()
                    && !val.to_ascii_lowercase().contains(&prefix)
                    && !label.to_ascii_lowercase().contains(&prefix)
                {
                    continue;
                }
                let hint = if val == "all" {
                    String::new()
                } else {
                    format!("{}:{val}", key.key_str())
                };
                opts.push(FilterMenuOption {
                    title: label,
                    hint,
                    has_chevron: false,
                    message: Message::SearchApplyFilter {
                        key: key.key_str().to_string(),
                        value: if val == "all" { None } else { Some(val) },
                        from_dropdown: true,
                    },
                });
            }
        }
    }
    opts
}

/// Renders the right-aligned Quick Jump button (`Ctrl+K`) and header search bar + filter popover.
#[allow(clippy::too_many_arguments)]
pub fn view_header_search_controls<'a>(
    workspace_name: &'a str,
    search: &'a SearchUiState,
    search_panel_open: bool,
    compact: bool,
    channels: &'a [Channel],
    members: &'a [WorkspaceMemberInfo],
    apps: &[(String, Option<String>)],
) -> Element<'a, Message> {
    let quick_icon = widget::svg(widget::svg::Handle::from_memory(SVG_COMMAND))
        .width(Length::Fixed(16.0))
        .height(Length::Fixed(16.0))
        .class(cosmic::theme::Svg::Custom(std::rc::Rc::new(|theme| {
            cosmic::iced::widget::svg::Style {
                color: Some(alpha(Color::from(theme.cosmic().on_bg_color()), 0.80)),
            }
        })));

    let quick_btn = widget::button::custom(
        widget::container(quick_icon)
            .padding([8, 10])
            .style(|theme: &cosmic::Theme| elevated_box(theme, TOKENS.radius_sm)),
    )
    .padding(0)
    .class(flat_hover_button_class(TOKENS.radius_sm))
    .on_press(Message::OpenPalette(String::new()));

    let placeholder = if compact {
        "Search…".to_string()
    } else {
        format!("Search {workspace_name}")
    };

    let input_width = if compact { 160.0 } else { 224.0 };

    let input = widget::text_input(placeholder, &search.query)
        .id(search.header_input_id.clone())
        .on_input(Message::SearchQueryChanged)
        .on_submit(|_| Message::SubmitSearch)
        .width(Length::Fixed(input_width));

    let mut bar_items: Vec<Element<'a, Message>> = vec![input.into()];

    if !search.query.is_empty() {
        let clear_icon = widget::svg(widget::svg::Handle::from_memory(SVG_CLOSE))
            .width(Length::Fixed(12.0))
            .height(Length::Fixed(12.0))
            .class(cosmic::theme::Svg::Custom(std::rc::Rc::new(|theme| {
                cosmic::iced::widget::svg::Style {
                    color: Some(alpha(Color::from(theme.cosmic().on_bg_color()), 0.65)),
                }
            })));
        let clear_btn = widget::button::custom(widget::container(clear_icon).padding([6, 6]))
            .padding(0)
            .class(flat_hover_button_class(6.0))
            .on_press(Message::SearchClearQuery);
        bar_items.push(clear_btn.into());
    }

    let filter_menu_open = search.filter_menu_open;
    let filter_trigger_icon = widget::svg(widget::svg::Handle::from_memory(SVG_SEARCH))
        .width(Length::Fixed(15.0))
        .height(Length::Fixed(15.0))
        .class(cosmic::theme::Svg::Custom(std::rc::Rc::new(move |theme| {
            let ct = theme.cosmic();
            let color = if search_panel_open || filter_menu_open {
                Color::from(ct.accent_color())
            } else {
                alpha(Color::from(ct.on_bg_color()), 0.78)
            };
            cosmic::iced::widget::svg::Style { color: Some(color) }
        })));
    let submit_btn = widget::button::custom(
        widget::container(filter_trigger_icon)
            .padding([8, 9])
            .style(move |theme: &cosmic::Theme| {
                let ct = theme.cosmic();
                if search_panel_open || filter_menu_open {
                    let accent = Color::from(ct.accent_color());
                    cosmic::iced::widget::container::Style {
                        background: Some(Background::Color(alpha(accent, 0.16))),
                        border: Border {
                            color: alpha(accent, 0.42),
                            width: 1.0,
                            radius: TOKENS.radius_sm.into(),
                        },
                        ..Default::default()
                    }
                } else {
                    elevated_box(theme, TOKENS.radius_sm)
                }
            }),
    )
    .padding(0)
    .class(flat_hover_button_class(TOKENS.radius_sm))
    .on_press(if search.query.trim().is_empty() {
        Message::ToggleSearchFilterMenu
    } else {
        Message::SubmitSearch
    });
    bar_items.push(submit_btn.into());

    let bar_row = widget::row::with_children(bar_items)
        .spacing(4)
        .align_y(Alignment::Center);

    let dropdown = search
        .filter_menu_open
        .then(|| view_filter_dropdown(search, channels, members, apps));

    let bar_with_popup = anchored_popup(
        bar_row,
        dropdown,
        PopupPlacement::BottomEnd { gap: 6.0 },
        true,
        Some(Message::CloseSearchFilterMenu),
    );

    let mut row_items: Vec<Element<'a, Message>> = Vec::new();
    if !search_panel_open && !search.saved_query.is_empty() && !compact {
        row_items.push(nyar_button(
            "← Results",
            BtnKind::Subtle,
            Message::ReopenSavedSearch,
        ));
    }
    row_items.push(quick_btn.into());
    row_items.push(bar_with_popup);

    widget::row::with_children(row_items)
        .spacing(6)
        .align_y(Alignment::Center)
        .into()
}

fn view_filter_dropdown<'a>(
    search: &'a SearchUiState,
    channels: &'a [Channel],
    members: &'a [WorkspaceMemberInfo],
    apps: &[(String, Option<String>)],
) -> Element<'a, Message> {
    let options = build_filter_menu_options(search, channels, members, apps);

    let header_title = match search.filter_menu_level {
        FilterMenuLevel::Root => "Filters",
        FilterMenuLevel::More => "More filters",
        FilterMenuLevel::Values(k) => k.title(),
    };

    let mut head_items: Vec<Element<'a, Message>> = Vec::new();
    if search.filter_menu_level != FilterMenuLevel::Root {
        let back_target = match search.filter_menu_level {
            FilterMenuLevel::Values(k) if k.is_secondary() => FilterMenuLevel::More,
            _ => FilterMenuLevel::Root,
        };
        head_items.push(
            widget::button::custom(
                widget::container(tone_caption("←", Tone::Brand)).padding([2, 6]),
            )
            .padding(0)
            .class(flat_hover_button_class(6.0))
            .on_press(Message::SearchFilterMenuNavigate(back_target))
            .into(),
        );
    }
    head_items.push(widget::text::body(header_title).size(13).into());

    let mut col = widget::column::with_capacity(options.len() + 2).spacing(2);
    col = col.push(
        widget::container(
            widget::row::with_children(head_items)
                .spacing(6)
                .align_y(Alignment::Center),
        )
        .padding([4, 8]),
    );

    if options.is_empty() {
        col = col.push(widget::container(muted_caption("No matching options")).padding([10, 10]));
    } else {
        for (idx, opt) in options.into_iter().enumerate() {
            let selected = search.filter_menu_cursor == Some(idx);
            let mut label_col = widget::column::with_capacity(2)
                .spacing(1)
                .width(Length::Fill);
            label_col = label_col.push(widget::text::body(opt.title).size(13));
            if !opt.hint.is_empty() {
                label_col = label_col.push(muted_caption(&opt.hint));
            }

            let mut row = widget::row::with_capacity(2)
                .spacing(8)
                .align_y(Alignment::Center)
                .push(label_col);
            if opt.has_chevron {
                row = row.push(muted_caption("›"));
            }

            let row_box = widget::container(row)
                .width(Length::Fill)
                .padding([7, 10])
                .style(move |theme: &cosmic::Theme| {
                    let ct = theme.cosmic();
                    if selected {
                        let accent = Color::from(ct.accent_color());
                        cosmic::iced::widget::container::Style {
                            background: Some(Background::Color(alpha(accent, 0.16))),
                            border: Border {
                                radius: TOKENS.radius_sm.into(),
                                ..Border::default()
                            },
                            ..Default::default()
                        }
                    } else {
                        cosmic::iced::widget::container::Style::default()
                    }
                });

            col = col.push(
                widget::button::custom(row_box)
                    .width(Length::Fill)
                    .padding(0)
                    .class(flat_hover_button_class(TOKENS.radius_sm))
                    .on_press(opt.message),
            );
        }
    }

    popup_card(
        widget::scrollable(col).height(Length::Shrink),
        Length::Fixed(330.0),
    )
}

/// Renders the right-side Search History panel (`RightView::Search`).
#[allow(clippy::too_many_arguments)]
pub fn view_search_right_panel<'a>(
    search: &'a SearchUiState,
    channels: &'a [Channel],
    members: &'a [WorkspaceMemberInfo],
    apps: &[(String, Option<String>)],
    as_overlay: bool,
) -> Element<'a, Message> {
    let parsed = ParsedSearchQuery::parse(&search.query);
    let date_validation = parsed.filters.date_bounds(Utc::now().date_naive());

    let close_icon = widget::svg(widget::svg::Handle::from_memory(SVG_CLOSE))
        .width(Length::Fixed(14.0))
        .height(Length::Fixed(14.0))
        .class(cosmic::theme::Svg::Custom(std::rc::Rc::new(|theme| {
            cosmic::iced::widget::svg::Style {
                color: Some(alpha(Color::from(theme.cosmic().on_bg_color()), 0.72)),
            }
        })));
    let close_btn = widget::button::custom(widget::container(close_icon).padding(6))
        .padding(0)
        .class(flat_hover_button_class(6.0))
        .on_press(Message::CloseSearchPanel);

    let header = widget::row::with_children(vec![
        widget::text::title4("Search history").into(),
        widget::space::horizontal().into(),
        close_btn.into(),
    ])
    .align_y(Alignment::Center);

    // Search input docked at the top of the right panel (matches prototype `.panel #lookup`).
    let panel_input = widget::text_input("Search history…", &search.query)
        .id(search.header_input_id.clone())
        .on_input(Message::SearchQueryChanged)
        .on_submit(|_| Message::SubmitSearch)
        .width(Length::Fill);

    let mut panel_bar_items: Vec<Element<'a, Message>> = vec![panel_input.into()];
    if !search.query.is_empty() {
        let clear_icon = widget::svg(widget::svg::Handle::from_memory(SVG_CLOSE))
            .width(Length::Fixed(12.0))
            .height(Length::Fixed(12.0))
            .class(cosmic::theme::Svg::Custom(std::rc::Rc::new(|theme| {
                cosmic::iced::widget::svg::Style {
                    color: Some(alpha(Color::from(theme.cosmic().on_bg_color()), 0.65)),
                }
            })));
        panel_bar_items.push(
            widget::button::custom(widget::container(clear_icon).padding([6, 6]))
                .padding(0)
                .class(flat_hover_button_class(6.0))
                .on_press(Message::SearchClearQuery)
                .into(),
        );
    }
    let filter_menu_open = search.filter_menu_open;
    let panel_search_icon = widget::svg(widget::svg::Handle::from_memory(SVG_SEARCH))
        .width(Length::Fixed(15.0))
        .height(Length::Fixed(15.0))
        .class(cosmic::theme::Svg::Custom(std::rc::Rc::new(move |theme| {
            let ct = theme.cosmic();
            let color = if filter_menu_open {
                Color::from(ct.accent_color())
            } else {
                alpha(Color::from(ct.on_bg_color()), 0.78)
            };
            cosmic::iced::widget::svg::Style { color: Some(color) }
        })));
    panel_bar_items.push(
        widget::button::custom(
            widget::container(panel_search_icon)
                .padding([8, 9])
                .style(|theme: &cosmic::Theme| elevated_box(theme, TOKENS.radius_sm)),
        )
        .padding(0)
        .class(flat_hover_button_class(TOKENS.radius_sm))
        .on_press(Message::SubmitSearch)
        .into(),
    );
    let panel_bar_row = widget::row::with_children(panel_bar_items)
        .spacing(4)
        .align_y(Alignment::Center);
    let panel_dropdown = search
        .filter_menu_open
        .then(|| view_filter_dropdown(search, channels, members, apps));
    let panel_search_bar = anchored_popup(
        panel_bar_row,
        panel_dropdown,
        PopupPlacement::BottomEnd { gap: 6.0 },
        true,
        Some(Message::CloseSearchFilterMenu),
    );

    // Primary filter pills (Period, Type, Source, Filters +)
    let period_label = match parsed.filters.last {
        None => "Period: All",
        Some(SearchPeriod::Today) => "Period: Today",
        Some(SearchPeriod::Last7d) => "Period: 7d",
        Some(SearchPeriod::Last30d) => "Period: 30d",
        Some(SearchPeriod::Last1y) => "Period: 12m",
        Some(SearchPeriod::Range) => "Period: Range",
    };
    let next_period = match parsed.filters.last {
        None => Some("today"),
        Some(SearchPeriod::Today) => Some("7d"),
        Some(SearchPeriod::Last7d) => Some("30d"),
        Some(SearchPeriod::Last30d) => Some("1y"),
        Some(SearchPeriod::Last1y) => Some("range"),
        Some(SearchPeriod::Range) => None,
    };

    let type_label = match parsed.filters.kind {
        None => "Type: All",
        Some(SearchHitKind::Message) => "Type: Messages",
        Some(SearchHitKind::Card) => "Type: Live cards",
    };
    let next_type = match parsed.filters.kind {
        None => Some("message"),
        Some(SearchHitKind::Message) => Some("card"),
        Some(SearchHitKind::Card) => None,
    };

    let effective_source = parsed.filters.source.or_else(|| {
        if parsed.filters.app.is_some() || parsed.filters.category.is_some() {
            Some(SearchSource::Apps)
        } else if parsed.filters.from.is_some() {
            Some(SearchSource::People)
        } else {
            None
        }
    });
    let source_label = match effective_source {
        None => "Source: All",
        Some(SearchSource::People) => "Source: People",
        Some(SearchSource::Apps) => "Source: Apps",
    };
    let next_source = match effective_source {
        None => Some("people"),
        Some(SearchSource::People) => Some("apps"),
        Some(SearchSource::Apps) => None,
    };

    let primary_filters = widget::row::with_children(vec![
        filter_chip_button(
            period_label,
            parsed.filters.last.is_some()
                || parsed.filters.after.is_some()
                || parsed.filters.before.is_some(),
            Message::SearchApplyFilter {
                key: "last".into(),
                value: next_period.map(ToString::to_string),
                from_dropdown: false,
            },
        ),
        filter_chip_button(
            type_label,
            parsed.filters.kind.is_some(),
            Message::SearchApplyFilter {
                key: "type".into(),
                value: next_type.map(ToString::to_string),
                from_dropdown: false,
            },
        ),
        filter_chip_button(
            source_label,
            effective_source.is_some(),
            Message::SearchApplyFilter {
                key: "source".into(),
                value: next_source.map(ToString::to_string),
                from_dropdown: false,
            },
        ),
        filter_chip_button(
            if search.extra_filters_open {
                "Less"
            } else {
                "Filters +"
            },
            search.extra_filters_open,
            Message::ToggleSearchExtraFilters,
        ),
    ])
    .spacing(6)
    .wrap();

    let mut filter_col = widget::column::with_capacity(4)
        .spacing(8)
        .push(primary_filters);

    // Secondary filters when expanded or active
    let show_extra = search.extra_filters_open
        || parsed.filters.channel.is_some()
        || parsed.filters.from.is_some()
        || parsed.filters.app.is_some()
        || parsed.filters.category.is_some()
        || parsed.filters.mentions.is_some()
        || parsed.filters.has.is_some();

    if show_extra {
        let mut secondary: Vec<Element<'a, Message>> = Vec::new();

        // Channel cycle
        let ch_names: Vec<&str> = channels.iter().map(|c| c.name.as_str()).collect();
        let next_ch = cycle_option(&ch_names, parsed.filters.channel.as_deref());
        let ch_label = parsed
            .filters
            .channel
            .as_deref()
            .map(|c| format!("in:#{c}"))
            .unwrap_or_else(|| "Channel: All".into());
        secondary.push(filter_chip_button(
            &ch_label,
            parsed.filters.channel.is_some(),
            Message::SearchApplyFilter {
                key: "in".into(),
                value: next_ch,
                from_dropdown: false,
            },
        ));

        // Author cycle
        let member_handles: Vec<String> = members
            .iter()
            .map(|m| m.effective_handle().to_string())
            .collect();
        let member_refs: Vec<&str> = member_handles.iter().map(String::as_str).collect();
        let next_from = cycle_option(&member_refs, parsed.filters.from.as_deref());
        let from_label = parsed
            .filters
            .from
            .as_deref()
            .map(|u| format!("from:@{u}"))
            .unwrap_or_else(|| "Author: Any".into());
        secondary.push(filter_chip_button(
            &from_label,
            parsed.filters.from.is_some(),
            Message::SearchApplyFilter {
                key: "from".into(),
                value: next_from,
                from_dropdown: false,
            },
        ));

        // Category cycle
        let cats = ["ci", "monitoring", "incidents"];
        let next_cat = cycle_option(&cats, parsed.filters.category.as_deref());
        let cat_label = parsed
            .filters
            .category
            .as_deref()
            .map(|c| format!("cat:{c}"))
            .unwrap_or_else(|| "Category: Any".into());
        secondary.push(filter_chip_button(
            &cat_label,
            parsed.filters.category.is_some(),
            Message::SearchApplyFilter {
                key: "category".into(),
                value: next_cat,
                from_dropdown: false,
            },
        ));

        // App cycle
        let app_names: Vec<&str> = if apps.is_empty() {
            vec!["github", "grafana", "buildkite", "pagerduty"]
        } else {
            apps.iter().map(|(n, _)| n.as_str()).collect()
        };
        let next_app = cycle_option(&app_names, parsed.filters.app.as_deref());
        let app_label = parsed
            .filters
            .app
            .as_deref()
            .map(|a| format!("app:{a}"))
            .unwrap_or_else(|| "App: Any".into());
        secondary.push(filter_chip_button(
            &app_label,
            parsed.filters.app.is_some(),
            Message::SearchApplyFilter {
                key: "app".into(),
                value: next_app,
                from_dropdown: false,
            },
        ));

        // Contains cycle
        let has_label = match parsed.filters.has {
            None => "Has: Any",
            Some(SearchHasFilter::Link) => "has:link",
            Some(SearchHasFilter::File) => "has:file",
        };
        let next_has = match parsed.filters.has {
            None => Some("link"),
            Some(SearchHasFilter::Link) => Some("file"),
            Some(SearchHasFilter::File) => None,
        };
        secondary.push(filter_chip_button(
            has_label,
            parsed.filters.has.is_some(),
            Message::SearchApplyFilter {
                key: "has".into(),
                value: next_has.map(ToString::to_string),
                from_dropdown: false,
            },
        ));

        // Mentions cycle
        let next_mentions = cycle_option(&member_refs, parsed.filters.mentions.as_deref());
        let mentions_label = parsed
            .filters
            .mentions
            .as_deref()
            .map(|u| format!("mentions:@{u}"))
            .unwrap_or_else(|| "Mentions: Any".into());
        secondary.push(filter_chip_button(
            &mentions_label,
            parsed.filters.mentions.is_some(),
            Message::SearchApplyFilter {
                key: "mentions".into(),
                value: next_mentions,
                from_dropdown: false,
            },
        ));

        filter_col = filter_col.push(widget::row::with_children(secondary).spacing(6).wrap());
    }

    // Custom date range inputs when `last:range` or `after`/`before` is active
    let custom_range = parsed.filters.last == Some(SearchPeriod::Range)
        || parsed.filters.after.is_some()
        || parsed.filters.before.is_some();
    if custom_range {
        let after_in = widget::text_input("After YYYY-MM-DD", &search.after_input)
            .on_input(Message::SearchAfterDateChanged)
            .on_submit(|_| Message::SubmitSearch)
            .width(Length::Fill);
        let before_in = widget::text_input("Before YYYY-MM-DD", &search.before_input)
            .on_input(Message::SearchBeforeDateChanged)
            .on_submit(|_| Message::SubmitSearch)
            .width(Length::Fill);
        filter_col = filter_col.push(
            widget::row::with_children(vec![after_in.into(), before_in.into()])
                .spacing(6)
                .align_y(Alignment::Center),
        );
    }

    // Subheader: result count, Clear filters, Sort toggle
    let count_text = if search.loading {
        "Searching…".to_string()
    } else {
        format!("{} results", search.total)
    };
    let sort_label = match search.sort {
        SearchSort::Newest => "Newest first ▾",
        SearchSort::Oldest => "Oldest first ▴",
    };
    let next_sort = match search.sort {
        SearchSort::Newest => SearchSort::Oldest,
        SearchSort::Oldest => SearchSort::Newest,
    };

    let mut sub_items: Vec<Element<'a, Message>> = vec![muted_caption(&count_text)];
    if !parsed.filters.is_empty() {
        sub_items.push(
            widget::button::custom(
                widget::container(tone_caption("Clear filters", Tone::Brand)).padding([2, 6]),
            )
            .padding(0)
            .class(flat_hover_button_class(6.0))
            .on_press(Message::SearchClearFilters)
            .into(),
        );
    }
    sub_items.push(widget::space::horizontal().into());
    sub_items.push(
        widget::button::custom(widget::container(muted_caption(sort_label)).padding([2, 6]))
            .padding(0)
            .class(flat_hover_button_class(6.0))
            .on_press(Message::SearchSortChanged(next_sort))
            .into(),
    );
    filter_col = filter_col.push(
        widget::row::with_children(sub_items)
            .spacing(6)
            .align_y(Alignment::Center),
    );

    // Results list body
    let mut list_col = widget::column::with_capacity(search.results.len() + 3).spacing(6);

    if let Err(SearchValidationError::InvalidDateRange { after, before }) = date_validation {
        list_col = list_col.push(
            widget::container(
                widget::column::with_children(vec![
                    colored_caption("Start date must precede end date", to_color(TOKENS.danger)),
                    muted_caption(&format!("{after} is after {before}. Adjust the range.")),
                ])
                .spacing(4),
            )
            .padding([10, 12])
            .width(Length::Fill)
            .style(|theme: &cosmic::Theme| elevated_box(theme, TOKENS.radius_md)),
        );
    } else if let Some(ref err) = search.error {
        list_col = list_col.push(
            widget::container(
                widget::column::with_children(vec![
                    colored_caption("Search failed", to_color(TOKENS.danger)),
                    muted_caption(err),
                    nyar_button("Retry", BtnKind::Subtle, Message::SubmitSearch),
                ])
                .spacing(6),
            )
            .padding([10, 12])
            .width(Length::Fill)
            .style(|theme: &cosmic::Theme| elevated_box(theme, TOKENS.radius_md)),
        );
    } else {
        if search.local_only_fallback {
            list_col = list_col.push(
                widget::container(
                    widget::row::with_children(vec![
                        tone_caption("Offline · local encrypted cache", Tone::Warning),
                        widget::space::horizontal().into(),
                        nyar_button("Retry", BtnKind::Subtle, Message::SubmitSearch),
                    ])
                    .spacing(6)
                    .align_y(Alignment::Center),
                )
                .padding([6, 10])
                .width(Length::Fill)
                .style(|theme: &cosmic::Theme| elevated_box(theme, TOKENS.radius_sm)),
            );
        }

        if search.loading {
            list_col = list_col.push(
                widget::container(muted_caption("Searching workspace history…")).padding([14, 8]),
            );
        } else if search.results.is_empty() {
            let empty_msg = if search.submitted_query.is_some() {
                "No results. Try changing the query or clearing filters."
            } else {
                "Enter keywords or pick filters above, then press Enter."
            };
            list_col = list_col.push(widget::container(muted_caption(empty_msg)).padding([14, 8]));
        } else {
            for (idx, hit) in search.results.iter().enumerate() {
                let is_selected = idx == search.selected_idx;
                list_col = list_col.push(view_search_hit_card(
                    idx,
                    hit,
                    &parsed.terms,
                    is_selected,
                ));
            }
            if search.has_more {
                let more_el: Element<'a, Message> = if search.loading_more {
                    muted_caption("Loading more…")
                } else {
                    nyar_button("Load more results", BtnKind::Subtle, Message::SearchLoadMore)
                };
                list_col = list_col.push(
                    widget::container(more_el)
                        .width(Length::Fill)
                        .align_x(Alignment::Center)
                        .padding([6, 0]),
                );
            }
        }
    }

    let footer = widget::row::with_children(vec![
        muted_caption("↑ ↓ Select"),
        muted_caption("Enter Open"),
        widget::space::horizontal().into(),
        muted_caption("Esc Close"),
    ])
    .spacing(10)
    .align_y(Alignment::Center);

    let panel_col = widget::column::with_children(vec![
        header.into(),
        panel_search_bar,
        filter_col.into(),
        h_hairline(),
        widget::scrollable(list_col)
            .width(Length::Fill)
            .height(Length::Fill)
            .into(),
        h_hairline(),
        footer.into(),
    ])
    .spacing(10)
    .height(Length::Fill);

    widget::container(panel_col)
        .width(Length::Fixed(SEARCH_PANEL_WIDTH))
        .height(Length::Fill)
        .padding([16, 14])
        .style(move |theme: &cosmic::Theme| {
            let ct = theme.cosmic();
            cosmic::iced::widget::container::Style {
                background: Some(Background::Color(Color::from(
                    ct.secondary_container_color(),
                ))),
                border: if as_overlay {
                    Border {
                        color: Color::from(ct.bg_divider()),
                        width: 1.0,
                        radius: 0.0.into(),
                    }
                } else {
                    Border::default()
                },
                shadow: if as_overlay {
                    cosmic::iced::Shadow {
                        color: alpha(Color::BLACK, 0.45),
                        offset: cosmic::iced::Vector::new(-4.0, 0.0),
                        blur_radius: 20.0,
                    }
                } else {
                    cosmic::iced::Shadow::default()
                },
                ..Default::default()
            }
        })
        .into()
}

fn view_search_hit_card<'a>(
    idx: usize,
    hit: &'a SearchHit,
    terms: &[String],
    selected: bool,
) -> Element<'a, Message> {
    let today = Utc::now().date_naive();
    let time_str = if hit.created_at.date_naive() == today {
        hit.created_at.format("%H:%M").to_string()
    } else {
        hit.created_at.format("%Y-%m-%d").to_string()
    };

    let mut meta_items: Vec<Element<'a, Message>> = vec![
        widget::text::body(&hit.author_name).size(13).into(),
    ];
    if hit.author_is_app {
        meta_items.push(tone_pill("APP", Tone::Brand));
    }
    if hit.kind == SearchHitKind::Card {
        meta_items.push(tone_pill("CARD", Tone::Warning));
    }
    if hit.from_local_cache {
        meta_items.push(tone_pill("LOCAL", Tone::Muted));
    }
    meta_items.push(muted_caption(&format!("#{}", hit.channel_name)));
    meta_items.push(widget::space::horizontal().into());
    meta_items.push(muted_caption(&time_str));

    let meta_row = widget::row::with_children(meta_items)
        .spacing(5)
        .align_y(Alignment::Center);

    // Highlighted snippet row
    let spans = highlight_segments(&hit.snippet, terms);
    let mut snippet_items: Vec<Element<'a, Message>> = Vec::with_capacity(spans.len() + 1);
    if hit.kind == SearchHitKind::Card {
        snippet_items.push(tone_caption("◉ ", Tone::Brand));
    }
    for span in spans {
        if span.matched {
            let mark = widget::container(
                colored_caption(&span.text, Color::from_rgb(1.0, 0.90, 0.63)),
            )
            .padding([0, 3])
            .style(|_theme: &cosmic::Theme| cosmic::iced::widget::container::Style {
                background: Some(Background::Color(Color::from_rgba(0.38, 0.33, 0.18, 0.9))),
                border: Border {
                    radius: 3.0.into(),
                    ..Border::default()
                },
                ..Default::default()
            });
            snippet_items.push(mark.into());
        } else if !span.text.is_empty() {
            snippet_items.push(widget::text::body(span.text).size(13).into());
        }
    }
    let snippet_row = widget::row::with_children(snippet_items)
        .spacing(0)
        .wrap();

    let mut card_col = widget::column::with_capacity(3)
        .spacing(5)
        .push(meta_row)
        .push(snippet_row);

    if selected {
        let open_row = widget::row::with_children(vec![
            widget::space::horizontal().into(),
            widget::button::custom(
                widget::container(tone_caption("Open ↗", Tone::Brand)).padding([2, 8]),
            )
            .padding(0)
            .class(flat_hover_button_class(6.0))
            .on_press(Message::SearchOpenHit(idx))
            .into(),
        ]);
        card_col = card_col.push(open_row);
    }

    let card_box = widget::container(card_col)
        .width(Length::Fill)
        .padding([9, 11])
        .style(move |theme: &cosmic::Theme| {
            let ct = theme.cosmic();
            if selected {
                let accent = Color::from(ct.accent_color());
                cosmic::iced::widget::container::Style {
                    background: Some(Background::Color(alpha(accent, 0.14))),
                    border: Border {
                        color: alpha(accent, 0.52),
                        width: 1.5,
                        radius: TOKENS.radius_md.into(),
                    },
                    ..Default::default()
                }
            } else {
                elevated_box(theme, TOKENS.radius_md)
            }
        });

    widget::button::custom(card_box)
        .width(Length::Fill)
        .padding(0)
        .class(flat_hover_button_class(TOKENS.radius_md))
        .on_press(Message::SearchSelectHit(idx))
        .into()
}

/// Renders the centered Quick Jump & Command Palette modal (`Ctrl+K` / `>`).
pub fn view_palette_modal<'a>(
    search: &'a SearchUiState,
    mode: PaletteMode,
    items: Vec<PaletteItem>,
) -> Element<'a, Message> {
    let backdrop = widget::button::custom(
        widget::container(widget::space::horizontal())
            .width(Length::Fill)
            .height(Length::Fill)
            .style(|_theme: &cosmic::Theme| cosmic::iced::widget::container::Style {
                background: Some(Background::Color(alpha(Color::BLACK, 0.52))),
                ..Default::default()
            }),
    )
    .width(Length::Fill)
    .height(Length::Fill)
    .padding(0)
    .class(flat_hover_button_class(0.0))
    .on_press(Message::ClosePalette);

    let input = widget::text_input(
        "Channel, person, live card or > command",
        &search.palette_query,
    )
    .id(search.palette_input_id.clone())
    .on_input(Message::PaletteQueryChanged)
    .on_submit(|_| Message::PaletteActivateSelected)
    .width(Length::Fill);

    let mut top_row_items: Vec<Element<'a, Message>> = vec![input.into()];
    if !search.palette_query.is_empty() {
        top_row_items.push(nyar_button(
            "✕",
            BtnKind::Subtle,
            Message::PaletteQueryChanged(String::new()),
        ));
    }
    top_row_items.push(nyar_button("Esc", BtnKind::Subtle, Message::ClosePalette));

    let top_row = widget::row::with_children(top_row_items)
        .spacing(6)
        .align_y(Alignment::Center);

    let mut body_col = widget::column::with_capacity(items.len() + 3).spacing(4);

    if let Some(cmd_id) = search.palette_confirm_cmd {
        let confirm_desc = match cmd_id {
            CommandId::DeleteActiveChannel => {
                "This permanently deletes the active channel and its messages."
            }
            _ => "Confirm executing this action?",
        };
        body_col = body_col.push(
            widget::container(
                widget::column::with_children(vec![
                    colored_caption("Confirm dangerous action", to_color(TOKENS.danger)),
                    widget::text::body(confirm_desc).size(13).into(),
                    widget::row::with_children(vec![
                        nyar_button("Cancel", BtnKind::Subtle, Message::PaletteCancelConfirm),
                        nyar_button("Confirm", BtnKind::Danger, Message::PaletteConfirmCommand),
                    ])
                    .spacing(8)
                    .into(),
                ])
                .spacing(8),
            )
            .padding([12, 14])
            .width(Length::Fill)
            .style(|theme: &cosmic::Theme| elevated_box(theme, TOKENS.radius_md)),
        );
    } else {
        let section_label = match mode {
            PaletteMode::Commands => "COMMANDS",
            PaletteMode::QuickJump if search.palette_query.trim().is_empty() => "QUICK ACCESS",
            PaletteMode::QuickJump => "JUMP TO OR RUN",
        };
        body_col = body_col.push(widget::container(muted_caption(section_label)).padding([4, 6]));

        if items.is_empty() {
            body_col = body_col.push(
                widget::container(muted_caption("No matching commands or targets"))
                    .padding([12, 8]),
            );
        } else {
            for (idx, item) in items.into_iter().enumerate() {
                let selected = idx == search.palette_selected_idx;
                let mut row_items: Vec<Element<'a, Message>> = vec![
                    widget::container(tone_caption(item.icon, Tone::Brand))
                        .width(Length::Fixed(22.0))
                        .align_x(Alignment::Center)
                        .into(),
                    widget::text::body(item.label)
                        .size(14)
                        .width(Length::Fill)
                        .into(),
                    muted_caption(&item.kind_label),
                ];
                if selected {
                    row_items.push(tone_caption("↵", Tone::Brand));
                }

                let row_box = widget::container(
                    widget::row::with_children(row_items)
                        .spacing(8)
                        .align_y(Alignment::Center),
                )
                .width(Length::Fill)
                .padding([9, 10])
                .style(move |theme: &cosmic::Theme| {
                    let ct = theme.cosmic();
                    if selected {
                        let accent = Color::from(ct.accent_color());
                        cosmic::iced::widget::container::Style {
                            background: Some(Background::Color(alpha(accent, 0.16))),
                            border: Border {
                                color: alpha(accent, 0.48),
                                width: 1.0,
                                radius: TOKENS.radius_sm.into(),
                            },
                            ..Default::default()
                        }
                    } else {
                        cosmic::iced::widget::container::Style::default()
                    }
                });

                body_col = body_col.push(
                    widget::button::custom(row_box)
                        .width(Length::Fill)
                        .padding(0)
                        .class(flat_hover_button_class(TOKENS.radius_sm))
                        .on_press(Message::PaletteActivateIndex(idx)),
                );
            }
        }
    }

    let footer = widget::row::with_children(vec![
        muted_caption("↑ ↓ Select"),
        muted_caption("Enter Open"),
        muted_caption("> Commands"),
        widget::space::horizontal().into(),
        muted_caption("Esc Close"),
    ])
    .spacing(12)
    .align_y(Alignment::Center);

    let modal_card = widget::container(
        widget::column::with_children(vec![
            top_row.into(),
            h_hairline(),
            widget::scrollable(body_col)
                .width(Length::Fill)
                .height(Length::Fixed(320.0))
                .into(),
            h_hairline(),
            footer.into(),
        ])
        .spacing(10),
    )
    .width(Length::Fixed(560.0))
    .padding([14, 16])
    .style(|theme: &cosmic::Theme| {
        let ct = theme.cosmic();
        cosmic::iced::widget::container::Style {
            background: Some(Background::Color(Color::from(
                ct.secondary_container_color(),
            ))),
            border: Border {
                color: Color::from(ct.bg_divider()),
                width: 1.0,
                radius: TOKENS.radius_lg.into(),
            },
            shadow: cosmic::iced::Shadow {
                color: alpha(Color::BLACK, 0.55),
                offset: cosmic::iced::Vector::new(0.0, 14.0),
                blur_radius: 36.0,
            },
            ..Default::default()
        }
    });

    let centered = widget::container(modal_card)
        .width(Length::Fill)
        .height(Length::Fill)
        .align_x(Alignment::Center)
        .align_y(Alignment::Start)
        .padding([52, 16]);

    cosmic::iced::widget::stack![backdrop, centered]
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
}

fn filter_chip_button<'a>(label: &str, active: bool, msg: Message) -> Element<'a, Message> {
    let text_el: Element<'a, Message> = if active {
        tone_caption(label, Tone::Brand)
    } else {
        muted_caption(label)
    };
    widget::button::custom(
        widget::container(text_el)
            .padding([5, 9])
            .style(move |theme: &cosmic::Theme| {
                let ct = theme.cosmic();
                if active {
                    let accent = Color::from(ct.accent_color());
                    cosmic::iced::widget::container::Style {
                        background: Some(Background::Color(alpha(accent, 0.16))),
                        border: Border {
                            color: alpha(accent, 0.45),
                            width: 1.0,
                            radius: TOKENS.radius_sm.into(),
                        },
                        ..Default::default()
                    }
                } else {
                    elevated_box(theme, TOKENS.radius_sm)
                }
            }),
    )
    .padding(0)
    .class(flat_hover_button_class(TOKENS.radius_sm))
    .on_press(msg)
    .into()
}

fn cycle_option(options: &[&str], current: Option<&str>) -> Option<String> {
    if options.is_empty() {
        return None;
    }
    match current {
        None => Some(options[0].to_ascii_lowercase()),
        Some(cur) => {
            let pos = options.iter().position(|o| o.eq_ignore_ascii_case(cur));
            match pos {
                Some(i) if i + 1 < options.len() => Some(options[i + 1].to_ascii_lowercase()),
                _ => None,
            }
        }
    }
}
