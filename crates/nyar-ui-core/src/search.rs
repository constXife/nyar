use nyar_core::{Channel, EntityId, LiveCard, ParsedSearchQuery};

/// Active mode inside the Quick Jump & Command Palette modal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaletteMode {
    QuickJump,
    Commands,
}

/// Context-aware command identifiers executable from the palette.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CommandId {
    SearchActiveChannel,
    SearchAllMessages,
    SearchLiveCards,
    SearchCiUpdates,
    ToggleSidebar,
    ToggleMembers,
    CreateChannel,
    OpenSettings,
    DeleteActiveChannel,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandSpec {
    pub id: CommandId,
    pub label: String,
    pub hint: String,
    pub requires_confirm: bool,
}

/// Navigation or command entry displayed in the Quick Jump / Command Palette.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PaletteAction {
    Channel {
        id: EntityId,
        name: String,
    },
    Person {
        handle: String,
    },
    App {
        name: String,
    },
    LiveCard {
        channel_id: EntityId,
        entity_key: String,
        title: String,
    },
    Command {
        id: CommandId,
        requires_confirm: bool,
    },
    BrowseCommands,
    SearchHistory {
        query: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaletteItem {
    pub icon: &'static str,
    pub label: String,
    pub kind_label: String,
    pub action: PaletteAction,
}

/// Context provided to build workspace-aware palette entries and commands.
pub struct PaletteContext<'a> {
    pub channels: &'a [Channel],
    pub active_channel_name: Option<&'a str>,
    pub members: &'a [(String, String)], // (handle, display_name)
    pub apps: &'a [(String, Option<String>)], // (app_name, category)
    pub cards: &'a [&'a LiveCard],
    pub can_delete_active_channel: bool,
}

pub fn available_commands(ctx: &PaletteContext<'_>) -> Vec<CommandSpec> {
    let mut cmds = Vec::new();
    if let Some(ch) = ctx.active_channel_name {
        cmds.push(CommandSpec {
            id: CommandId::SearchActiveChannel,
            label: format!("Search #{ch}"),
            hint: "Ctrl F".into(),
            requires_confirm: false,
        });
    }
    cmds.push(CommandSpec {
        id: CommandId::SearchAllMessages,
        label: "Search all messages".into(),
        hint: "Ctrl Shift F".into(),
        requires_confirm: false,
    });
    cmds.push(CommandSpec {
        id: CommandId::SearchLiveCards,
        label: "Show active Live Cards".into(),
        hint: "type:card".into(),
        requires_confirm: false,
    });
    cmds.push(CommandSpec {
        id: CommandId::SearchCiUpdates,
        label: "Search CI/CD updates".into(),
        hint: "Last 12 months".into(),
        requires_confirm: false,
    });
    cmds.push(CommandSpec {
        id: CommandId::ToggleSidebar,
        label: "Toggle sidebar".into(),
        hint: "Ctrl B".into(),
        requires_confirm: false,
    });
    cmds.push(CommandSpec {
        id: CommandId::ToggleMembers,
        label: "Toggle members panel".into(),
        hint: "Members".into(),
        requires_confirm: false,
    });
    cmds.push(CommandSpec {
        id: CommandId::CreateChannel,
        label: "Create channel".into(),
        hint: "Channel".into(),
        requires_confirm: false,
    });
    cmds.push(CommandSpec {
        id: CommandId::OpenSettings,
        label: "Open settings".into(),
        hint: "Workspace".into(),
        requires_confirm: false,
    });
    if ctx.can_delete_active_channel
        && let Some(ch) = ctx.active_channel_name
    {
        cmds.push(CommandSpec {
            id: CommandId::DeleteActiveChannel,
            label: format!("Delete channel #{ch}"),
            hint: "Danger · Confirm".into(),
            requires_confirm: true,
        });
    }
    cmds
}

