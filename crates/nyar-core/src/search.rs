use std::collections::HashSet;

use chrono::{DateTime, Duration, NaiveDate, TimeZone, Utc};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::{EntityId, LiveCard, Message};

/// Inclusive UTC datetime range `(start, end)`.
pub type DateBounds = (Option<DateTime<Utc>>, Option<DateTime<Utc>>);

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum SearchValidationError {
    #[error("start date ({after}) must precede end date ({before})")]
    InvalidDateRange { after: NaiveDate, before: NaiveDate },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SearchSource {
    People,
    Apps,
}

impl SearchSource {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::People => "people",
            Self::Apps => "apps",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "people" => Some(Self::People),
            "apps" => Some(Self::Apps),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SearchHitKind {
    Message,
    Card,
}

impl SearchHitKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Message => "message",
            Self::Card => "card",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "message" => Some(Self::Message),
            "card" => Some(Self::Card),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SearchHasFilter {
    Link,
    File,
}

impl SearchHasFilter {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Link => "link",
            Self::File => "file",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "link" => Some(Self::Link),
            "file" => Some(Self::File),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SearchPeriod {
    Today,
    Last7d,
    Last30d,
    Last1y,
    Range,
}

impl SearchPeriod {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Today => "today",
            Self::Last7d => "7d",
            Self::Last30d => "30d",
            Self::Last1y => "1y",
            Self::Range => "range",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "today" => Some(Self::Today),
            "7d" => Some(Self::Last7d),
            "30d" => Some(Self::Last30d),
            "1y" => Some(Self::Last1y),
            "range" => Some(Self::Range),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SearchSort {
    #[default]
    Newest,
    Oldest,
}

impl SearchSort {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Newest => "newest",
            Self::Oldest => "oldest",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "newest" | "new" => Some(Self::Newest),
            "oldest" | "old" => Some(Self::Oldest),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchFilters {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last: Option<SearchPeriod>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<NaiveDate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<NaiveDate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<SearchHitKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<SearchSource>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mentions: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub has: Option<SearchHasFilter>,
}

impl SearchFilters {
    pub fn is_empty(&self) -> bool {
        self.last.is_none()
            && self.after.is_none()
            && self.before.is_none()
            && self.kind.is_none()
            && self.source.is_none()
            && self.category.is_none()
            && self.app.is_none()
            && self.from.is_none()
            && self.channel.is_none()
            && self.mentions.is_none()
            && self.has.is_none()
    }

    /// Computes inclusive UTC datetime bounds from `last`, `after`, and `before`.
    pub fn date_bounds(&self, today: NaiveDate) -> Result<DateBounds, SearchValidationError> {
        if let (Some(after), Some(before)) = (self.after, self.before)
            && after > before
        {
            return Err(SearchValidationError::InvalidDateRange { after, before });
        }

        let period_start = match self.last {
            Some(SearchPeriod::Today) => Some(today),
            Some(SearchPeriod::Last7d) => Some(today - Duration::days(6)),
            Some(SearchPeriod::Last30d) => Some(today - Duration::days(29)),
            Some(SearchPeriod::Last1y) => Some(today - Duration::days(364)),
            Some(SearchPeriod::Range) | None => None,
        };

        let start_date = match (period_start, self.after) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        };

        let start_dt = start_date.and_then(|d| {
            d.and_hms_opt(0, 0, 0)
                .map(|ndt| Utc.from_utc_datetime(&ndt))
        });
        let end_dt = self.before.and_then(|d| {
            d.and_hms_nano_opt(23, 59, 59, 999_999_999)
                .map(|ndt| Utc.from_utc_datetime(&ndt))
        });
        Ok((start_dt, end_dt))
    }

    /// Applies a single visual filter update while maintaining mutually exclusive
    /// filter invariants (`from` vs `app`/`category`/`source`, `last` vs `after`/`before`).
    pub fn apply_change(&mut self, key: &str, value: Option<&str>) {
        let val = value
            .map(str::trim)
            .filter(|v| !v.is_empty() && !v.eq_ignore_ascii_case("all"));
        match key {
            "last" => {
                self.last = val.and_then(SearchPeriod::parse);
                self.after = None;
                self.before = None;
            }
            "after" => {
                self.after = val.and_then(|v| NaiveDate::parse_from_str(v, "%Y-%m-%d").ok());
                if self.after.is_some() {
                    self.last = Some(SearchPeriod::Range);
                }
            }
            "before" => {
                self.before = val.and_then(|v| NaiveDate::parse_from_str(v, "%Y-%m-%d").ok());
                if self.before.is_some() {
                    self.last = Some(SearchPeriod::Range);
                }
            }
            "type" => {
                self.kind = val.and_then(SearchHitKind::parse);
            }
            "source" => {
                self.source = val.and_then(SearchSource::parse);
                if self.source != Some(SearchSource::Apps) {
                    self.category = None;
                    self.app = None;
                }
                if self.source != Some(SearchSource::People) {
                    self.from = None;
                }
            }
            "from" => {
                self.from = val.map(|v| v.trim_start_matches('@').to_lowercase());
                if self.from.is_some() {
                    self.source = None;
                    self.category = None;
                    self.app = None;
                }
            }
            "app" => {
                self.app = val.map(str::to_lowercase);
                if self.app.is_some() {
                    self.source = None;
                    self.from = None;
                }
            }
            "category" => {
                self.category = val.map(str::to_lowercase);
                if self.category.is_some() {
                    self.source = None;
                    self.from = None;
                }
            }
            "in" => {
                self.channel = val.map(|v| v.trim_start_matches('#').to_lowercase());
            }
            "mentions" => {
                self.mentions = val.map(|v| v.trim_start_matches('@').to_lowercase());
            }
            "has" => {
                self.has = val.and_then(SearchHasFilter::parse);
            }
            _ => {}
        }
    }
}

/// Parsed representation of the unified search query language.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParsedSearchQuery {
    pub terms: Vec<String>,
    pub filters: SearchFilters,
}

impl ParsedSearchQuery {
    pub fn parse(raw: &str) -> Self {
        let mut parsed = Self::default();
        for token in raw.split_whitespace() {
            if let Some((raw_k, raw_v)) = token.split_once(':') {
                let k = raw_k.to_ascii_lowercase();
                let v = raw_v.trim_start_matches(['@', '#']).to_ascii_lowercase();
                if v.is_empty() {
                    parsed.terms.push(token.to_string());
                    continue;
                }
                match k.as_str() {
                    "last" if SearchPeriod::parse(&v).is_some() => {
                        parsed.filters.last = SearchPeriod::parse(&v);
                    }
                    "after" if NaiveDate::parse_from_str(&v, "%Y-%m-%d").is_ok() => {
                        parsed.filters.after = NaiveDate::parse_from_str(&v, "%Y-%m-%d").ok();
                    }
                    "before" if NaiveDate::parse_from_str(&v, "%Y-%m-%d").is_ok() => {
                        parsed.filters.before = NaiveDate::parse_from_str(&v, "%Y-%m-%d").ok();
                    }
                    "type" if SearchHitKind::parse(&v).is_some() => {
                        parsed.filters.kind = SearchHitKind::parse(&v);
                    }
                    "source" if SearchSource::parse(&v).is_some() => {
                        parsed.filters.source = SearchSource::parse(&v);
                    }
                    "has" if SearchHasFilter::parse(&v).is_some() => {
                        parsed.filters.has = SearchHasFilter::parse(&v);
                    }
                    "from" => parsed.filters.from = Some(v),
                    "app" => parsed.filters.app = Some(v),
                    "category" => parsed.filters.category = Some(v),
                    "in" => parsed.filters.channel = Some(v),
                    "mentions" => parsed.filters.mentions = Some(v),
                    _ => parsed.terms.push(token.to_string()),
                }
            } else {
                parsed.terms.push(token.to_string());
            }
        }
        parsed
    }

    pub fn is_empty(&self) -> bool {
        self.terms.is_empty() && self.filters.is_empty()
    }

    /// Serializes terms and structured filters back into a canonical query string.
    pub fn to_query_string(&self) -> String {
        let mut parts = self.terms.clone();
        if let Some(last) = self.filters.last {
            // Omit `last:range` when explicit dates are present unless no dates are set yet.
            if last != SearchPeriod::Range
                || (self.filters.after.is_none() && self.filters.before.is_none())
            {
                parts.push(format!("last:{}", last.as_str()));
            }
        }
        if let Some(after) = self.filters.after {
            parts.push(format!("after:{after}"));
        }
        if let Some(before) = self.filters.before {
            parts.push(format!("before:{before}"));
        }
        if let Some(kind) = self.filters.kind {
            parts.push(format!("type:{}", kind.as_str()));
        }
        if let Some(source) = self.filters.source {
            parts.push(format!("source:{}", source.as_str()));
        }
        if let Some(cat) = &self.filters.category {
            parts.push(format!("category:{cat}"));
        }
        if let Some(app) = &self.filters.app {
            parts.push(format!("app:{app}"));
        }
        if let Some(from) = &self.filters.from {
            parts.push(format!("from:{from}"));
        }
        if let Some(ch) = &self.filters.channel {
            parts.push(format!("in:{ch}"));
        }
        if let Some(m) = &self.filters.mentions {
            parts.push(format!("mentions:{m}"));
        }
        if let Some(has) = self.filters.has {
            parts.push(format!("has:{}", has.as_str()));
        }
        parts.join(" ")
    }
}

/// Structured search request accepted by `SearchStore` and local cache search.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchRequest {
    pub raw_query: String,
    #[serde(default)]
    pub sort: SearchSort,
    pub limit: usize,
    #[serde(default)]
    pub offset: usize,
    /// Optional RBAC channel allow-list enforced by the server.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allowed_channel_ids: Option<Vec<EntityId>>,
}

impl SearchRequest {
    pub fn new(raw_query: impl Into<String>, limit: usize) -> Self {
        Self {
            raw_query: raw_query.into(),
            sort: SearchSort::Newest,
            limit: limit.clamp(1, 100),
            offset: 0,
            allowed_channel_ids: None,
        }
    }

    pub fn parsed(&self) -> ParsedSearchQuery {
        ParsedSearchQuery::parse(&self.raw_query)
    }
}

/// Full-text / structured search match returned by `SearchStore` or local cache.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchHit {
    pub id: EntityId,
    pub kind: SearchHitKind,
    pub workspace_id: EntityId,
    pub channel_id: EntityId,
    pub channel_name: String,
    pub author_name: String,
    #[serde(default)]
    pub author_is_app: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_category: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entity_key: Option<String>,
    pub snippet: String,
    pub created_at: DateTime<Utc>,
    #[serde(default)]
    pub from_local_cache: bool,
}

/// Paginated search response returned by `SearchStore` and the HTTP API.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchPage {
    pub hits: Vec<SearchHit>,
    pub total: usize,
    pub offset: usize,
    pub limit: usize,
    pub has_more: bool,
}

/// Returns `true` if `body` contains a URL (`http://` or `https://`).
pub fn body_has_link(body: &str) -> bool {
    body.contains("https://") || body.contains("http://")
}

/// Returns `true` if `body` references an uploaded attachment or file token.
pub fn body_has_file(body: &str) -> bool {
    body.contains("![")
        || body.contains("/blobs/")
        || body.contains("[file:")
        || body.split_whitespace().any(|tok| {
            let clean = tok.trim_matches(|c: char| !c.is_alphanumeric() && c != '.' && c != '-');
            [
                ".csv", ".pdf", ".png", ".jpg", ".jpeg", ".webp", ".log", ".json", ".txt", ".zip",
                ".tar", ".gz",
            ]
            .iter()
            .any(|ext| clean.to_ascii_lowercase().ends_with(ext))
        })
}

/// Evaluates whether a `Message` matches `parsed` query terms and filters.
pub fn message_matches_query(
    msg: &Message,
    channel_name: &str,
    parsed: &ParsedSearchQuery,
    date_bounds: (Option<DateTime<Utc>>, Option<DateTime<Utc>>),
) -> Option<String> {
    if parsed.filters.kind == Some(SearchHitKind::Card) {
        return None;
    }
    let body = msg.content.as_plaintext()?;
    if !matches_common_filters(
        channel_name,
        msg.author.display_name(),
        msg.author.is_app(),
        msg.author.app_category(),
        body,
        msg.created_at,
        parsed,
        date_bounds,
    ) {
        return None;
    }
    Some(body.to_string())
}