/// Builds the ordered list of items for the Quick Jump / Command Palette.
pub fn build_palette_items(
    raw_query: &str,
    ctx: &PaletteContext<'_>,
) -> (PaletteMode, Vec<PaletteItem>) {
    let trimmed = raw_query.trim();
    let commands = available_commands(ctx);

    if let Some(cmd_raw) = trimmed.strip_prefix('>') {
        let needle = cmd_raw.trim().to_ascii_lowercase();
        let items = commands
            .into_iter()
            .filter(|c| needle.is_empty() || c.label.to_ascii_lowercase().contains(&needle))
            .map(|c| PaletteItem {
                icon: ">",
                label: c.label,
                kind_label: c.hint,
                action: PaletteAction::Command {
                    id: c.id,
                    requires_confirm: c.requires_confirm,
                },
            })
            .collect();
        return (PaletteMode::Commands, items);
    }

    let needle = trimmed.to_ascii_lowercase();
    let mut items = Vec::new();

    for ch in ctx.channels {
        let hay = format!("#{} channel", ch.name).to_ascii_lowercase();
        if needle.is_empty() || hay.contains(&needle) {
            items.push(PaletteItem {
                icon: "#",
                label: ch.name.clone(),
                kind_label: if ch.encrypted {
                    "E2EE Channel".into()
                } else {
                    "Channel".into()
                },
                action: PaletteAction::Channel {
                    id: ch.id,
                    name: ch.name.clone(),
                },
            });
        }
    }

    for card in ctx.cards {
        let hay = format!("{} {} card", card.entity_key, card.title).to_ascii_lowercase();
        if needle.is_empty() || hay.contains(&needle) {
            items.push(PaletteItem {
                icon: "◉",
                label: card.title.clone(),
                kind_label: card.entity_key.clone(),
                action: PaletteAction::LiveCard {
                    channel_id: card.channel_id,
                    entity_key: card.entity_key.clone(),
                    title: card.title.clone(),
                },
            });
        }
    }

    for (handle, display_name) in ctx.members {
        let hay = format!("@{handle} {display_name} person").to_ascii_lowercase();
        if needle.is_empty() || hay.contains(&needle) {
            items.push(PaletteItem {
                icon: "@",
                label: handle.clone(),
                kind_label: if display_name.eq_ignore_ascii_case(handle) {
                    "Person".into()
                } else {
                    display_name.clone()
                },
                action: PaletteAction::Person {
                    handle: handle.clone(),
                },
            });
        }
    }

    for (app_name, category) in ctx.apps {
        let cat_str = category.as_deref().unwrap_or("App");
        let hay = format!("{app_name} {cat_str} app").to_ascii_lowercase();
        if needle.is_empty() || hay.contains(&needle) {
            items.push(PaletteItem {
                icon: "⊞",
                label: app_name.clone(),
                kind_label: cat_str.to_string(),
                action: PaletteAction::App {
                    name: app_name.clone(),
                },
            });
        }
    }

    if trimmed.is_empty() {
        items.truncate(5);
        items.push(PaletteItem {
            icon: ">",
            label: "Browse commands".into(),
            kind_label: ">".into(),
            action: PaletteAction::BrowseCommands,
        });
    } else {
        for c in commands
            .into_iter()
            .filter(|c| c.label.to_ascii_lowercase().contains(&needle))
            .take(2)
        {
            items.push(PaletteItem {
                icon: ">",
                label: c.label,
                kind_label: c.hint,
                action: PaletteAction::Command {
                    id: c.id,
                    requires_confirm: c.requires_confirm,
                },
            });
        }
    }

    items.push(PaletteItem {
        icon: "⌕",
        label: if trimmed.is_empty() {
            "Search history".into()
        } else {
            format!("Search history for \"{trimmed}\"")
        },
        kind_label: "Ctrl Shift F".into(),
        action: PaletteAction::SearchHistory {
            query: trimmed.to_string(),
        },
    });

    (PaletteMode::QuickJump, items)
}

/// Filter menu keys matching the header search dropdown and right results panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FilterKey {
    From,
    In,
    Has,
    Mentions,
    Last,
    App,
    Category,
    Source,
    Type,
}

impl FilterKey {
    pub const fn key_str(self) -> &'static str {
        match self {
            Self::From => "from",
            Self::In => "in",
            Self::Has => "has",
            Self::Mentions => "mentions",
            Self::Last => "last",
            Self::App => "app",
            Self::Category => "category",
            Self::Source => "source",
            Self::Type => "type",
        }
    }

    pub const fn title(self) -> &'static str {
        match self {
            Self::From => "From a person",
            Self::In => "In a channel",
            Self::Has => "Contains",
            Self::Mentions => "Mentions someone",
            Self::Last => "Date",
            Self::App => "From an app",
            Self::Category => "App category",
            Self::Source => "Source",
            Self::Type => "Result type",
        }
    }

    pub const fn hint(self) -> &'static str {
        match self {
            Self::From => "from:  username",
            Self::In => "in:  channel",
            Self::Has => "has:  link or file",
            Self::Mentions => "mentions:  username",
            Self::Last => "Today, last 7 days, last 12 months…",
            Self::App => "app:  GitHub, Grafana, Buildkite…",
            Self::Category => "category:  CI/CD, monitoring, incidents",
            Self::Source => "source:  people or apps",
            Self::Type => "type:  message or live card",
        }
    }

    pub fn from_str_key(k: &str) -> Option<Self> {
        match k {
            "from" => Some(Self::From),
            "in" => Some(Self::In),
            "has" => Some(Self::Has),
            "mentions" => Some(Self::Mentions),
            "last" => Some(Self::Last),
            "app" => Some(Self::App),
            "category" => Some(Self::Category),
            "source" => Some(Self::Source),
            "type" => Some(Self::Type),
            _ => None,
        }
    }

    pub const fn is_secondary(self) -> bool {
        matches!(self, Self::App | Self::Category | Self::Source | Self::Type)
    }
}