/// Evaluates whether a `LiveCard` matches `parsed` query terms and filters.
pub fn card_matches_query(
    card: &LiveCard,
    channel_name: &str,
    parsed: &ParsedSearchQuery,
    date_bounds: (Option<DateTime<Utc>>, Option<DateTime<Utc>>),
) -> Option<String> {
    if parsed.filters.kind == Some(SearchHitKind::Message) {
        return None;
    }
    let (app_name, category) = infer_card_app(&card.entity_key);
    let snippet = format!("{} · {}", card.entity_key, card.title);
    if !matches_common_filters(
        channel_name,
        app_name,
        true,
        category,
        &snippet,
        card.updated_at,
        parsed,
        date_bounds,
    ) {
        return None;
    }
    Some(snippet)
}

/// Infers app name & category from a `LiveCard` entity key prefix (e.g. `deploy:` → CI, `icm:` → incidents).
pub fn infer_card_app(entity_key: &str) -> (&'static str, Option<&'static str>) {
    let lower = entity_key.to_ascii_lowercase();
    if lower.starts_with("deploy:") || lower.starts_with("ci:") || lower.starts_with("build:") {
        ("buildkite", Some("ci"))
    } else if lower.starts_with("icm:") || lower.starts_with("inc:") || lower.starts_with("alert:")
    {
        ("pagerduty", Some("incidents"))
    } else if lower.starts_with("mon:") || lower.starts_with("metric:") {
        ("grafana", Some("monitoring"))
    } else {
        ("nyar-ops", Some("incidents"))
    }
}

#[allow(clippy::too_many_arguments)]
fn matches_common_filters(
    channel_name: &str,
    author_name: &str,
    author_is_app: bool,
    app_category: Option<&str>,
    body: &str,
    created_at: DateTime<Utc>,
    parsed: &ParsedSearchQuery,
    (start_dt, end_dt): (Option<DateTime<Utc>>, Option<DateTime<Utc>>),
) -> bool {
    let f = &parsed.filters;
    if let Some(start) = start_dt
        && created_at < start
    {
        return false;
    }
    if let Some(end) = end_dt
        && created_at > end
    {
        return false;
    }
    if let Some(ch) = &f.channel
        && !channel_name.eq_ignore_ascii_case(ch)
    {
        return false;
    }
    if let Some(src) = f.source {
        match src {
            SearchSource::People if author_is_app => return false,
            SearchSource::Apps if !author_is_app => return false,
            _ => {}
        }
    }
    if let Some(from) = &f.from
        && (author_is_app || !author_name.eq_ignore_ascii_case(from))
    {
        return false;
    }
    if let Some(app) = &f.app
        && (!author_is_app || !author_name.eq_ignore_ascii_case(app))
    {
        return false;
    }
    if let Some(cat) = &f.category {
        let actual = app_category.unwrap_or_default();
        if !author_is_app || !actual.eq_ignore_ascii_case(cat) {
            return false;
        }
    }
    if let Some(mentions) = &f.mentions {
        let needle = format!("@{mentions}");
        if !body.to_ascii_lowercase().contains(&needle) {
            return false;
        }
    }
    if let Some(has) = f.has {
        match has {
            SearchHasFilter::Link if !body_has_link(body) => return false,
            SearchHasFilter::File if !body_has_file(body) => return false,
            _ => {}
        }
    }
    let body_lower = body.to_ascii_lowercase();
    parsed
        .terms
        .iter()
        .all(|t| body_lower.contains(&t.to_ascii_lowercase()))
}