/// Current level in the header filter dropdown menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FilterMenuLevel {
    Root,
    More,
    Values(FilterKey),
}

/// Detects if the trailing token in `input` is an incomplete `key:prefix` filter,
/// returning `(FilterKey, prefix)` so the dropdown can jump directly to that submenu.
pub fn detect_typed_filter_prefix(input: &str) -> Option<(FilterKey, String)> {
    if input.ends_with(char::is_whitespace) {
        return None;
    }
    let last_token = input.split_whitespace().last()?;
    let (raw_k, raw_v) = last_token.split_once(':')?;
    let key = FilterKey::from_str_key(&raw_k.to_ascii_lowercase())?;
    let prefix = raw_v.trim_start_matches(['@', '#']).to_ascii_lowercase();
    Some((key, prefix))
}

/// Applies a picked filter value to `raw_input`, replacing any existing token for `key`
/// and enforcing mutual exclusion rules from `ParsedSearchQuery`.
pub fn apply_filter_to_query(raw_input: &str, key: &str, value: Option<&str>) -> String {
    // Strip any incomplete trailing `key:prefix` token before parsing.
    let cleaned: Vec<&str> = raw_input
        .split_whitespace()
        .filter(|tok| {
            let lower = tok.to_ascii_lowercase();
            !lower.starts_with(&format!("{key}:"))
        })
        .collect();
    let mut parsed = ParsedSearchQuery::parse(&cleaned.join(" "));
    parsed.filters.apply_change(key, value);
    parsed.to_query_string()
}

/// Text highlight span for rendering matched terms in search snippets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HighlightSpan {
    pub text: String,
    pub matched: bool,
}

/// Splits `text` into non-overlapping highlighted and non-highlighted segments
/// matching the first occurrence of any query term (case-insensitive).
pub fn highlight_segments(text: &str, terms: &[String]) -> Vec<HighlightSpan> {
    if text.is_empty() || terms.is_empty() {
        return vec![HighlightSpan {
            text: text.to_string(),
            matched: false,
        }];
    }
    let lower = text.to_ascii_lowercase();
    let mut best: Option<(usize, usize)> = None;
    for term in terms {
        let t = term.trim().to_ascii_lowercase();
        if t.is_empty() {
            continue;
        }
        if let Some(pos) = lower.find(&t) {
            let end = pos + t.len();
            if text.is_char_boundary(pos)
                && text.is_char_boundary(end)
                && best.is_none_or(|(b_pos, _)| pos < b_pos)
            {
                best = Some((pos, end));
            }
        }
    }
    let Some((start, end)) = best else {
        return vec![HighlightSpan {
            text: text.to_string(),
            matched: false,
        }];
    };
    let mut out = Vec::with_capacity(3);
    if start > 0 {
        out.push(HighlightSpan {
            text: text[..start].to_string(),
            matched: false,
        });
    }
    out.push(HighlightSpan {
        text: text[start..end].to_string(),
        matched: true,
    });
    if end < text.len() {
        out.push(HighlightSpan {
            text: text[end..].to_string(),
            matched: false,
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_typed_filter_prefix() {
        assert_eq!(
            detect_typed_filter_prefix("payments from:al"),
            Some((FilterKey::From, "al".into()))
        );
        assert_eq!(
            detect_typed_filter_prefix("in:#gen"),
            Some((FilterKey::In, "gen".into()))
        );
        assert_eq!(detect_typed_filter_prefix("from:alice "), None);
    }

    #[test]
    fn applies_filter_and_preserves_terms() {
        let updated = apply_filter_to_query("payments from:al", "from", Some("alice"));
        assert_eq!(updated, "payments from:alice");

        let cleared = apply_filter_to_query(&updated, "from", None);
        assert_eq!(cleared, "payments");
    }

    #[test]
    fn highlights_matching_term_case_insensitively() {
        let spans = highlight_segments("Payments v1.42 canary", &["v1.42".into()]);
        assert_eq!(spans.len(), 3);
        assert_eq!(
            spans[0],
            HighlightSpan {
                text: "Payments ".into(),
                matched: false
            }
        );
        assert_eq!(
            spans[1],
            HighlightSpan {
                text: "v1.42".into(),
                matched: true
            }
        );
        assert_eq!(
            spans[2],
            HighlightSpan {
                text: " canary".into(),
                matched: false
            }
        );
    }
}