/// Merges server plaintext search hits with local SQLCipher (E2EE / offline) hits,
/// deduplicating by `(kind, id)` and applying consistent ordering.
pub fn merge_search_pages(
    server: Option<SearchPage>,
    local: Option<SearchPage>,
    sort: SearchSort,
    limit: usize,
    offset: usize,
) -> SearchPage {
    let mut seen: HashSet<(SearchHitKind, EntityId)> = HashSet::new();
    let mut merged = Vec::new();

    let mut server_total = 0usize;
    let mut local_extra = 0usize;

    if let Some(sp) = server {
        server_total = sp.total;
        for hit in sp.hits {
            if seen.insert((hit.kind, hit.id)) {
                merged.push(hit);
            }
        }
    }
    if let Some(lp) = local {
        for mut hit in lp.hits {
            hit.from_local_cache = true;
            if seen.insert((hit.kind, hit.id)) {
                local_extra += 1;
                merged.push(hit);
            }
        }
    }

    match sort {
        SearchSort::Newest => merged.sort_by_key(|a| std::cmp::Reverse(a.created_at)),
        SearchSort::Oldest => merged.sort_by_key(|a| a.created_at),
    }

    let total = server_total.max(merged.len()) + if server_total > 0 { local_extra } else { 0 };
    let limit = limit.max(1);
    let hits: Vec<SearchHit> = merged.into_iter().take(limit).collect();
    let has_more = offset + hits.len() < total;

    SearchPage {
        hits,
        total,
        offset,
        limit,
        has_more,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_roundtrips_filters_and_terms() {
        let q = ParsedSearchQuery::parse(
            "payments last:1y category:ci from:@alice in:#general has:link mentions:@bob",
        );
        assert_eq!(q.terms, vec!["payments"]);
        assert_eq!(q.filters.last, Some(SearchPeriod::Last1y));
        assert_eq!(q.filters.category.as_deref(), Some("ci"));
        assert_eq!(q.filters.from.as_deref(), Some("alice"));
        assert_eq!(q.filters.channel.as_deref(), Some("general"));
        assert_eq!(q.filters.has, Some(SearchHasFilter::Link));
        assert_eq!(q.filters.mentions.as_deref(), Some("bob"));

        let serialized = q.to_query_string();
        let reparsed = ParsedSearchQuery::parse(&serialized);
        assert_eq!(reparsed, q);
    }

    #[test]
    fn filter_changes_enforce_mutual_exclusion() {
        let mut f = SearchFilters::default();
        f.apply_change("app", Some("grafana"));
        f.apply_change("category", Some("monitoring"));
        assert_eq!(f.app.as_deref(), Some("grafana"));

        f.apply_change("from", Some("alice"));
        assert_eq!(f.from.as_deref(), Some("alice"));
        assert!(f.app.is_none());
        assert!(f.category.is_none());
        assert!(f.source.is_none());
    }

    #[test]
    fn validates_invalid_date_range() {
        let q = ParsedSearchQuery::parse("after:2026-12-13 before:2026-12-01");
        let today = NaiveDate::from_ymd_opt(2026, 12, 13).unwrap();
        assert!(matches!(
            q.filters.date_bounds(today),
            Err(SearchValidationError::InvalidDateRange { .. })
        ));
    }
}
