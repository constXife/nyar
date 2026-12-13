//! Native COSMIC desktop client for nyar.
//!
//! Thin application shell: owns the window, `NyarClient`, `AppState` and
//! message routing. All reusable UI primitives live under `widgets/`, and all
//! popups/menus are widget-anchored via `cosmic::widget::popover` (no manual
//! window coordinate math).

mod message;
mod session;
mod widgets;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use cosmic::app::{Core, Settings, Task};
use cosmic::iced::core::layout::Limits;
use cosmic::iced::widget::{scrollable, text_editor};
use cosmic::iced::{
    Alignment, Background, Color, Length, Size, Subscription, keyboard, stream, window,
};
use cosmic::widget;
use cosmic::{Application, Element, executor};
use futures_util::SinkExt;
use nyar_client::{
    ClientError, GatewayUpdate, NyarClient, PresenceState, SessionInfo, WorkspaceMemberInfo,
};
use nyar_client_sqlite::{WorkspaceCachePolicy, WorkspaceLocalCache};
use nyar_core::{
    ActorRef, ChannelKind, EntityId, MessageContent, ParsedSearchQuery, SearchHitKind,
    SearchRequest, merge_search_pages,
};
use nyar_protocol::{
    CreateChannelRequest, CreateWorkspaceRequest, EditMessageRequest, ExecuteCardActionRequest,
    GatewayEvent, SendMessageRequest, UpdateMemberProfileRequest,
};
use nyar_ui_core::{
    AppState, CommandId, ConnectionState, FilterMenuLevel, PaletteAction, PaletteContext, Tone,
    apply_filter_to_query, build_palette_items, detect_typed_filter_prefix,
};

use crate::message::{
    AuthMode, CenterView, ComposerPopover, CreateChannelFailure, DeleteChannelTarget, DensityMode,
    Flags, KeyShortcut, LoginStep, MenuAnchor, Message, PendingMessage, PendingSendStatus, RailTab,
    RightView, ThemeMode, WorkspaceProfile, default_workspaces,
};
use crate::widgets::composer::{active_mention_query, view_composer};
use crate::widgets::live_card::{view_compact_card_chip, view_full_live_card};
use crate::widgets::login::{LoginFormState, normalize_server_url, view_login_screen};
use crate::widgets::message::{MessageRowState, view_message_row};
use crate::widgets::panels::{
    CreateChannelError, RAIL_WIDTH, RIGHT_PANEL_WIDTH, SidebarOptions, is_payments_channel,
    view_right_panel, view_sidebar, view_workspace_rail,
};
use crate::widgets::popup::{PopupPlacement, anchored_popup, popup_card};
use crate::widgets::resize::{
    SIDEBAR_DEFAULT_WIDTH, SIDEBAR_MAX_WIDTH, SIDEBAR_MIN_WIDTH, sidebar_resize_handle,
};
use crate::widgets::search::{
    SEARCH_PAGE_SIZE, SEARCH_PANEL_WIDTH, SearchUiState, build_filter_menu_options,
    view_header_search_controls, view_palette_modal, view_search_right_panel,
};
use crate::widgets::{
    BtnKind, SVG_SEND, SVG_SIDEBAR, SVG_USERS, TOKENS, alpha, build_nyar_cosmic_theme,
    colored_caption, elevated_box, flat_hover_button_class, h_hairline, muted_caption, nyar_button,
    nyar_icon_button, render_avatar, to_color, tone_caption, tone_pill, v_hairline,
};

fn resolve_theme(mode: ThemeMode, forced_dark: Option<bool>) -> cosmic::Theme {
    match mode {
        ThemeMode::System => cosmic::theme::system_preference(),
        ThemeMode::Nyar => {
            let is_dark =
                forced_dark.unwrap_or_else(|| cosmic::theme::system_preference().cosmic().is_dark);
            build_nyar_cosmic_theme(is_dark)
        }
    }
}

fn initial_theme_config() -> (ThemeMode, Option<bool>) {
    match std::env::var("NYAR_THEME")
        .ok()
        .map(|v| v.trim().to_ascii_lowercase())
        .as_deref()
    {
        Some("light") => (ThemeMode::Nyar, Some(false)),
        Some("dark") => (ThemeMode::Nyar, Some(true)),
        Some("system") => (ThemeMode::System, None),
        _ => (ThemeMode::Nyar, None),
    }
}

fn initial_density_mode() -> DensityMode {
    match std::env::var("NYAR_DENSITY")
        .ok()
        .map(|v| v.trim().to_ascii_lowercase())
        .as_deref()
    {
        Some("compact") => DensityMode::Compact,
        _ => DensityMode::Comfortable,
    }
}

const WINDOW_SIZE: Size = Size::new(1280.0, 760.0);
const WINDOW_MIN: Size = Size::new(960.0, 600.0);
const MIN_CENTER_DOCKED_WIDTH: f32 = 520.0;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let settings = Settings::default().size(WINDOW_SIZE).size_limits(
        Limits::NONE
            .min_width(WINDOW_MIN.width)
            .min_height(WINDOW_MIN.height),
    );

    let env_server = std::env::var("NYAR_SERVER")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let server_explicit = env_server.is_some();
    let env_token = std::env::var("NYAR_TOKEN")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let force_login = std::env::var("NYAR_LOGIN").as_deref() == Ok("1");

    let saved = if !force_login && env_token.is_none() {
        session::load_session()
    } else {
        None
    };

    let server_url = env_server
        .or_else(|| saved.as_ref().map(|s| s.server_url.clone()))
        .unwrap_or_default();
    let username = std::env::var("NYAR_USER")
        .ok()
        .or_else(|| saved.as_ref().map(|s| s.handle.clone()))
        .or_else(|| std::env::var("USER").ok())
        .unwrap_or_else(|| "alice".into());
    let token = env_token.or_else(|| {
        saved
            .filter(|s| s.server_url.trim_end_matches('/') == server_url.trim_end_matches('/'))
            .map(|s| s.access_token)
    });
    let screenshot_path = std::env::var("NYAR_SCREENSHOT").ok().map(PathBuf::from);
    let initial_thread_key = std::env::var("NYAR_THREAD_KEY").ok();
    let initial_profile = std::env::var("NYAR_PROFILE").ok();
    let initial_draft = std::env::var("NYAR_DRAFT").unwrap_or_default();
    let open_demo_context_menu = std::env::var("NYAR_CONTEXT_MENU").as_deref() == Ok("1");
    let open_demo_profile_menu = std::env::var("NYAR_PROFILE_MENU").as_deref() == Ok("1");
    let initial_search_query = std::env::var("NYAR_OPEN_SEARCH")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let open_palette = std::env::var("NYAR_OPEN_PALETTE").as_deref() == Ok("1");
    let open_filter_menu = std::env::var("NYAR_OPEN_FILTER_MENU").as_deref() == Ok("1");

    cosmic::app::run::<App>(
        settings,
        Flags {
            server_url,
            server_explicit,
            username,
            token,
            force_login,
            screenshot_path,
            initial_thread_key,
            initial_profile,
            initial_draft,
            open_demo_context_menu,
            open_demo_profile_menu,
            initial_search_query,
            open_palette,
            open_filter_menu,
        },
    )?;
    Ok(())
}

#[derive(Debug, Clone, Default)]
struct ChannelDraft {
    text: String,
    attachments: Vec<(String, Option<String>)>,
    editing_message_id: Option<EntityId>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum ThreadDraftKey {
    Message(EntityId),
    CardRoom(String),
}

struct App {
    core: Core,
    client: NyarClient,
    gateway_gen: u64,
    show_login: bool,
    login_form: LoginFormState,
    local_cache: Option<WorkspaceLocalCache>,
    state: AppState,
    center_view: CenterView,
    right_view: RightView,
    workspaces: Vec<WorkspaceProfile>,
    active_workspace_idx: usize,
    workspace_members: Vec<WorkspaceMemberInfo>,
    member_presence: HashMap<EntityId, PresenceState>,
    typing_users: HashMap<(EntityId, EntityId), (String, Instant)>,
    last_typing_sent: Option<(EntityId, Instant)>,
    window_focused: bool,
    avatar_cache: HashMap<String, widget::image::Handle>,
    avatar_fetching: HashSet<String>,
    profile_edit_display_name: String,
    profile_edit_nickname: String,
    profile_edit_avatar_sha: Option<String>,
    profile_saving: bool,
    invite_handle_input: String,
    channels_collapsed: bool,
    payments_collapsed: bool,
    sidebar_scroll_id: widget::Id,
    creating_channel: bool,
    new_channel_name: String,
    create_channel_input_id: widget::Id,
    create_channel_error: Option<CreateChannelError>,
    creating_workspace: bool,
    new_workspace_name: String,
    create_workspace_input_id: widget::Id,
    active_rail_tab: RailTab,
    self_profile_menu_open: bool,
    sidebar_width: f32,
    sidebar_collapsed: bool,
    window_width: f32,
    in_voice: bool,
    draft_content: text_editor::Content,
    editing_message_id: Option<EntityId>,
    composer_popover: ComposerPopover,
    attachments: Vec<(String, Option<String>)>,
    channel_drafts: HashMap<EntityId, ChannelDraft>,
    thread_drafts: HashMap<ThreadDraftKey, String>,
    pending_messages: Vec<PendingMessage>,
    channel_menu_open: bool,
    confirm_delete_channel: Option<DeleteChannelTarget>,
    search: SearchUiState,
    initial_search_query: Option<String>,
    initial_open_palette: bool,
    initial_open_filter_menu: bool,
    highlighted_message_id: Option<EntityId>,
    message_list_scroll_id: widget::Id,
    theme_mode: ThemeMode,
    forced_dark: Option<bool>,
    density_mode: DensityMode,
    active_sessions: Vec<SessionInfo>,
    sessions_loading: bool,
    hovered_message_id: Option<EntityId>,
    context_menu: Option<(EntityId, MenuAnchor)>,
    reactions_by_message: HashMap<EntityId, Vec<(String, u32, bool)>>,
    open_demo_context_menu: bool,
    thread_draft: String,
    toast: Option<String>,
    last_error: Option<String>,
    screenshot_path: Option<PathBuf>,
    screenshot_requested: bool,
}

impl cosmic::Application for App {
    type Executor = executor::Default;
    type Flags = Flags;
    type Message = Message;

    const APP_ID: &'static str = "io.nyar.Cosmic";

    fn core(&self) -> &Core {
        &self.core
    }

    fn core_mut(&mut self) -> &mut Core {
        &mut self.core
    }

    fn init(core: Core, flags: Self::Flags) -> (Self, Task<Self::Message>) {
        let normalized_url = if flags.server_url.trim().is_empty() {
            String::new()
        } else {
            normalize_server_url(&flags.server_url)
        };
        let mut client = NyarClient::new(if normalized_url.is_empty() {
            "http://127.0.0.1:8080"
        } else {
            normalized_url.as_str()
        });
        if let Some(ref tok) = flags.token {
            client = client.with_token(tok.clone());
        }
        let state = AppState::new(&normalized_url, &flags.username);

        let start_on_login = flags.force_login || (!flags.server_explicit && flags.token.is_none());
        let initial_step =
            if normalized_url.is_empty() || (flags.force_login && !flags.server_explicit) {
                LoginStep::ServerSelect
            } else {
                LoginStep::Credentials
            };
        let login_form = LoginFormState::new(initial_step, normalized_url, flags.username.clone());

        let center_view = match flags.initial_thread_key {
            Some(key) => CenterView::Thread {
                thread_id: None,
                title: key.clone(),
                entity_key: Some(key),
            },
            None => CenterView::Channel,
        };
        let right_view = match flags.initial_profile {
            Some(user) => RightView::Profile(user),
            None => RightView::Hidden,
        };

        let mut screenshot_requested = false;
        let initial_task = if start_on_login {
            match initial_step {
                LoginStep::Credentials => fetch_providers_task(client.clone()),
                LoginStep::ServerSelect => {
                    if flags.screenshot_path.is_some() {
                        screenshot_requested = true;
                        Task::perform(
                            async {
                                tokio::time::sleep(Duration::from_millis(800)).await;
                            },
                            |()| cosmic::Action::App(Message::CaptureScreenshot),
                        )
                    } else {
                        Task::none()
                    }
                }
            }
        } else {
            bootstrap_task(client.clone())
        };

        let (theme_mode, forced_dark) = initial_theme_config();
        let theme_task = cosmic::command::set_theme(resolve_theme(theme_mode, forced_dark));
        let initial_task = Task::batch([theme_task, initial_task]);

        (
            Self {
                core,
                client,
                gateway_gen: 0,
                show_login: start_on_login,
                login_form,
                local_cache: None,
                state,
                center_view,
                right_view,
                workspaces: default_workspaces(),
                active_workspace_idx: 0,
                workspace_members: Vec::new(),
                member_presence: HashMap::new(),
                typing_users: HashMap::new(),
                last_typing_sent: None,
                window_focused: true,
                avatar_cache: HashMap::new(),
                avatar_fetching: HashSet::new(),
                profile_edit_display_name: String::new(),
                profile_edit_nickname: String::new(),
                profile_edit_avatar_sha: None,
                profile_saving: false,
                invite_handle_input: String::new(),
                channels_collapsed: false,
                payments_collapsed: false,
                sidebar_scroll_id: widget::Id::new("sidebar-channel-list"),
                creating_channel: false,
                new_channel_name: String::new(),
                create_channel_input_id: widget::Id::new("create-channel-input"),
                create_channel_error: None,
                creating_workspace: false,
                new_workspace_name: String::new(),
                create_workspace_input_id: widget::Id::new("create-workspace-input"),
                active_rail_tab: RailTab::Channels,
                self_profile_menu_open: flags.open_demo_profile_menu,
                sidebar_width: SIDEBAR_DEFAULT_WIDTH,
                sidebar_collapsed: false,
                window_width: WINDOW_SIZE.width,
                in_voice: false,
                draft_content: text_editor::Content::with_text(&flags.initial_draft),
                editing_message_id: None,
                composer_popover: ComposerPopover::None,
                attachments: Vec::new(),
                channel_drafts: HashMap::new(),
                thread_drafts: HashMap::new(),
                pending_messages: Vec::new(),
                channel_menu_open: false,
                confirm_delete_channel: None,
                search: SearchUiState::default(),
                initial_search_query: flags.initial_search_query,
                initial_open_palette: flags.open_palette,
                initial_open_filter_menu: flags.open_filter_menu,
                highlighted_message_id: None,
                message_list_scroll_id: widget::Id::new("channel-message-list"),
                theme_mode,
                forced_dark,
                density_mode: initial_density_mode(),
                active_sessions: Vec::new(),
                sessions_loading: false,
                hovered_message_id: None,
                context_menu: None,
                reactions_by_message: HashMap::new(),
                open_demo_context_menu: flags.open_demo_context_menu,
                thread_draft: String::new(),
                toast: None,
                last_error: None,
                screenshot_path: flags.screenshot_path,
                screenshot_requested,
            },
            initial_task,
        )
    }

    fn update(&mut self, message: Self::Message) -> Task<Self::Message> {
        match message {
            Message::AuthRequired => {
                session::clear_session();
                self.gateway_gen = self.gateway_gen.wrapping_add(1);
                self.show_login = true;
                self.login_form.step = LoginStep::Credentials;
                self.login_form.submitting = false;
                self.login_form.oidc_pending_url = None;
                self.login_form.error = None;
                return fetch_providers_task(self.client.clone());
            }
            Message::AuthConnectServer => {
                if self.login_form.submitting {
                    return Task::none();
                }
                let normalized = normalize_server_url(&self.login_form.server_url);
                if normalized.is_empty() {
                    self.login_form.error = Some("Enter a server address.".into());
                    return Task::none();
                }
                self.login_form.server_url = normalized.clone();
                self.login_form.submitting = true;
                self.login_form.error = None;
                self.login_form.providers = None;
                self.client = NyarClient::new(&normalized);
                return fetch_providers_task(self.client.clone());
            }
            Message::AuthChangeServer => {
                self.login_form.step = LoginStep::ServerSelect;
                self.login_form.submitting = false;
                self.login_form.oidc_pending_url = None;
                self.login_form.error = None;
            }
            Message::AuthProvidersLoaded(Ok(info)) => {
                self.login_form.submitting = false;
                self.login_form.error = None;
                self.login_form.providers = Some(info);
                self.login_form.step = LoginStep::Credentials;
                if self.show_login && self.screenshot_path.is_some() && !self.screenshot_requested {
                    self.screenshot_requested = true;
                    return Task::perform(
                        async {
                            tokio::time::sleep(Duration::from_millis(250)).await;
                        },
                        |()| cosmic::Action::App(Message::CaptureScreenshot),
                    );
                }
            }
            Message::AuthProvidersLoaded(Err(err)) => {
                self.login_form.submitting = false;
                self.login_form.error = Some(format!("Cannot reach server: {err}"));
            }
            Message::AuthModeChanged(mode) => {
                self.login_form.mode = mode;
                self.login_form.error = None;
            }
            Message::AuthServerUrlChanged(url) => {
                self.login_form.server_url = url;
            }
            Message::AuthHandleChanged(handle) => {
                self.login_form.handle = handle;
            }
            Message::AuthDisplayNameChanged(name) => {
                self.login_form.display_name = name;
            }
            Message::AuthPasswordChanged(pw) => {
                self.login_form.password = pw;
            }
            Message::AuthInviteCodeChanged(code) => {
                self.login_form.invite_code = code;
            }
            Message::AuthTokenPasteChanged(tok) => {
                self.login_form.token_paste = tok;
            }
            Message::AuthSubmit => {
                if self.login_form.submitting {
                    return Task::none();
                }
                let server_url = self.login_form.server_url.trim().to_string();
                let handle = self.login_form.handle.trim().to_string();
                let password = self.login_form.password.clone();
                if server_url.is_empty() || handle.is_empty() || password.is_empty() {
                    self.login_form.error =
                        Some("Server URL, handle, and password are required.".into());
                    return Task::none();
                }
                self.login_form.submitting = true;
                self.login_form.error = None;
                let client = NyarClient::new(&server_url).with_device_name(cosmic_device_name());
                let mode = self.login_form.mode;
                let display_name = self.login_form.display_name.trim().to_string();
                let invite_code = self.login_form.invite_code.trim().to_string();
                return Task::perform(
                    async move {
                        let res = match mode {
                            AuthMode::Login => client.login_local(&handle, &password).await,
                            AuthMode::Register => {
                                client
                                    .register_local(
                                        &handle,
                                        (!display_name.is_empty()).then_some(display_name.as_str()),
                                        &password,
                                        (!invite_code.is_empty()).then_some(invite_code.as_str()),
                                    )
                                    .await
                            }
                        };
                        res.map_err(|err| {
                            if err.is_rate_limited() {
                                "Too many attempts. Please wait a moment and try again.".to_string()
                            } else if err.is_unauthorized() {
                                "Invalid handle or password.".to_string()
                            } else {
                                err.to_string()
                            }
                        })
                    },
                    |res| match res {
                        Ok(session) => cosmic::Action::App(Message::AuthSucceeded(session)),
                        Err(err) => cosmic::Action::App(Message::AuthFailed(err)),
                    },
                );
            }
            Message::AuthStartOidc => {
                let server_url = self.login_form.server_url.trim().to_string();
                let client = NyarClient::new(&server_url);
                self.login_form.submitting = true;
                self.login_form.error = None;
                self.login_form.oidc_pending_url = Some("waiting".into());
                return Task::perform(
                    async move {
                        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
                            .await
                            .map_err(|e| format!("failed to start loopback listener: {e}"))?;
                        let port = listener.local_addr().map_err(|e| e.to_string())?.port();
                        let info = client
                            .oidc_start_with_port(Some(port))
                            .await
                            .map_err(|e| format!("OIDC start failed: {e}"))?;
                        let _ = std::process::Command::new("xdg-open")
                            .arg(&info.authorize_url)
                            .spawn();
                        session::wait_for_oidc_loopback(listener).await
                    },
                    |res| cosmic::Action::App(Message::AuthOidcCompleted(res)),
                );
            }
            Message::AuthOidcCompleted(Ok((token, handle))) => {
                let server_url = self.login_form.server_url.trim().to_string();
                let _ = session::save_session(&session::SavedSession {
                    server_url: server_url.clone(),
                    access_token: token.clone(),
                    handle: handle.clone(),
                });
                self.client = NyarClient::new(&server_url).with_token(token);
                self.state.username = handle;
                self.show_login = false;
                self.login_form.submitting = false;
                self.login_form.oidc_pending_url = None;
                self.login_form.error = None;
                return bootstrap_task(self.client.clone());
            }
            Message::AuthOidcCompleted(Err(err)) => {
                self.login_form.submitting = false;
                self.login_form.oidc_pending_url = None;
                self.login_form.error = Some(err);
            }
            Message::AuthApplyPastedToken => {
                let tok = self.login_form.token_paste.trim().to_string();
                if tok.is_empty() {
                    self.login_form.error = Some("Paste a valid nyar_sess_ token.".into());
                    return Task::none();
                }
                let server_url = self.login_form.server_url.trim().to_string();
                let handle = self.login_form.handle.trim().to_string();
                let _ = session::save_session(&session::SavedSession {
                    server_url: server_url.clone(),
                    access_token: tok.clone(),
                    handle: if handle.is_empty() {
                        self.state.username.clone()
                    } else {
                        handle
                    },
                });
                self.client = NyarClient::new(&server_url).with_token(tok);
                self.show_login = false;
                self.login_form.submitting = false;
                self.login_form.oidc_pending_url = None;
                self.login_form.error = None;
                self.login_form.token_paste.clear();
                return bootstrap_task(self.client.clone());
            }
            Message::AuthSucceeded(session_resp) => {
                let server_url = self.login_form.server_url.trim().to_string();
                let _ = session::save_session(&session::SavedSession {
                    server_url: server_url.clone(),
                    access_token: session_resp.access_token.clone(),
                    handle: session_resp.user.handle.clone(),
                });
                self.client = NyarClient::new(&server_url).with_token(session_resp.access_token);
                self.state.username = session_resp.user.handle;
                self.show_login = false;
                self.login_form.submitting = false;
                self.login_form.password.clear();
                self.login_form.error = None;
                return bootstrap_task(self.client.clone());
            }
            Message::AuthFailed(err) => {
                self.login_form.submitting = false;
                self.login_form.error = Some(err);
            }
            Message::SignOut => {
                let old_client = self.client.clone();
                let server_url = self.client.base_url().to_string();
                session::clear_session();
                self.gateway_gen = self.gateway_gen.wrapping_add(1);
                self.self_profile_menu_open = false;
                self.client = NyarClient::new(&server_url);
                self.show_login = true;
                self.login_form.step = LoginStep::Credentials;
                self.login_form.server_url = server_url;
                self.login_form.submitting = false;
                self.login_form.oidc_pending_url = None;
                self.login_form.error = None;
                let logout_task = Task::perform(
                    async move {
                        let _ = old_client.logout().await;
                    },
                    |()| cosmic::Action::App(Message::CloseSelfProfileMenu),
                );
                return Task::batch([logout_task, fetch_providers_task(self.client.clone())]);
            }
            Message::Bootstrapped {
                workspaces,
                channels,
                cards,
                members,
                presence,
            } => {
                self.last_error = None;
                self.workspace_members = members;
                self.member_presence = presence
                    .into_iter()
                    .filter(|p| p.status != PresenceState::Offline)
                    .map(|p| (p.user_id, p.status))
                    .collect();
                self.typing_users.clear();
                if !workspaces.is_empty() {
                    let handle = self.state.username.clone();
                    self.workspaces = workspaces
                        .iter()
                        .enumerate()
                        .map(|(i, ws)| WorkspaceProfile::from_server_workspace(ws, &handle, i))
                        .collect();
                    self.active_workspace_idx = 0;
                }
                if let Some(first_ch) = channels.first() {
                    let ws_id = first_ch.workspace_id;
                    let cache = match (
                        std::env::var("NYAR_CACHE_DIR").ok(),
                        std::env::var("NYAR_CACHE_KEY_HEX").ok(),
                    ) {
                        (Some(dir), Some(key)) => WorkspaceLocalCache::open(
                            ws_id,
                            WorkspaceCachePolicy::Persistent,
                            Some(PathBuf::from(dir).join(format!("ws_{ws_id}.db"))),
                            Some(&key),
                        )
                        .ok(),
                        _ => WorkspaceLocalCache::open(
                            ws_id,
                            WorkspaceCachePolicy::InMemoryOnly,
                            None,
                            None,
                        )
                        .ok(),
                    };
                    if let Some(ref c) = cache {
                        let _ = c.upsert_channels(&channels);
                        for card in &cards {
                            let _ = c.upsert_card(card);
                        }
                    }
                    self.local_cache = cache;
                }
                self.state.set_channels(channels);
                self.state.set_cards(cards);
                self.sync_active_workspace_profile_from_members();
                self.sync_profile_editor_from_active_workspace();
                self.gateway_gen = self.gateway_gen.wrapping_add(1);
                let mut tasks = vec![
                    gateway_task(self.client.clone(), self.gateway_gen),
                    self.fetch_missing_avatars(),
                ];
                if let Some(channel_id) = self.state.active_channel_id {
                    tasks.push(self.fetch_messages_task(channel_id));
                }
                if let Some(q) = self.initial_search_query.take() {
                    self.search.query = q;
                    self.search.sync_date_inputs_from_query();
                    self.right_view = RightView::Search;
                    tasks.push(self.run_search_task(false));
                } else if self.initial_open_palette {
                    self.initial_open_palette = false;
                    self.search.palette_open = true;
                } else if self.initial_open_filter_menu {
                    self.initial_open_filter_menu = false;
                    self.search.filter_menu_open = true;
                }
                return Task::batch(tasks);
            }
            Message::WorkspaceLoaded {
                channels,
                cards,
                members,
                presence,
            } => {
                self.save_active_channel_draft();
                self.save_active_thread_draft();
                self.last_error = None;
                self.channel_menu_open = false;
                self.confirm_delete_channel = None;
                self.workspace_members = members;
                self.member_presence = presence
                    .into_iter()
                    .filter(|p| p.status != PresenceState::Offline)
                    .map(|p| (p.user_id, p.status))
                    .collect();
                self.typing_users.clear();
                self.reactions_by_message.clear();
                self.center_view = CenterView::Channel;
                self.state.set_channels(channels);
                self.state.set_cards(cards);
                self.load_active_channel_draft();
                self.sync_active_workspace_profile_from_members();
                self.sync_profile_editor_from_active_workspace();
                self.gateway_gen = self.gateway_gen.wrapping_add(1);
                let mut tasks = vec![
                    gateway_task(self.client.clone(), self.gateway_gen),
                    self.fetch_missing_avatars(),
                ];
                if let Some(channel_id) = self.state.active_channel_id {
                    tasks.push(self.fetch_messages_task(channel_id));
                }
                if let Some(q) = self.initial_search_query.take() {
                    self.search.query = q;
                    self.search.sync_date_inputs_from_query();
                    self.right_view = RightView::Search;
                    tasks.push(self.run_search_task(false));
                } else if self.initial_open_palette {
                    self.initial_open_palette = false;
                    self.search.palette_open = true;
                } else if self.initial_open_filter_menu {
                    self.initial_open_filter_menu = false;
                    self.search.filter_menu_open = true;
                }
                return Task::batch(tasks);
            }
            Message::MembersLoaded(members) => {
                self.workspace_members = members;
                self.sync_active_workspace_profile_from_members();
                return self.fetch_missing_avatars();
            }
            Message::InviteHandleChanged(val) => {
                self.invite_handle_input = val;
            }
            Message::SubmitAddMember => {
                let handle = self
                    .invite_handle_input
                    .trim()
                    .trim_start_matches('@')
                    .to_string();
                let Some(ws_id) = self
                    .workspaces
                    .get(self.active_workspace_idx)
                    .and_then(|w| w.id)
                else {
                    return Task::none();
                };
                if handle.is_empty() {
                    return Task::none();
                }
                self.invite_handle_input.clear();
                let client = self.client.clone();
                return Task::perform(
                    async move {
                        client
                            .add_member_by_handle(ws_id, &handle)
                            .await
                            .map_err(|e| format!("Failed to add @{handle}: {e}"))
                    },
                    |res| cosmic::Action::App(Message::MemberAdded(res)),
                );
            }
            Message::MemberAdded(Ok(())) => {
                self.toast = Some("Member added to workspace.".into());
                if let Some(ws_id) = self
                    .workspaces
                    .get(self.active_workspace_idx)
                    .and_then(|w| w.id)
                {
                    let client = self.client.clone();
                    return Task::perform(
                        async move { client.list_members(ws_id).await.unwrap_or_default() },
                        |m| cosmic::Action::App(Message::MembersLoaded(m)),
                    );
                }
            }
            Message::MemberAdded(Err(err)) => {
                self.last_error = Some(err);
            }
            Message::OpenDm(target_handle) => {
                let Some(ws_id) = self
                    .workspaces
                    .get(self.active_workspace_idx)
                    .and_then(|w| w.id)
                else {
                    return Task::none();
                };
                let client = self.client.clone();
                return Task::perform(
                    async move {
                        client
                            .open_dm(ws_id, &target_handle)
                            .await
                            .map_err(|e| format!("Failed to open DM: {e}"))
                    },
                    |res| cosmic::Action::App(Message::DmOpened(res)),
                );
            }
            Message::DmOpened(Ok(ch)) => {
                let ch_id = ch.id;
                if !self.state.channels.iter().any(|c| c.id == ch_id) {
                    self.state.channels.push(ch);
                }
                self.switch_to_channel(ch_id);
                return self.fetch_messages_task(ch_id);
            }
            Message::DmOpened(Err(err)) => {
                self.last_error = Some(err);
            }
            Message::MessagesLoaded {
                channel_id,
                messages,
                reactions,
            } => {
                if let Some(ref cache) = self.local_cache {
                    let _ = cache.upsert_messages(&messages);
                }
                for m in &messages {
                    self.reactions_by_message.remove(&m.id);
                }
                for r in reactions {
                    self.reactions_by_message
                        .entry(r.message_id)
                        .or_default()
                        .push((r.emoji, r.count, r.reacted_by_me));
                }
                if let Some(first) = messages.first()
                    && self.open_demo_context_menu
                {
                    self.context_menu = Some((first.id, MenuAnchor::Button));
                    self.hovered_message_id = Some(first.id);
                }
                self.state.set_messages(channel_id, messages);
                let scroll_task = if self.state.active_channel_id == Some(channel_id) {
                    self.scroll_to_highlighted_message_task()
                } else {
                    Task::none()
                };
                if self.screenshot_path.is_some() && !self.screenshot_requested {
                    self.screenshot_requested = true;
                    return Task::batch(vec![
                        scroll_task,
                        Task::perform(
                            async {
                                tokio::time::sleep(Duration::from_millis(250)).await;
                            },
                            |()| cosmic::Action::App(Message::CaptureScreenshot),
                        ),
                    ]);
                }
                return scroll_task;
            }
            Message::ReactionsLoaded { reactions } => {
                let msg_ids: Vec<EntityId> =
                    self.state.active_messages().iter().map(|m| m.id).collect();
                for id in msg_ids {
                    self.reactions_by_message.remove(&id);
                }
                for r in reactions {
                    self.reactions_by_message
                        .entry(r.message_id)
                        .or_default()
                        .push((r.emoji, r.count, r.reacted_by_me));
                }
            }
            Message::ToggleChannelsSection => {
                self.channels_collapsed = !self.channels_collapsed;
            }
            Message::TogglePaymentsSection => {
                self.payments_collapsed = !self.payments_collapsed;
            }
            Message::ToggleCreateChannel => {
                if self.creating_channel {
                    return self.update(Message::CancelCreateChannel);
                }
                return self.update(Message::OpenCreateChannel);
            }
            Message::OpenCreateChannel => {
                self.sidebar_collapsed = false;
                self.channels_collapsed = false;
                self.creating_channel = true;
                self.creating_workspace = false;
                self.create_channel_error = None;
                return Task::batch(vec![
                    cosmic::iced::widget::operation::snap_to(
                        self.sidebar_scroll_id.clone(),
                        scrollable::RelativeOffset { x: 0.0, y: 0.0 },
                    ),
                    widget::text_input::focus(self.create_channel_input_id.clone()),
                ]);
            }
            Message::CancelCreateChannel => {
                self.creating_channel = false;
                self.new_channel_name.clear();
                self.create_channel_error = None;
            }
            Message::NewChannelNameChanged(name) => {
                self.new_channel_name = name;
                self.create_channel_error = None;
            }
            Message::SubmitCreateChannel => {
                let raw = self.new_channel_name.trim().to_lowercase();
                let slug: String = raw
                    .chars()
                    .map(|c| {
                        if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                            c
                        } else {
                            '-'
                        }
                    })
                    .collect();
                let slug = slug.trim_matches('-').to_string();
                let Some(ws_id) = self
                    .workspaces
                    .get(self.active_workspace_idx)
                    .and_then(|w| w.id)
                else {
                    return Task::none();
                };
                if slug.is_empty() {
                    self.create_channel_error = Some(CreateChannelError {
                        message: "Use Latin letters (a-z), digits (0-9), '-' or '_'.".into(),
                        existing_channel: None,
                    });
                    return widget::text_input::focus(self.create_channel_input_id.clone());
                }
                if let Some(existing) = self
                    .state
                    .channels
                    .iter()
                    .find(|c| c.name.eq_ignore_ascii_case(&slug))
                {
                    self.create_channel_error = Some(CreateChannelError {
                        message: format!("Channel #{} already exists.", existing.name),
                        existing_channel: Some((existing.id, existing.name.clone())),
                    });
                    return widget::text_input::focus(self.create_channel_input_id.clone());
                }
                self.create_channel_error = None;
                let client = self.client.clone();
                let slug_for_err = slug.clone();
                return Task::perform(
                    async move {
                        client
                            .create_channel(
                                ws_id,
                                CreateChannelRequest {
                                    name: slug,
                                    kind: ChannelKind::Text,
                                    encrypted: false,
                                },
                            )
                            .await
                            .map_err(|e| {
                                if e.is_conflict() {
                                    CreateChannelFailure::Duplicate(slug_for_err)
                                } else if e.is_forbidden() {
                                    CreateChannelFailure::Forbidden
                                } else {
                                    CreateChannelFailure::Other(
                                        "Couldn't create channel. Check your connection and try again."
                                            .into(),
                                    )
                                }
                            })
                    },
                    |res| cosmic::Action::App(Message::ChannelCreated(res)),
                );
            }
            Message::ChannelCreated(Ok(ch)) => {
                let ch_id = ch.id;
                self.creating_channel = false;
                self.new_channel_name.clear();
                self.create_channel_error = None;
                self.last_error = None;
                if let Some(ref cache) = self.local_cache {
                    let _ = cache.upsert_channels(std::slice::from_ref(&ch));
                }
                if let Some(existing) = self.state.channels.iter_mut().find(|c| c.id == ch_id) {
                    *existing = ch;
                } else {
                    self.state.channels.push(ch);
                }
                self.switch_to_channel(ch_id);
                return Task::batch(vec![
                    self.fetch_messages_task(ch_id),
                    self.scroll_sidebar_to_channel_task(ch_id),
                ]);
            }
            Message::ChannelCreated(Err(failure)) => {
                self.creating_channel = true;
                self.sidebar_collapsed = false;
                self.channels_collapsed = false;
                self.create_channel_error = Some(match failure {
                    CreateChannelFailure::Duplicate(slug) => {
                        let existing = self
                            .state
                            .channels
                            .iter()
                            .find(|c| c.name.eq_ignore_ascii_case(&slug))
                            .map(|c| (c.id, c.name.clone()));
                        CreateChannelError {
                            message: format!("Channel #{slug} already exists."),
                            existing_channel: existing,
                        }
                    }
                    CreateChannelFailure::Forbidden => CreateChannelError {
                        message: "You don't have permission to create channels here.".into(),
                        existing_channel: None,
                    },
                    CreateChannelFailure::Other(msg) => CreateChannelError {
                        message: msg,
                        existing_channel: None,
                    },
                });
                return widget::text_input::focus(self.create_channel_input_id.clone());
            }
            Message::ToggleCreateWorkspace => {
                self.creating_workspace = !self.creating_workspace;
                self.creating_channel = false;
                self.create_channel_error = None;
                self.new_workspace_name.clear();
                if self.creating_workspace {
                    self.sidebar_collapsed = false;
                    return widget::text_input::focus(self.create_workspace_input_id.clone());
                }
            }
            Message::NewWorkspaceNameChanged(name) => {
                self.new_workspace_name = name;
            }
            Message::SubmitCreateWorkspace => {
                let name = self.new_workspace_name.trim().to_string();
                if name.is_empty() {
                    self.creating_workspace = false;
                    return Task::none();
                }
                let slug: String = name
                    .to_lowercase()
                    .chars()
                    .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
                    .collect();
                let slug = slug.trim_matches('-').to_string();
                if slug.is_empty() {
                    self.creating_workspace = false;
                    return Task::none();
                }
                self.creating_workspace = false;
                self.new_workspace_name.clear();
                let client = self.client.clone();
                return Task::perform(
                    async move {
                        let ws = client
                            .create_workspace(CreateWorkspaceRequest { slug, name })
                            .await
                            .map_err(|e| e.to_string())?;
                        let _ = client
                            .create_channel(
                                ws.id,
                                CreateChannelRequest {
                                    name: "general".into(),
                                    kind: ChannelKind::Text,
                                    encrypted: false,
                                },
                            )
                            .await;
                        Ok(ws)
                    },
                    |res| cosmic::Action::App(Message::WorkspaceCreated(res)),
                );
            }
            Message::WorkspaceCreated(Ok(ws)) => {
                let idx = self.workspaces.len();
                let handle = self.state.username.clone();
                self.workspaces
                    .push(WorkspaceProfile::from_server_workspace(&ws, &handle, idx));
                self.active_workspace_idx = idx;
                return load_workspace_task(self.client.clone(), ws.id);
            }
            Message::WorkspaceCreated(Err(err)) => {
                self.last_error = Some(format!("Failed to create workspace: {err}"));
            }
            Message::SelectChannel(channel_id) => {
                self.highlighted_message_id = None;
                self.creating_channel = false;
                self.new_channel_name.clear();
                self.create_channel_error = None;
                if let Some(ch) = self.state.channels.iter().find(|c| c.id == channel_id)
                    && !ch.name.starts_with("dm:")
                {
                    if is_payments_channel(&ch.name) {
                        self.payments_collapsed = false;
                    } else {
                        self.channels_collapsed = false;
                    }
                }
                self.switch_to_channel(channel_id);
                if let Some(ref cache) = self.local_cache
                    && let Ok(cached) = cache.list_messages(channel_id, 100)
                    && !cached.is_empty()
                {
                    self.state.set_messages(channel_id, cached);
                }
                self.context_menu = None;
                self.toast = None;
                let mut tasks = vec![
                    self.fetch_messages_task(channel_id),
                    self.scroll_sidebar_to_channel_task(channel_id),
                ];
                if let Some(ws_id) = self
                    .workspaces
                    .get(self.active_workspace_idx)
                    .and_then(|w| w.id)
                {
                    let seq = self.state.active_messages().len() as u64;
                    if seq > 0 {
                        let client = self.client.clone();
                        tasks.push(Task::perform(
                            async move {
                                let _ = client.mark_channel_read(ws_id, channel_id, seq).await;
                            },
                            |()| cosmic::Action::App(Message::Noop),
                        ));
                    }
                }
                return Task::batch(tasks);
            }
            Message::OpenCardRoom {
                channel_id,
                entity_key,
                title,
            } => {
                self.save_active_thread_draft();
                if self.state.active_channel_id != Some(channel_id) {
                    self.save_active_channel_draft();
                    self.state.select_channel(channel_id);
                    self.load_active_channel_draft();
                }
                self.channel_menu_open = false;
                let draft_key = ThreadDraftKey::CardRoom(entity_key.clone());
                self.center_view = CenterView::Thread {
                    thread_id: None,
                    title,
                    entity_key: Some(entity_key),
                };
                self.load_thread_draft(&draft_key);
                self.context_menu = None;
                self.toast = None;
                return self.fetch_messages_task(channel_id);
            }
            Message::OpenMessageThread { thread_id, title } => {
                self.save_active_thread_draft();
                self.context_menu = None;
                self.channel_menu_open = false;
                self.center_view = CenterView::Thread {
                    thread_id: Some(thread_id),
                    title,
                    entity_key: None,
                };
                self.load_thread_draft(&ThreadDraftKey::Message(thread_id));
            }
            Message::SendThreadReply => {
                let body = self.thread_draft.trim().to_string();
                let CenterView::Thread {
                    thread_id: Some(tid),
                    ..
                } = &self.center_view
                else {
                    return Task::none();
                };
                let tid = *tid;
                let Some(ch) = self.state.active_channel() else {
                    return Task::none();
                };
                if body.is_empty() {
                    return Task::none();
                }
                let workspace_id = ch.workspace_id;
                let channel_id = ch.id;
                self.thread_draft.clear();
                self.thread_drafts.remove(&ThreadDraftKey::Message(tid));
                let local_id = EntityId::now();
                self.pending_messages.push(PendingMessage {
                    local_id,
                    workspace_id,
                    channel_id,
                    thread_id: Some(tid),
                    body: body.clone(),
                    status: PendingSendStatus::Sending,
                });
                return self.send_pending_message_task(
                    local_id,
                    workspace_id,
                    channel_id,
                    Some(tid),
                    body,
                );
            }
            Message::OpenPalette(initial) => {
                if self.show_login {
                    return Task::none();
                }
                self.channel_menu_open = false;
                self.search.filter_menu_open = false;
                self.context_menu = None;
                self.composer_popover = ComposerPopover::None;
                if self.search.palette_open
                    && initial.is_empty()
                    && self.search.palette_query.is_empty()
                {
                    self.search.palette_open = false;
                    self.search.palette_confirm_cmd = None;
                    return Task::none();
                }
                self.search.palette_open = true;
                self.search.palette_query = initial;
                self.search.palette_selected_idx = 0;
                self.search.palette_confirm_cmd = None;
                return widget::text_input::focus(self.search.palette_input_id.clone());
            }
            Message::ClosePalette => {
                self.search.palette_open = false;
                self.search.palette_confirm_cmd = None;
            }
            Message::PaletteQueryChanged(q) => {
                self.search.palette_query = q;
                self.search.palette_selected_idx = 0;
                self.search.palette_confirm_cmd = None;
            }
            Message::PaletteMoveSelection(delta) => {
                let (_, items) = self.palette_items_for_state();
                if !items.is_empty() {
                    let len = items.len() as isize;
                    self.search.palette_selected_idx =
                        ((self.search.palette_selected_idx as isize + delta).rem_euclid(len))
                            as usize;
                }
            }
            Message::PaletteActivateSelected => {
                if let Some(cmd) = self.search.palette_confirm_cmd.take() {
                    self.search.palette_open = false;
                    return self.execute_palette_command(cmd);
                }
                return self.activate_palette_index(self.search.palette_selected_idx);
            }
            Message::PaletteActivateIndex(idx) => {
                self.search.palette_selected_idx = idx;
                return self.activate_palette_index(idx);
            }
            Message::PaletteConfirmCommand => {
                if let Some(cmd) = self.search.palette_confirm_cmd.take() {
                    self.search.palette_open = false;
                    return self.execute_palette_command(cmd);
                }
            }
            Message::PaletteCancelConfirm => {
                self.search.palette_confirm_cmd = None;
            }
            Message::OpenSearchPanel(opt_query) => {
                if self.show_login {
                    return Task::none();
                }
                self.channel_menu_open = false;
                self.search.palette_open = false;
                self.search.filter_menu_open = false;
                if self.right_view != RightView::Search {
                    self.search.origin_channel_id = self.state.active_channel_id;
                    self.search.origin_highlighted_id = self.highlighted_message_id;
                }
                if let Some(q) = opt_query {
                    self.search.query = q;
                    self.search.sync_date_inputs_from_query();
                }
                self.right_view = RightView::Search;
                let focus_task = widget::text_input::focus(self.search.header_input_id.clone());
                if !self.search.query.trim().is_empty() {
                    return Task::batch(vec![focus_task, self.run_search_task(false)]);
                }
                return focus_task;
            }
            Message::CloseSearchPanel => {
                if self.right_view == RightView::Search {
                    self.search.saved_query = self.search.query.clone();
                    self.search.saved_selected_id = self
                        .search
                        .results
                        .get(self.search.selected_idx)
                        .map(|h| h.id);
                    self.right_view = RightView::Hidden;
                    self.search.filter_menu_open = false;
                    if let Some(orig_ch) = self.search.origin_channel_id.take() {
                        if self.state.active_channel_id != Some(orig_ch) {
                            self.switch_to_channel(orig_ch);
                            self.highlighted_message_id = self.search.origin_highlighted_id.take();
                            return self.fetch_messages_task(orig_ch);
                        }
                        self.highlighted_message_id = self.search.origin_highlighted_id.take();
                    }
                }
            }
            Message::ReopenSavedSearch => {
                if !self.search.saved_query.is_empty() {
                    let q = self.search.saved_query.clone();
                    self.search.origin_channel_id = self.state.active_channel_id;
                    self.search.origin_highlighted_id = self.highlighted_message_id;
                    self.search.query = q;
                    self.search.sync_date_inputs_from_query();
                    self.right_view = RightView::Search;
                    return self.run_search_task(false);
                }
            }
            Message::ToggleSearchFilterMenu => {
                self.search.filter_menu_open = !self.search.filter_menu_open;
                if self.search.filter_menu_open {
                    self.search.filter_menu_level = FilterMenuLevel::Root;
                    self.search.filter_menu_prefix.clear();
                    self.search.filter_menu_cursor = None;
                    return widget::text_input::focus(self.search.header_input_id.clone());
                }
            }
            Message::CloseSearchFilterMenu => {
                self.search.filter_menu_open = false;
                self.search.filter_menu_cursor = None;
            }
            Message::SearchFilterMenuNavigate(level) => {
                self.search.filter_menu_open = true;
                self.search.filter_menu_level = level;
                self.search.filter_menu_prefix.clear();
                self.search.filter_menu_cursor = None;
            }
            Message::SearchFilterMenuMove(delta) => {
                let apps = self.collect_known_apps();
                let opts = build_filter_menu_options(
                    &self.search,
                    &self.state.channels,
                    &self.workspace_members,
                    &apps,
                );
                if !opts.is_empty() {
                    let len = opts.len() as isize;
                    let next = match self.search.filter_menu_cursor {
                        None => {
                            if delta >= 0 {
                                0
                            } else {
                                (len - 1) as usize
                            }
                        }
                        Some(cur) => ((cur as isize + delta).rem_euclid(len)) as usize,
                    };
                    self.search.filter_menu_cursor = Some(next);
                }
            }
            Message::SearchFilterMenuActivate => {
                let apps = self.collect_known_apps();
                let opts = build_filter_menu_options(
                    &self.search,
                    &self.state.channels,
                    &self.workspace_members,
                    &apps,
                );
                if let Some(cur) = self.search.filter_menu_cursor
                    && let Some(opt) = opts.get(cur)
                {
                    return self.update(opt.message.clone());
                }
                return self.update(Message::SubmitSearch);
            }
            Message::OpenSettings => {
                self.save_active_thread_draft();
                self.channel_menu_open = false;
                self.center_view = CenterView::Settings;
                self.self_profile_menu_open = false;
                self.context_menu = None;
                self.sessions_loading = true;
                self.sync_profile_editor_from_active_workspace();
                let client = self.client.clone();
                return Task::perform(
                    async move { client.list_sessions().await.map_err(|e| e.to_string()) },
                    |res| cosmic::Action::App(Message::SessionsLoaded(res)),
                );
            }
            Message::ProfileDisplayNameChanged(val) => {
                self.profile_edit_display_name = val;
            }
            Message::ProfileNicknameChanged(val) => {
                self.profile_edit_nickname = val;
            }
            Message::PickAvatarFile => {
                let Some(ws_id) = self
                    .workspaces
                    .get(self.active_workspace_idx)
                    .and_then(|w| w.id)
                else {
                    self.last_error = Some("No active workspace selected.".into());
                    return Task::none();
                };
                let client = self.client.clone();
                return Task::perform(
                    async move {
                        let dialog = cosmic::dialog::file_chooser::open::Dialog::new();
                        let resp = dialog
                            .open_file()
                            .await
                            .map_err(|e| format!("Avatar picker cancelled: {e}"))?;
                        let path = resp
                            .url()
                            .to_file_path()
                            .map_err(|()| "Selected item is not a local file".to_string())?;
                        let bytes = tokio::fs::read(&path)
                            .await
                            .map_err(|e| format!("Failed to read image: {e}"))?;
                        if bytes.len() > 2 * 1024 * 1024 {
                            return Err("Avatar image exceeds 2 MB limit".to_string());
                        }
                        let filename = path
                            .file_name()
                            .and_then(|n| n.to_str())
                            .unwrap_or("avatar.png")
                            .to_string();
                        let mime = infer_mime_from_path(&path);
                        let att = client
                            .upload_attachment(ws_id, None, filename, mime, bytes.clone(), false)
                            .await
                            .map_err(|e| format!("Avatar upload failed: {e}"))?;
                        Ok((att.sha256, bytes))
                    },
                    |res| cosmic::Action::App(Message::AvatarUploaded(res)),
                );
            }
            Message::AvatarUploaded(Ok((sha256, bytes))) => {
                self.avatar_cache
                    .insert(sha256.clone(), widget::image::Handle::from_bytes(bytes));
                self.profile_edit_avatar_sha = Some(sha256);
                self.last_error = None;
                self.toast = Some("Avatar uploaded. Click Save profile to apply.".into());
            }
            Message::AvatarUploaded(Err(err)) => {
                if !err.contains("cancelled") {
                    self.last_error = Some(err);
                }
            }
            Message::ClearAvatar => {
                self.profile_edit_avatar_sha = None;
            }
            Message::SaveWorkspaceProfile => {
                let Some(ws_id) = self
                    .workspaces
                    .get(self.active_workspace_idx)
                    .and_then(|w| w.id)
                else {
                    self.last_error = Some("No active workspace selected.".into());
                    return Task::none();
                };
                self.profile_saving = true;
                self.last_error = None;
                let req = UpdateMemberProfileRequest {
                    display_name: Some(self.profile_edit_display_name.trim().to_string()),
                    nickname: Some(
                        self.profile_edit_nickname
                            .trim()
                            .trim_start_matches('@')
                            .to_lowercase(),
                    ),
                    avatar_blob_sha256: Some(
                        self.profile_edit_avatar_sha.clone().unwrap_or_default(),
                    ),
                };
                let client = self.client.clone();
                return Task::perform(
                    async move {
                        client
                            .update_my_workspace_profile(ws_id, req)
                            .await
                            .map_err(|e| format!("Failed to save workspace profile: {e}"))
                    },
                    |res| cosmic::Action::App(Message::WorkspaceProfileSaved(res)),
                );
            }
            Message::WorkspaceProfileSaved(Ok(member)) => {
                self.profile_saving = false;
                self.last_error = None;
                if let Some(existing) = self
                    .workspace_members
                    .iter_mut()
                    .find(|m| m.user_id == member.user_id)
                {
                    *existing = member;
                } else {
                    self.workspace_members.push(member);
                }
                self.sync_active_workspace_profile_from_members();
                self.sync_profile_editor_from_active_workspace();
                self.toast = Some("Workspace profile saved.".into());
                return self.fetch_missing_avatars();
            }
            Message::WorkspaceProfileSaved(Err(err)) => {
                self.profile_saving = false;
                self.last_error = Some(err);
            }
            Message::AvatarBlobLoaded { sha256, bytes } => {
                self.avatar_fetching.remove(&sha256);
                if !bytes.is_empty() {
                    self.avatar_cache
                        .insert(sha256, widget::image::Handle::from_bytes(bytes));
                }
            }
            Message::SessionsLoaded(Ok(sessions)) => {
                self.sessions_loading = false;
                self.active_sessions = sessions;
            }
            Message::SessionsLoaded(Err(err)) => {
                self.sessions_loading = false;
                self.last_error = Some(format!("Failed to load sessions: {err}"));
            }
            Message::RevokeSession(session_id) => {
                let client = self.client.clone();
                return Task::perform(
                    async move {
                        client
                            .revoke_session(session_id)
                            .await
                            .map_err(|e| e.to_string())?;
                        client.list_sessions().await.map_err(|e| e.to_string())
                    },
                    |res| cosmic::Action::App(Message::SessionsLoaded(res)),
                );
            }
            Message::RevokeOtherSessions => {
                let client = self.client.clone();
                return Task::perform(
                    async move {
                        let _ = client
                            .revoke_other_sessions()
                            .await
                            .map_err(|e| e.to_string())?;
                        client.list_sessions().await.map_err(|e| e.to_string())
                    },
                    |res| cosmic::Action::App(Message::SessionsLoaded(res)),
                );
            }
            Message::SetThemeMode(mode) => {
                self.theme_mode = mode;
                self.toast = Some(match mode {
                    ThemeMode::System => "Theme set to System".into(),
                    ThemeMode::Nyar => "Theme set to Nyar".into(),
                });
                return cosmic::command::set_theme(resolve_theme(mode, self.forced_dark));
            }
            Message::SetDensityMode(density) => {
                self.density_mode = density;
                self.toast = Some(match density {
                    DensityMode::Comfortable => "Density set to Comfortable".into(),
                    DensityMode::Compact => "Density set to Compact".into(),
                });
            }
            Message::SearchQueryChanged(q) => {
                self.search.query = q;
                self.search.sync_date_inputs_from_query();
                if let Some((key, prefix)) = detect_typed_filter_prefix(&self.search.query) {
                    self.search.filter_menu_open = true;
                    self.search.filter_menu_level = FilterMenuLevel::Values(key);
                    self.search.filter_menu_prefix = prefix;
                    self.search.filter_menu_cursor = None;
                } else if self.search.filter_menu_open {
                    self.search.filter_menu_level = FilterMenuLevel::Root;
                    self.search.filter_menu_prefix.clear();
                    self.search.filter_menu_cursor = None;
                }
                if self.right_view == RightView::Search && self.search.query.trim().is_empty() {
                    self.search.results.clear();
                    self.search.total = 0;
                    self.search.has_more = false;
                    self.search.submitted_query = None;
                    self.search.error = None;
                }
            }
            Message::SearchClearQuery => {
                self.search.query.clear();
                self.search.after_input.clear();
                self.search.before_input.clear();
                self.search.results.clear();
                self.search.total = 0;
                self.search.has_more = false;
                self.search.submitted_query = None;
                self.search.error = None;
                self.search.filter_menu_open = true;
                self.search.filter_menu_level = FilterMenuLevel::Root;
                self.search.filter_menu_prefix.clear();
                return widget::text_input::focus(self.search.header_input_id.clone());
            }
            Message::SearchClearFilters => {
                let parsed = ParsedSearchQuery::parse(&self.search.query);
                self.search.query = parsed.terms.join(" ");
                self.search.after_input.clear();
                self.search.before_input.clear();
                self.search.extra_filters_open = false;
                if self.right_view == RightView::Search && !self.search.query.trim().is_empty() {
                    return self.run_search_task(false);
                }
                self.search.results.clear();
                self.search.total = 0;
                self.search.has_more = false;
            }
            Message::ToggleSearchExtraFilters => {
                self.search.extra_filters_open = !self.search.extra_filters_open;
            }
            Message::SearchAfterDateChanged(val) => {
                self.search.after_input = val.clone();
                if val.trim().is_empty()
                    || chrono::NaiveDate::parse_from_str(val.trim(), "%Y-%m-%d").is_ok()
                {
                    let next_q = apply_filter_to_query(
                        &self.search.query,
                        "after",
                        (!val.trim().is_empty()).then_some(val.trim()),
                    );
                    self.search.query = next_q;
                    if self.right_view == RightView::Search {
                        return self.run_search_task(false);
                    }
                }
            }
            Message::SearchBeforeDateChanged(val) => {
                self.search.before_input = val.clone();
                if val.trim().is_empty()
                    || chrono::NaiveDate::parse_from_str(val.trim(), "%Y-%m-%d").is_ok()
                {
                    let next_q = apply_filter_to_query(
                        &self.search.query,
                        "before",
                        (!val.trim().is_empty()).then_some(val.trim()),
                    );
                    self.search.query = next_q;
                    if self.right_view == RightView::Search {
                        return self.run_search_task(false);
                    }
                }
            }
            Message::SearchSortChanged(sort) => {
                self.search.sort = sort;
                if self.right_view == RightView::Search && !self.search.query.trim().is_empty() {
                    return self.run_search_task(false);
                }
            }
            Message::SearchApplyFilter {
                key,
                value,
                from_dropdown,
            } => {
                let is_range = key == "last" && value.as_deref() == Some("range");
                let updated = apply_filter_to_query(&self.search.query, &key, value.as_deref());
                self.search.query = if from_dropdown && !is_range && !updated.is_empty() {
                    format!("{updated} ")
                } else {
                    updated
                };
                self.search.sync_date_inputs_from_query();
                if from_dropdown && !is_range {
                    self.search.filter_menu_open = true;
                    self.search.filter_menu_level = FilterMenuLevel::Root;
                    self.search.filter_menu_prefix.clear();
                    self.search.filter_menu_cursor = None;
                    return widget::text_input::focus(self.search.header_input_id.clone());
                }
                self.search.filter_menu_open = false;
                if self.right_view != RightView::Search {
                    self.search.origin_channel_id = self.state.active_channel_id;
                    self.search.origin_highlighted_id = self.highlighted_message_id;
                    self.right_view = RightView::Search;
                }
                return self.run_search_task(false);
            }
            Message::SubmitSearch => {
                self.search.filter_menu_open = false;
                self.search.palette_open = false;
                let q = self.search.query.trim().to_string();
                if q.is_empty() {
                    self.search.results.clear();
                    self.search.total = 0;
                    self.search.has_more = false;
                    self.search.submitted_query = None;
                    self.search.error = None;
                    self.search.loading = false;
                    return Task::none();
                }
                if self.right_view != RightView::Search {
                    self.search.origin_channel_id = self.state.active_channel_id;
                    self.search.origin_highlighted_id = self.highlighted_message_id;
                    self.right_view = RightView::Search;
                }
                return self.run_search_task(false);
            }
            Message::SearchLoadMore => {
                if self.search.has_more && !self.search.loading && !self.search.loading_more {
                    return self.run_search_task(true);
                }
            }
            Message::SearchResultsLoaded {
                query,
                sort,
                append,
                result,
                local_only,
            } => {
                if query != self.search.query.trim() || sort != self.search.sort {
                    return Task::none();
                }
                self.search.loading = false;
                self.search.loading_more = false;
                self.search.local_only_fallback = local_only;
                match result {
                    Ok(server_page) => {
                        let offset = if append { self.search.results.len() } else { 0 };
                        let local_page = self.local_cache.as_ref().and_then(|cache| {
                            let req = SearchRequest {
                                raw_query: query.clone(),
                                sort,
                                limit: SEARCH_PAGE_SIZE,
                                offset,
                                allowed_channel_ids: None,
                            };
                            cache.search_local(&req).ok()
                        });
                        let merged = if local_only {
                            server_page
                        } else {
                            merge_search_pages(
                                Some(server_page),
                                local_page,
                                sort,
                                SEARCH_PAGE_SIZE,
                                offset,
                            )
                        };
                        self.search.submitted_query = Some(query.clone());
                        self.search.saved_query = query;
                        self.search.error = None;
                        self.search.total = merged.total;
                        self.search.has_more = merged.has_more;
                        if append {
                            for h in merged.hits {
                                if !self
                                    .search
                                    .results
                                    .iter()
                                    .any(|e| e.kind == h.kind && e.id == h.id)
                                {
                                    self.search.results.push(h);
                                }
                            }
                        } else {
                            self.search.results = merged.hits;
                            self.search.selected_idx = self
                                .search
                                .saved_selected_id
                                .and_then(|sid| {
                                    self.search.results.iter().position(|h| h.id == sid)
                                })
                                .unwrap_or(0);
                        }
                    }
                    Err(err) => {
                        // Offline / server unavailable fallback: try local encrypted SQLCipher FTS5 cache.
                        if !local_only
                            && let Some(ref cache) = self.local_cache
                            && let Ok(local_page) = cache.search_local(&SearchRequest {
                                raw_query: query.clone(),
                                sort,
                                limit: SEARCH_PAGE_SIZE,
                                offset: 0,
                                allowed_channel_ids: None,
                            })
                        {
                            self.search.submitted_query = Some(query.clone());
                            self.search.saved_query = query;
                            self.search.results = local_page.hits;
                            self.search.total = local_page.total;
                            self.search.has_more = local_page.has_more;
                            self.search.selected_idx = 0;
                            self.search.error = None;
                            self.search.local_only_fallback = true;
                            return Task::none();
                        }
                        self.search.submitted_query = Some(query);
                        self.search.results.clear();
                        self.search.total = 0;
                        self.search.has_more = false;
                        self.search.error = Some(err);
                    }
                }
            }
            Message::SearchSelectHit(idx) => {
                if idx < self.search.results.len() {
                    self.search.selected_idx = idx;
                    let hit = self.search.results[idx].clone();
                    self.search.saved_selected_id = Some(hit.id);
                    if hit.kind == SearchHitKind::Message {
                        return self.preview_message_hit(hit.channel_id, hit.id);
                    }
                }
            }
            Message::SearchMoveSelection(delta) => {
                if !self.search.results.is_empty() {
                    let len = self.search.results.len() as isize;
                    let next =
                        ((self.search.selected_idx as isize + delta).rem_euclid(len)) as usize;
                    return self.update(Message::SearchSelectHit(next));
                }
            }
            Message::SearchOpenHit(idx) => {
                if let Some(hit) = self.search.results.get(idx).cloned() {
                    self.search.saved_query = self.search.query.clone();
                    self.search.saved_selected_id = Some(hit.id);
                    self.search.origin_channel_id = None;
                    self.search.origin_highlighted_id = None;
                    self.right_view = RightView::Hidden;
                    if hit.kind == SearchHitKind::Card
                        && let Some(entity_key) = hit.entity_key
                    {
                        return self.update(Message::OpenCardRoom {
                            channel_id: hit.channel_id,
                            entity_key,
                            title: hit.snippet,
                        });
                    }
                    return self.update(Message::JumpToMessage {
                        channel_id: hit.channel_id,
                        message_id: hit.id,
                    });
                }
            }
            Message::SearchOpenSelected => {
                return self.update(Message::SearchOpenHit(self.search.selected_idx));
            }
            Message::KeyShortcut(sc) => match sc {
                KeyShortcut::Palette => return self.update(Message::OpenPalette(String::new())),
                KeyShortcut::ToggleSidebar => return self.update(Message::ToggleSidebar),
                KeyShortcut::FindAll => return self.update(Message::OpenSearchPanel(None)),
                KeyShortcut::FindInChannel => {
                    let q = self
                        .state
                        .active_channel()
                        .map(|c| format!("in:{} ", c.name));
                    return self.update(Message::OpenSearchPanel(q));
                }
                KeyShortcut::Escape => {
                    if self.confirm_delete_channel.is_some() {
                        return self.update(Message::CancelDeleteChannel);
                    }
                    if self.search.palette_open {
                        if self.search.palette_confirm_cmd.is_some() {
                            return self.update(Message::PaletteCancelConfirm);
                        }
                        return self.update(Message::ClosePalette);
                    }
                    if self.creating_channel {
                        return self.update(Message::CancelCreateChannel);
                    }
                    if self.creating_workspace {
                        self.creating_workspace = false;
                        self.new_workspace_name.clear();
                        return Task::none();
                    }
                    if self.search.filter_menu_open {
                        if self.search.filter_menu_level != FilterMenuLevel::Root {
                            return self
                                .update(Message::SearchFilterMenuNavigate(FilterMenuLevel::Root));
                        }
                        return self.update(Message::CloseSearchFilterMenu);
                    }
                    if self.right_view == RightView::Search {
                        return self.update(Message::CloseSearchPanel);
                    }
                    if self.right_view != RightView::Hidden && self.should_overlay_right_panel() {
                        return self.update(Message::CloseRightPanel);
                    }
                }
                KeyShortcut::ArrowDown => {
                    if self.search.palette_open {
                        return self.update(Message::PaletteMoveSelection(1));
                    }
                    if self.search.filter_menu_open {
                        return self.update(Message::SearchFilterMenuMove(1));
                    }
                    if self.right_view == RightView::Search {
                        return self.update(Message::SearchMoveSelection(1));
                    }
                }
                KeyShortcut::ArrowUp => {
                    if self.search.palette_open {
                        return self.update(Message::PaletteMoveSelection(-1));
                    }
                    if self.search.filter_menu_open {
                        return self.update(Message::SearchFilterMenuMove(-1));
                    }
                    if self.right_view == RightView::Search {
                        return self.update(Message::SearchMoveSelection(-1));
                    }
                }
                KeyShortcut::Enter => {
                    if self.search.filter_menu_open && self.search.filter_menu_cursor.is_some() {
                        return self.update(Message::SearchFilterMenuActivate);
                    }
                }
            },
            Message::JumpToMessage {
                channel_id,
                message_id,
            } => {
                self.switch_to_channel(channel_id);
                self.highlighted_message_id = Some(message_id);
                if let Some(ref cache) = self.local_cache
                    && let Ok(cached) = cache.list_messages(channel_id, 100)
                    && !cached.is_empty()
                {
                    self.state.set_messages(channel_id, cached);
                }
                self.context_menu = None;
                self.toast = None;
                let scroll_task = self.scroll_to_highlighted_message_task();
                return Task::batch(vec![
                    scroll_task,
                    self.fetch_messages_around_task(channel_id, message_id),
                ]);
            }
            Message::BackToChannel => {
                self.save_active_thread_draft();
                self.center_view = CenterView::Channel;
            }
            Message::OpenProfile(username) => {
                self.right_view = RightView::Profile(username);
            }
            Message::BackToMembers => {
                self.right_view = RightView::Members;
            }
            Message::ToggleMembersPanel => {
                self.right_view = match self.right_view {
                    RightView::Members => RightView::Hidden,
                    _ => RightView::Members,
                };
            }
            Message::CloseRightPanel => {
                self.right_view = RightView::Hidden;
            }
            Message::SelectWorkspace(idx) => {
                if idx < self.workspaces.len() {
                    self.active_workspace_idx = idx;
                    self.self_profile_menu_open = false;
                    self.context_menu = None;
                    self.toast = None;
                    self.search.reset_for_workspace_switch();
                    if self.right_view == RightView::Search {
                        self.right_view = RightView::Hidden;
                    }
                    if let Some(ws_id) = self.workspaces[idx].id {
                        return load_workspace_task(self.client.clone(), ws_id);
                    }
                }
            }
            Message::SelectRailTab(tab) => {
                self.active_rail_tab = tab;
                self.self_profile_menu_open = false;
                self.toast = None;
            }
            Message::ToggleSelfProfileMenu => {
                self.self_profile_menu_open = !self.self_profile_menu_open;
                if self.self_profile_menu_open {
                    self.context_menu = None;
                    self.composer_popover = ComposerPopover::None;
                }
            }
            Message::CloseSelfProfileMenu => {
                self.self_profile_menu_open = false;
            }
            Message::SetPresence(status) => {
                let mut ws_id_to_sync = None;
                if let Some(ws) = self.workspaces.get_mut(self.active_workspace_idx) {
                    ws.presence = status;
                    ws_id_to_sync = ws.id;
                    self.toast = Some(format!("Presence in {} set to {}", ws.name, status.label()));
                }
                self.self_profile_menu_open = false;
                if let Some(ws_id) = ws_id_to_sync {
                    let client = self.client.clone();
                    let proto_status = status.to_protocol();
                    return Task::perform(
                        async move {
                            let _ = client.update_presence(ws_id, proto_status).await;
                        },
                        |()| cosmic::Action::App(Message::Noop),
                    );
                }
            }
            Message::WindowFocusChanged(focused) => {
                self.window_focused = focused;
            }
            Message::TypingCleanupTick => {
                self.typing_users
                    .retain(|_, (_, seen)| seen.elapsed() < Duration::from_secs(5));
            }
            Message::ResizeSidebar(width) => {
                self.sidebar_width = width.clamp(SIDEBAR_MIN_WIDTH, SIDEBAR_MAX_WIDTH);
            }
            Message::ToggleSidebar => {
                self.sidebar_collapsed = !self.sidebar_collapsed;
            }
            Message::WindowResized(width) => {
                if width > 0.0 {
                    self.window_width = width;
                }
            }
            Message::ToggleVoice => {
                self.in_voice = !self.in_voice;
            }
            Message::DraftAction(action) => {
                let is_edit = action.is_edit();
                self.draft_content.perform(action);
                let text = self.draft_text();
                if text.starts_with('/') || active_mention_query(&text).is_some() {
                    self.composer_popover = ComposerPopover::None;
                }
                if is_edit
                    && !text.trim().is_empty()
                    && let (Some(ws_id), Some(ch_id)) = (
                        self.workspaces
                            .get(self.active_workspace_idx)
                            .and_then(|w| w.id),
                        self.state.active_channel_id,
                    )
                {
                    let should_send = match self.last_typing_sent {
                        Some((last_ch, last_at)) if last_ch == ch_id => {
                            last_at.elapsed() >= Duration::from_secs(3)
                        }
                        _ => true,
                    };
                    if should_send {
                        self.last_typing_sent = Some((ch_id, Instant::now()));
                        let client = self.client.clone();
                        return Task::perform(
                            async move {
                                let _ = client.send_typing(ws_id, ch_id).await;
                            },
                            |()| cosmic::Action::App(Message::Noop),
                        );
                    }
                }
            }
            Message::ThreadDraftChanged(value) => {
                self.thread_draft = value;
            }
            Message::HoverMessage(id) => {
                self.hovered_message_id = id;
            }
            Message::OpenMessageMenu { id, anchor } => {
                self.composer_popover = ComposerPopover::None;
                self.context_menu = match (self.context_menu, anchor) {
                    (Some((cur, MenuAnchor::Button)), MenuAnchor::Button) if cur == id => None,
                    _ => Some((id, anchor)),
                };
            }
            Message::CloseMessageMenu => {
                self.context_menu = None;
            }
            Message::AddReaction { message_id, emoji } => {
                let list = self.reactions_by_message.entry(message_id).or_default();
                if let Some(pos) = list.iter().position(|(e, _, _)| *e == emoji) {
                    let (_, count, reacted_by_me) = &mut list[pos];
                    if *reacted_by_me {
                        *count = count.saturating_sub(1);
                        *reacted_by_me = false;
                        if *count == 0 {
                            list.remove(pos);
                        }
                    } else {
                        *count += 1;
                        *reacted_by_me = true;
                    }
                } else {
                    list.push((emoji.clone(), 1, true));
                }
                self.context_menu = None;
                if let Some(ch) = self.state.active_channel() {
                    let ws_id = ch.workspace_id;
                    let ch_id = ch.id;
                    let client = self.client.clone();
                    return Task::perform(
                        async move {
                            let _ = client
                                .toggle_reaction(ws_id, ch_id, message_id, emoji)
                                .await;
                            client
                                .list_channel_reactions(ws_id, ch_id)
                                .await
                                .unwrap_or_default()
                        },
                        |reactions| cosmic::Action::App(Message::ReactionsLoaded { reactions }),
                    );
                }
            }
            Message::CopyMessageText(text) => {
                self.context_menu = None;
                self.toast = Some("Copied message to clipboard.".into());
                return cosmic::iced::clipboard::write(text);
            }
            Message::StartEditMessage { id, body } => {
                self.context_menu = None;
                self.editing_message_id = Some(id);
                self.draft_content = text_editor::Content::with_text(&body);
            }
            Message::CancelEditMessage => {
                self.editing_message_id = None;
                self.draft_content = text_editor::Content::new();
            }
            Message::DeleteMessage(msg_id) => {
                self.context_menu = None;
                let Some(ch) = self.state.active_channel() else {
                    return Task::none();
                };
                let ws_id = ch.workspace_id;
                let ch_id = ch.id;
                let client = self.client.clone();
                return Task::perform(
                    async move {
                        client
                            .delete_message(ws_id, ch_id, msg_id)
                            .await
                            .map_err(|e| humanize_client_error(&e))
                    },
                    |res| cosmic::Action::App(Message::SendFinished(res)),
                );
            }
            Message::ToggleChannelMenu => {
                self.channel_menu_open = !self.channel_menu_open;
                if self.channel_menu_open {
                    self.context_menu = None;
                    self.composer_popover = ComposerPopover::None;
                    self.self_profile_menu_open = false;
                }
            }
            Message::CloseChannelMenu => {
                self.channel_menu_open = false;
            }
            Message::RequestDeleteActiveChannel => {
                self.channel_menu_open = false;
                if let Some(ch) = self.state.active_channel() {
                    self.confirm_delete_channel = Some(DeleteChannelTarget {
                        workspace_id: ch.workspace_id,
                        channel_id: ch.id,
                        channel_name: ch.name.clone(),
                    });
                }
            }
            Message::CancelDeleteChannel => {
                self.confirm_delete_channel = None;
            }
            Message::ConfirmDeleteChannel => {
                let Some(target) = self.confirm_delete_channel.take() else {
                    return Task::none();
                };
                let client = self.client.clone();
                let workspace_id = target.workspace_id;
                let channel_id = target.channel_id;
                let channel_name = target.channel_name;
                return Task::perform(
                    async move {
                        client
                            .delete_channel(workspace_id, channel_id)
                            .await
                            .map_err(|e| humanize_client_error(&e))
                    },
                    move |result| {
                        cosmic::Action::App(Message::ChannelDeleted {
                            workspace_id,
                            channel_id,
                            channel_name: channel_name.clone(),
                            result,
                        })
                    },
                );
            }
            Message::ChannelDeleted {
                workspace_id,
                channel_id,
                channel_name,
                result,
            } => match result {
                Ok(()) => {
                    self.last_error = None;
                    let was_active = self.state.active_channel_id == Some(channel_id);
                    self.channel_drafts.remove(&channel_id);
                    self.pending_messages.retain(|p| p.channel_id != channel_id);
                    self.state
                        .apply_gateway_event(GatewayEvent::ChannelDeleted {
                            workspace_id,
                            channel_id,
                        });
                    self.toast = Some(format!("Deleted #{channel_name}."));
                    if was_active {
                        self.center_view = CenterView::Channel;
                        self.load_active_channel_draft();
                        if let Some(next_id) = self.state.active_channel_id {
                            return self.fetch_messages_task(next_id);
                        }
                    }
                }
                Err(err) => {
                    self.last_error = Some(format!("Failed to delete #{channel_name}: {err}"));
                }
            },
            Message::InsertDraftSnippet(snippet) => {
                self.composer_popover = ComposerPopover::None;
                let mut text = self.draft_text();
                if snippet.starts_with('/') {
                    text = format!("{snippet} ");
                } else if snippet.starts_with('@')
                    && let Some(query) = active_mention_query(&text)
                {
                    let strip_len = query.len() + 1;
                    text.truncate(text.len().saturating_sub(strip_len));
                    text.push_str(&snippet);
                    text.push(' ');
                } else {
                    if !text.is_empty() && !text.ends_with(' ') && !text.ends_with('\n') {
                        text.push(' ');
                    }
                    text.push_str(&snippet);
                }
                self.draft_content = text_editor::Content::with_text(&text);
            }
            Message::ToggleComposerPopover(kind) => {
                self.composer_popover = if self.composer_popover == kind {
                    ComposerPopover::None
                } else {
                    kind
                };
            }
            Message::CloseComposerPopover => {
                self.composer_popover = ComposerPopover::None;
            }
            Message::PickAttachmentFile => {
                self.composer_popover = ComposerPopover::None;
                let Some(ws_id) = self
                    .workspaces
                    .get(self.active_workspace_idx)
                    .and_then(|w| w.id)
                else {
                    return Task::none();
                };
                let client = self.client.clone();
                let active_channel_id = self.state.active_channel_id;
                return Task::perform(
                    async move {
                        let dialog = cosmic::dialog::file_chooser::open::Dialog::new();
                        let resp = dialog
                            .open_file()
                            .await
                            .map_err(|e| format!("File chooser cancelled: {e}"))?;
                        let url = resp.url();
                        let path = url
                            .to_file_path()
                            .map_err(|()| "Selected item is not a local file".to_string())?;
                        let name = path
                            .file_name()
                            .and_then(|n| n.to_str())
                            .unwrap_or("attachment")
                            .to_string();
                        let mime = infer_mime_from_path(&path);
                        let bytes = tokio::fs::read(&path)
                            .await
                            .map_err(|e| format!("Failed to read file: {e}"))?;
                        if bytes.len() > 10 * 1024 * 1024 {
                            return Err("File exceeds 10 MB limit".to_string());
                        }
                        let att = client
                            .upload_attachment(
                                ws_id,
                                active_channel_id,
                                name.clone(),
                                mime,
                                bytes,
                                false,
                            )
                            .await
                            .map_err(|e| format!("Upload failed: {e}"))?;
                        Ok((name, att.sha256))
                    },
                    |res| cosmic::Action::App(Message::AttachmentUploaded(res)),
                );
            }
            Message::AttachmentUploaded(Ok((name, sha256))) => {
                self.attachments.push((name, Some(sha256)));
            }
            Message::AttachmentUploaded(Err(err)) => {
                self.last_error = Some(err);
            }
            Message::RemoveAttachment(idx) => {
                if idx < self.attachments.len() {
                    self.attachments.remove(idx);
                }
            }
            Message::ExecuteCardAction {
                workspace_id,
                entity_key,
                action_id,
                label,
                expected_version,
            } => {
                self.context_menu = None;
                self.last_error = None;
                let client = self.client.clone();
                let label_for_cb = label.clone();
                return Task::perform(
                    async move {
                        client
                            .execute_card_action(
                                workspace_id,
                                &entity_key,
                                ExecuteCardActionRequest {
                                    action_id,
                                    expected_version,
                                    execution_id: Some(EntityId::now().to_string()),
                                },
                            )
                            .await
                            .map(|_| ())
                            .map_err(|e| humanize_client_error(&e))
                    },
                    move |result| {
                        cosmic::Action::App(Message::CardActionFinished {
                            label: label_for_cb.clone(),
                            result,
                        })
                    },
                );
            }
            Message::CardActionFinished { label, result } => match result {
                Ok(()) => {
                    self.last_error = None;
                    self.toast = Some(format!("Action executed: {label}"));
                }
                Err(err) => {
                    self.last_error = Some(format!("Action \"{label}\" failed: {err}"));
                }
            },
            Message::SendMessage => {
                self.highlighted_message_id = None;
                let mut body = self.draft_text().trim().to_string();
                let Some(channel) = self.state.active_channel() else {
                    return Task::none();
                };
                let workspace_id = channel.workspace_id;
                let channel_id = channel.id;
                if !self.attachments.is_empty() {
                    let attach_lines: Vec<String> = self
                        .attachments
                        .iter()
                        .map(|(name, sha)| match sha {
                            Some(digest) => {
                                format!("📎 [{name}](/v1/workspaces/{workspace_id}/blobs/{digest})")
                            }
                            None => format!("📎 {name}"),
                        })
                        .collect();
                    if !body.is_empty() {
                        body.push('\n');
                    }
                    body.push_str(&attach_lines.join("\n"));
                }
                if body.is_empty() {
                    return Task::none();
                }
                let editing_id = self.editing_message_id.take();
                self.draft_content = text_editor::Content::new();
                self.attachments.clear();
                self.channel_drafts.remove(&channel_id);

                if let Some(msg_id) = editing_id {
                    let client = self.client.clone();
                    let body_for_req = body.clone();
                    return Task::perform(
                        async move {
                            client
                                .edit_message(
                                    workspace_id,
                                    channel_id,
                                    msg_id,
                                    EditMessageRequest {
                                        content: MessageContent::plaintext(body_for_req),
                                    },
                                )
                                .await
                                .map(|_| ())
                                .map_err(|e| humanize_client_error(&e))
                        },
                        move |result| {
                            cosmic::Action::App(Message::EditMessageFinished {
                                channel_id,
                                message_id: msg_id,
                                body: body.clone(),
                                result,
                            })
                        },
                    );
                }

                let local_id = EntityId::now();
                self.pending_messages.push(PendingMessage {
                    local_id,
                    workspace_id,
                    channel_id,
                    thread_id: None,
                    body: body.clone(),
                    status: PendingSendStatus::Sending,
                });
                return self.send_pending_message_task(
                    local_id,
                    workspace_id,
                    channel_id,
                    None,
                    body,
                );
            }
            Message::MessageSendFinished { local_id, result } => match result {
                Ok(msg) => {
                    self.pending_messages.retain(|p| p.local_id != local_id);
                    self.last_error = None;
                    if let Some(ref cache) = self.local_cache {
                        let _ = cache.upsert_message(&msg);
                    }
                    self.state
                        .apply_gateway_event(GatewayEvent::MessageCreated { message: msg });
                }
                Err(err) => {
                    if let Some(pending) = self
                        .pending_messages
                        .iter_mut()
                        .find(|p| p.local_id == local_id)
                    {
                        pending.status = PendingSendStatus::Failed(err);
                    }
                }
            },
            Message::EditMessageFinished {
                channel_id,
                message_id,
                body,
                result,
            } => match result {
                Ok(()) => {
                    self.last_error = None;
                }
                Err(err) => {
                    self.last_error = Some(format!("Failed to save edit: {err}"));
                    if self.state.active_channel_id == Some(channel_id) {
                        if self.draft_text().trim().is_empty() {
                            self.editing_message_id = Some(message_id);
                            self.draft_content = text_editor::Content::with_text(&body);
                        }
                    } else {
                        self.channel_drafts
                            .entry(channel_id)
                            .or_insert_with(|| ChannelDraft {
                                text: body,
                                attachments: Vec::new(),
                                editing_message_id: Some(message_id),
                            });
                    }
                }
            },
            Message::RetryPendingMessage(local_id) => {
                if let Some(pending) = self
                    .pending_messages
                    .iter_mut()
                    .find(|p| p.local_id == local_id)
                {
                    pending.status = PendingSendStatus::Sending;
                    let workspace_id = pending.workspace_id;
                    let channel_id = pending.channel_id;
                    let thread_id = pending.thread_id;
                    let body = pending.body.clone();
                    return self.send_pending_message_task(
                        local_id,
                        workspace_id,
                        channel_id,
                        thread_id,
                        body,
                    );
                }
            }
            Message::RestorePendingToDraft(local_id) => {
                if let Some(pos) = self
                    .pending_messages
                    .iter()
                    .position(|p| p.local_id == local_id)
                {
                    let pending = self.pending_messages.remove(pos);
                    if let Some(tid) = pending.thread_id {
                        let is_active_thread = matches!(
                            self.center_view,
                            CenterView::Thread { thread_id: Some(cur), .. } if cur == tid
                        );
                        if is_active_thread {
                            if self.thread_draft.trim().is_empty() {
                                self.thread_draft = pending.body;
                            } else {
                                self.thread_draft.push(' ');
                                self.thread_draft.push_str(&pending.body);
                            }
                        } else {
                            self.thread_drafts
                                .insert(ThreadDraftKey::Message(tid), pending.body);
                        }
                    } else if self.state.active_channel_id == Some(pending.channel_id) {
                        let cur = self.draft_text();
                        let next = if cur.trim().is_empty() {
                            pending.body
                        } else {
                            format!("{cur}\n{}", pending.body)
                        };
                        self.draft_content = text_editor::Content::with_text(&next);
                    } else {
                        let entry = self.channel_drafts.entry(pending.channel_id).or_default();
                        if entry.text.trim().is_empty() {
                            entry.text = pending.body;
                        } else {
                            entry.text.push('\n');
                            entry.text.push_str(&pending.body);
                        }
                    }
                }
            }
            Message::DismissPendingMessage(local_id) => {
                self.pending_messages.retain(|p| p.local_id != local_id);
            }
            Message::SendFinished(Err(err)) | Message::Error(err) => {
                self.last_error = Some(err);
            }
            Message::Noop => {}
            Message::SendFinished(Ok(())) => {
                self.last_error = None;
            }
            Message::Gateway(gen_id, update) => {
                if gen_id != self.gateway_gen {
                    return Task::none();
                }
                match update {
                    GatewayUpdate::Connected { .. } => {
                        self.state.connection = ConnectionState::Connected;
                        self.last_error = None;
                    }
                    GatewayUpdate::Disconnected(reason) => {
                        self.state.connection = ConnectionState::Disconnected(reason);
                    }
                    GatewayUpdate::Event(event) => {
                        let refresh_reactions = match &event {
                            GatewayEvent::ReactionToggled {
                                workspace_id,
                                channel_id,
                                ..
                            } if self.state.active_channel_id == Some(*channel_id) => {
                                Some((*workspace_id, *channel_id))
                            }
                            _ => None,
                        };
                        let active_ws_id = self
                            .workspaces
                            .get(self.active_workspace_idx)
                            .and_then(|w| w.id);
                        if let Some(ref cache) = self.local_cache {
                            match &event {
                                GatewayEvent::MessageCreated { message }
                                | GatewayEvent::MessageUpdated { message } => {
                                    let _ = cache.upsert_message(message);
                                }
                                GatewayEvent::CardUpserted { card, .. } => {
                                    let _ = cache.upsert_card(card);
                                }
                                GatewayEvent::ChannelCreated { channel }
                                    if active_ws_id == Some(channel.workspace_id) =>
                                {
                                    let _ = cache.upsert_channels(std::slice::from_ref(channel));
                                }
                                GatewayEvent::ChannelCreated { .. }
                                | GatewayEvent::CardActionExecuted { .. }
                                | GatewayEvent::ReactionToggled { .. }
                                | GatewayEvent::MessageDeleted { .. }
                                | GatewayEvent::ChannelDeleted { .. }
                                | GatewayEvent::MemberProfileUpdated { .. }
                                | GatewayEvent::TypingStarted { .. }
                                | GatewayEvent::PresenceChanged { .. } => {}
                            }
                        }
                        if let GatewayEvent::PresenceChanged {
                            workspace_id,
                            user_id,
                            status,
                            ..
                        } = &event
                            && active_ws_id == Some(*workspace_id)
                        {
                            if *status == PresenceState::Offline {
                                self.member_presence.remove(user_id);
                            } else {
                                self.member_presence.insert(*user_id, *status);
                            }
                        }
                        if let GatewayEvent::TypingStarted {
                            workspace_id,
                            channel_id,
                            user_id,
                            handle,
                        } = &event
                            && active_ws_id == Some(*workspace_id)
                            && handle != &self.state.username
                        {
                            self.typing_users
                                .insert((*channel_id, *user_id), (handle.clone(), Instant::now()));
                        }
                        if let GatewayEvent::MessageCreated { message } = &event {
                            if let ActorRef::User { id, .. } = &message.author {
                                self.typing_users.remove(&(message.channel_id, *id));
                            }
                            let is_self = match &message.author {
                                ActorRef::User { handle, .. } => handle == &self.state.username,
                                _ => false,
                            };
                            let is_dnd = self
                                .workspaces
                                .get(self.active_workspace_idx)
                                .is_some_and(|w| w.presence == crate::message::PresenceStatus::Dnd);
                            let in_other_channel =
                                self.state.active_channel_id != Some(message.channel_id);
                            if !is_self && !is_dnd && (!self.window_focused || in_other_channel) {
                                let ch_label = self
                                    .state
                                    .channels
                                    .iter()
                                    .find(|c| c.id == message.channel_id)
                                    .map(|c| format!("#{}", c.name))
                                    .unwrap_or_else(|| "nyar".to_string());
                                let author_label = match &message.author {
                                    ActorRef::User { handle, .. } => format!("@{handle}"),
                                    ActorRef::App { name, .. } => name.clone(),
                                };
                                let summary = format!("{ch_label} · {author_label}");
                                let preview: String = match &message.content {
                                    MessageContent::Plaintext { body } => {
                                        body.chars().take(140).collect()
                                    }
                                    _ => "Encrypted message".to_string(),
                                };
                                spawn_desktop_notification(summary, preview);
                            }
                        }
                        let mut avatar_fetch_task = Task::none();
                        if let GatewayEvent::MemberProfileUpdated {
                            workspace_id,
                            ref member,
                        } = event
                            && active_ws_id == Some(workspace_id)
                        {
                            if let Some(existing) = self
                                .workspace_members
                                .iter_mut()
                                .find(|m| m.user_id == member.user_id)
                            {
                                *existing = member.clone();
                            } else {
                                self.workspace_members.push(member.clone());
                            }
                            self.sync_active_workspace_profile_from_members();
                            avatar_fetch_task = self.fetch_missing_avatars();
                        }
                        let deleted_channel_was_active = matches!(
                            &event,
                            GatewayEvent::ChannelDeleted { channel_id, .. }
                                if self.state.active_channel_id == Some(*channel_id)
                        );
                        if let GatewayEvent::ChannelDeleted { channel_id, .. } = &event {
                            self.channel_drafts.remove(channel_id);
                            self.pending_messages
                                .retain(|p| p.channel_id != *channel_id);
                        }
                        let should_apply_to_state = match &event {
                            GatewayEvent::ChannelCreated { channel } => {
                                active_ws_id.is_none() || active_ws_id == Some(channel.workspace_id)
                            }
                            _ => true,
                        };
                        if should_apply_to_state {
                            self.state.apply_gateway_event(event);
                        }
                        if deleted_channel_was_active {
                            self.center_view = CenterView::Channel;
                            self.load_active_channel_draft();
                        }
                        if let Some((ws_id, ch_id)) = refresh_reactions {
                            let client = self.client.clone();
                            return Task::batch(vec![
                                avatar_fetch_task,
                                Task::perform(
                                    async move {
                                        client
                                            .list_channel_reactions(ws_id, ch_id)
                                            .await
                                            .unwrap_or_default()
                                    },
                                    |reactions| {
                                        cosmic::Action::App(Message::ReactionsLoaded { reactions })
                                    },
                                ),
                            ]);
                        }
                        return avatar_fetch_task;
                    }
                    GatewayUpdate::ResyncRequired { reason, .. } => {
                        self.last_error = Some(format!("Resync required: {reason}"));
                    }
                }
            }
            Message::CaptureScreenshot => {
                if let Some(id) = self.core.main_window_id() {
                    return window::screenshot(id)
                        .map(|shot| cosmic::Action::App(Message::ScreenshotCaptured(shot)));
                }
            }
            Message::ScreenshotCaptured(shot) => {
                if let Some(path) = &self.screenshot_path
                    && let Err(err) = save_screenshot_png(path, &shot)
                {
                    eprintln!("failed to save screenshot: {err}");
                }
                return cosmic::iced::exit();
            }
        }
        Task::none()
    }

    fn subscription(&self) -> Subscription<Self::Message> {
        let events_sub = cosmic::iced::event::listen_with(|event, _status, _id| {
            match event {
                cosmic::iced::Event::Window(window::Event::Resized(size)) => {
                    return Some(Message::WindowResized(size.width));
                }
                cosmic::iced::Event::Window(window::Event::Focused) => {
                    return Some(Message::WindowFocusChanged(true));
                }
                cosmic::iced::Event::Window(window::Event::Unfocused) => {
                    return Some(Message::WindowFocusChanged(false));
                }
                _ => {}
            }
            let cosmic::iced::Event::Keyboard(keyboard::Event::KeyPressed {
                key, modifiers, ..
            }) = event
            else {
                return None;
            };

            if modifiers.command() {
                if matches!(key, keyboard::Key::Character(ref c) if c.eq_ignore_ascii_case("k")) {
                    return Some(Message::KeyShortcut(KeyShortcut::Palette));
                }
                if matches!(key, keyboard::Key::Character(ref c) if c.eq_ignore_ascii_case("b")) {
                    return Some(Message::KeyShortcut(KeyShortcut::ToggleSidebar));
                }
                if matches!(key, keyboard::Key::Character(ref c) if c.eq_ignore_ascii_case("f")) {
                    return Some(Message::KeyShortcut(if modifiers.shift() {
                        KeyShortcut::FindAll
                    } else {
                        KeyShortcut::FindInChannel
                    }));
                }
            }

            match key {
                keyboard::Key::Named(keyboard::key::Named::Escape) => {
                    Some(Message::KeyShortcut(KeyShortcut::Escape))
                }
                keyboard::Key::Named(keyboard::key::Named::ArrowDown) => {
                    Some(Message::KeyShortcut(KeyShortcut::ArrowDown))
                }
                keyboard::Key::Named(keyboard::key::Named::ArrowUp) => {
                    Some(Message::KeyShortcut(KeyShortcut::ArrowUp))
                }
                keyboard::Key::Named(keyboard::key::Named::Enter) => {
                    Some(Message::KeyShortcut(KeyShortcut::Enter))
                }
                _ => None,
            }
        });

        if self.typing_users.is_empty() {
            events_sub
        } else {
            Subscription::batch(vec![
                events_sub,
                cosmic::iced::time::every(Duration::from_secs(1))
                    .map(|_| Message::TypingCleanupTick),
            ])
        }
    }

    fn view(&self) -> Element<'_, Self::Message> {
        if self.show_login {
            return view_login_screen(&self.login_form);
        }

        let active_ws = self
            .workspaces
            .get(self.active_workspace_idx)
            .unwrap_or(&self.workspaces[0]);
        let rail = view_workspace_rail(
            &self.workspaces,
            self.active_workspace_idx,
            self.active_rail_tab,
            self.self_profile_menu_open,
            &self.state.connection,
            &self.avatar_cache,
        );
        let center = self.view_center();
        let right_as_overlay = self.should_overlay_right_panel();
        let known_apps = self.collect_known_apps();
        let right_panel = if self.right_view == RightView::Search {
            Some(view_search_right_panel(
                &self.search,
                &self.state.channels,
                &self.workspace_members,
                &known_apps,
                right_as_overlay,
            ))
        } else {
            view_right_panel(
                &self.right_view,
                &self.workspace_members,
                &self.member_presence,
                &self.invite_handle_input,
                &self.avatar_cache,
                right_as_overlay,
            )
        };

        let mut panes = vec![rail, v_hairline()];
        if !self.sidebar_collapsed {
            let eff_sidebar_w = self.effective_sidebar_width();
            let sidebar = view_sidebar(
                &self.state,
                active_ws,
                &self.center_view,
                SidebarOptions {
                    width: eff_sidebar_w,
                    scroll_id: &self.sidebar_scroll_id,
                    channels_collapsed: self.channels_collapsed,
                    payments_collapsed: self.payments_collapsed,
                    creating_channel: self.creating_channel,
                    new_channel_name: &self.new_channel_name,
                    create_channel_input_id: &self.create_channel_input_id,
                    create_channel_error: self.create_channel_error.as_ref(),
                    creating_workspace: self.creating_workspace,
                    new_workspace_name: &self.new_workspace_name,
                    create_workspace_input_id: &self.create_workspace_input_id,
                    is_live_server: !self.workspace_members.is_empty(),
                },
            );
            let resize_handle = sidebar_resize_handle(eff_sidebar_w, Message::ResizeSidebar);
            panes.push(sidebar);
            panes.push(resize_handle);
        }
        panes.push(center);

        let mut overlay_right: Option<Element<'_, Self::Message>> = None;
        if let Some(right) = right_panel {
            if right_as_overlay {
                overlay_right = Some(right);
            } else {
                panes.push(v_hairline());
                panes.push(right);
            }
        }

        let mut root: Element<'_, Self::Message> = widget::column::with_children(vec![
            h_hairline(),
            widget::row::with_children(panes)
                .height(Length::Fill)
                .width(Length::Fill)
                .into(),
        ])
        .height(Length::Fill)
        .width(Length::Fill)
        .into();

        if let Some(drawer) = overlay_right {
            let backdrop = widget::button::custom(
                widget::container(widget::space::horizontal())
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .style(
                        |_theme: &cosmic::Theme| cosmic::iced::widget::container::Style {
                            background: Some(Background::Color(alpha(Color::BLACK, 0.38))),
                            ..Default::default()
                        },
                    ),
            )
            .width(Length::Fill)
            .height(Length::Fill)
            .padding(0)
            .class(flat_hover_button_class(0.0))
            .on_press(Message::CloseRightPanel);

            let aligned_drawer = widget::container(drawer)
                .width(Length::Fill)
                .height(Length::Fill)
                .align_x(Alignment::End);

            root = cosmic::iced::widget::stack![root, backdrop, aligned_drawer]
                .width(Length::Fill)
                .height(Length::Fill)
                .into();
        }

        if self.search.palette_open {
            let (mode, items) = self.palette_items_for_state();
            let modal = view_palette_modal(&self.search, mode, items);
            root = cosmic::iced::widget::stack![root, modal]
                .width(Length::Fill)
                .height(Length::Fill)
                .into();
        }

        if let Some(ref target) = self.confirm_delete_channel {
            let modal = self.view_delete_channel_modal(target);
            cosmic::iced::widget::stack![root, modal]
                .width(Length::Fill)
                .height(Length::Fill)
                .into()
        } else {
            root
        }
    }
}

impl App {
    fn scroll_sidebar_to_channel_task(&self, target_id: EntityId) -> Task<Message> {
        let mut ordered_ids: Vec<EntityId> = Vec::with_capacity(self.state.channels.len());
        let mut payments_ids: Vec<EntityId> = Vec::new();
        let mut dm_ids: Vec<EntityId> = Vec::new();
        for ch in &self.state.channels {
            if ch.name.starts_with("dm:") {
                dm_ids.push(ch.id);
            } else if is_payments_channel(&ch.name) {
                if !self.payments_collapsed {
                    payments_ids.push(ch.id);
                }
            } else if !self.channels_collapsed {
                ordered_ids.push(ch.id);
            }
        }
        ordered_ids.extend(payments_ids);
        ordered_ids.extend(dm_ids);
        let Some(pos) = ordered_ids.iter().position(|id| *id == target_id) else {
            return Task::none();
        };
        let y = if ordered_ids.len() <= 1 {
            0.0
        } else {
            (pos as f32 / (ordered_ids.len() - 1) as f32).clamp(0.0, 1.0)
        };
        cosmic::iced::widget::operation::snap_to(
            self.sidebar_scroll_id.clone(),
            scrollable::RelativeOffset { x: 0.0, y },
        )
    }

    fn scroll_to_highlighted_message_task(&mut self) -> Task<Message> {
        let Some(target_id) = self.highlighted_message_id else {
            return Task::none();
        };
        let all_msgs = self.state.active_messages();
        if let Some(found) = all_msgs.iter().find(|m| m.id == target_id)
            && let Some(parent_id) = found.thread_id
        {
            let title = all_msgs
                .iter()
                .find(|m| m.id == parent_id)
                .and_then(|p| p.content.as_plaintext())
                .unwrap_or("Thread discussion")
                .to_string();
            self.center_view = CenterView::Thread {
                thread_id: Some(parent_id),
                title,
                entity_key: None,
            };
            self.load_thread_draft(&ThreadDraftKey::Message(parent_id));
            return Task::none();
        }
        let top_level: Vec<_> = all_msgs.iter().filter(|m| m.thread_id.is_none()).collect();
        let Some(pos) = top_level.iter().position(|m| m.id == target_id) else {
            return Task::none();
        };
        let y = if top_level.len() <= 1 {
            0.0
        } else {
            (pos as f32 / (top_level.len() - 1) as f32).clamp(0.0, 1.0)
        };
        cosmic::iced::widget::operation::snap_to(
            self.message_list_scroll_id.clone(),
            scrollable::RelativeOffset { x: 0.0, y },
        )
    }

    fn effective_sidebar_width(&self) -> f32 {
        if self.sidebar_collapsed {
            0.0
        } else {
            let max_for_window = (self.window_width - RAIL_WIDTH - 440.0).max(SIDEBAR_MIN_WIDTH);
            self.sidebar_width
                .clamp(SIDEBAR_MIN_WIDTH, max_for_window.min(SIDEBAR_MAX_WIDTH))
        }
    }

    fn should_overlay_right_panel(&self) -> bool {
        let panel_w = if self.right_view == RightView::Search {
            SEARCH_PANEL_WIDTH
        } else {
            RIGHT_PANEL_WIDTH
        };
        let docked_center =
            self.window_width - RAIL_WIDTH - self.effective_sidebar_width() - panel_w;
        docked_center < MIN_CENTER_DOCKED_WIDTH
    }

    fn collect_known_apps(&self) -> Vec<(String, Option<String>)> {
        let mut seen: HashSet<String> = HashSet::new();
        let mut apps: Vec<(String, Option<String>)> = Vec::new();
        for msg in self.state.active_messages() {
            if let ActorRef::App { name, category, .. } = &msg.author
                && seen.insert(name.to_ascii_lowercase())
            {
                apps.push((name.clone(), category.clone()));
            }
        }
        for entry in self.state.all_cards() {
            let (app_name, cat) = nyar_core::infer_card_app(&entry.card.entity_key);
            if seen.insert(app_name.to_ascii_lowercase()) {
                apps.push((app_name.to_string(), cat.map(ToString::to_string)));
            }
        }
        apps
    }

    fn palette_items_for_state(
        &self,
    ) -> (nyar_ui_core::PaletteMode, Vec<nyar_ui_core::PaletteItem>) {
        let members: Vec<(String, String)> = self
            .workspace_members
            .iter()
            .map(|m| (m.effective_handle().to_string(), m.display_name.clone()))
            .collect();
        let apps = self.collect_known_apps();
        let card_entries = self.state.all_cards();
        let cards: Vec<&nyar_core::LiveCard> = card_entries.iter().map(|e| &e.card).collect();
        let ctx = PaletteContext {
            channels: &self.state.channels,
            active_channel_name: self.state.active_channel().map(|c| c.name.as_str()),
            members: &members,
            apps: &apps,
            cards: &cards,
            can_delete_active_channel: self.state.channels.len() > 1,
        };
        build_palette_items(&self.search.palette_query, &ctx)
    }

    fn activate_palette_index(&mut self, idx: usize) -> Task<Message> {
        let (_, items) = self.palette_items_for_state();
        let Some(item) = items.get(idx).cloned() else {
            return Task::none();
        };
        match item.action {
            PaletteAction::Channel { id, .. } => {
                self.search.palette_open = false;
                self.update(Message::SelectChannel(id))
            }
            PaletteAction::Person { handle } => {
                self.search.palette_open = false;
                self.update(Message::OpenProfile(handle))
            }
            PaletteAction::App { name } => {
                self.search.palette_open = false;
                self.update(Message::OpenSearchPanel(Some(format!("app:{name}"))))
            }
            PaletteAction::LiveCard {
                channel_id,
                entity_key,
                title,
            } => {
                self.search.palette_open = false;
                self.update(Message::OpenCardRoom {
                    channel_id,
                    entity_key,
                    title,
                })
            }
            PaletteAction::BrowseCommands => {
                self.search.palette_query = "> ".into();
                self.search.palette_selected_idx = 0;
                widget::text_input::focus(self.search.palette_input_id.clone())
            }
            PaletteAction::SearchHistory { query } => {
                self.search.palette_open = false;
                self.update(Message::OpenSearchPanel(Some(query)))
            }
            PaletteAction::Command {
                id,
                requires_confirm,
            } => {
                if requires_confirm {
                    self.search.palette_confirm_cmd = Some(id);
                    return Task::none();
                }
                self.search.palette_open = false;
                self.execute_palette_command(id)
            }
        }
    }

    fn execute_palette_command(&mut self, cmd: CommandId) -> Task<Message> {
        match cmd {
            CommandId::SearchActiveChannel => {
                let q = self
                    .state
                    .active_channel()
                    .map(|c| format!("in:{} ", c.name))
                    .unwrap_or_default();
                self.update(Message::OpenSearchPanel(Some(q)))
            }
            CommandId::SearchAllMessages => {
                self.update(Message::OpenSearchPanel(Some(String::new())))
            }
            CommandId::SearchLiveCards => {
                self.update(Message::OpenSearchPanel(Some("type:card".into())))
            }
            CommandId::SearchCiUpdates => {
                self.update(Message::OpenSearchPanel(Some("category:ci last:1y".into())))
            }
            CommandId::ToggleSidebar => self.update(Message::ToggleSidebar),
            CommandId::ToggleMembers => self.update(Message::ToggleMembersPanel),
            CommandId::CreateChannel => self.update(Message::OpenCreateChannel),
            CommandId::OpenSettings => self.update(Message::OpenSettings),
            CommandId::DeleteActiveChannel => self.update(Message::RequestDeleteActiveChannel),
        }
    }

    fn run_search_task(&mut self, append: bool) -> Task<Message> {
        let q = self.search.query.trim().to_string();
        if q.is_empty() {
            return Task::none();
        }
        let parsed = ParsedSearchQuery::parse(&q);
        if let Err(err) = parsed.filters.date_bounds(chrono::Utc::now().date_naive()) {
            self.search.loading = false;
            self.search.loading_more = false;
            self.search.results.clear();
            self.search.total = 0;
            self.search.has_more = false;
            self.search.error = Some(err.to_string());
            return Task::none();
        }
        let Some(ws_id) = self
            .workspaces
            .get(self.active_workspace_idx)
            .and_then(|w| w.id)
        else {
            return Task::none();
        };
        let sort = self.search.sort;
        let offset = if append { self.search.results.len() } else { 0 };
        if append {
            self.search.loading_more = true;
        } else {
            self.search.loading = true;
            self.search.error = None;
            self.search.local_only_fallback = false;
        }
        let client = self.client.clone();
        let query_for_cb = q.clone();
        let fallback_ch_id = self
            .state
            .active_channel_id
            .or_else(|| self.state.channels.first().map(|c| c.id));
        Task::perform(
            async move {
                let mut page = client
                    .search(ws_id, &q, sort, SEARCH_PAGE_SIZE, offset)
                    .await
                    .map_err(|e| humanize_client_error(&e))?;
                if offset == 0
                    && let Ok(files) = client.search_attachments(ws_id, &q, 10).await
                {
                    for att in files {
                        let Some(ch_id) = att.channel_id.or(fallback_ch_id) else {
                            continue;
                        };
                        let kb = att.size_bytes.div_ceil(1024).max(1);
                        page.hits.push(nyar_core::SearchHit {
                            id: att.id,
                            kind: nyar_core::SearchHitKind::Message,
                            workspace_id: att.workspace_id,
                            channel_id: ch_id,
                            channel_name: "files".to_string(),
                            author_name: att.uploader_key,
                            author_is_app: false,
                            app_category: None,
                            entity_key: None,
                            snippet: format!("📎 {} ({kb} KB)", att.filename),
                            created_at: att.created_at,
                            from_local_cache: false,
                        });
                        page.total += 1;
                    }
                }
                Ok(page)
            },
            move |result| {
                cosmic::Action::App(Message::SearchResultsLoaded {
                    query: query_for_cb.clone(),
                    sort,
                    append,
                    result,
                    local_only: false,
                })
            },
        )
    }

    fn preview_message_hit(&mut self, channel_id: EntityId, message_id: EntityId) -> Task<Message> {
        if self.state.active_channel_id != Some(channel_id) {
            self.switch_to_channel(channel_id);
        }
        self.highlighted_message_id = Some(message_id);
        if self
            .state
            .active_messages()
            .iter()
            .any(|m| m.id == message_id)
        {
            return self.scroll_to_highlighted_message_task();
        }
        self.fetch_messages_around_task(channel_id, message_id)
    }

    fn fetch_messages_around_task(
        &self,
        channel_id: EntityId,
        around_message_id: EntityId,
    ) -> Task<Message> {
        let Some(ws_id) = self
            .workspaces
            .get(self.active_workspace_idx)
            .and_then(|w| w.id)
        else {
            return Task::none();
        };
        let client = self.client.clone();
        Task::perform(
            async move {
                let messages = client
                    .list_messages_around(ws_id, channel_id, around_message_id, 60)
                    .await
                    .map_err(|e| humanize_client_error(&e))?;
                let reactions = client
                    .list_channel_reactions(ws_id, channel_id)
                    .await
                    .unwrap_or_default();
                Ok::<_, String>((messages, reactions))
            },
            move |res| match res {
                Ok((messages, reactions)) => cosmic::Action::App(Message::MessagesLoaded {
                    channel_id,
                    messages,
                    reactions,
                }),
                Err(err) => cosmic::Action::App(Message::Error(err)),
            },
        )
    }

    fn effective_center_width(&self) -> f32 {
        let right_w = if self.right_view != RightView::Hidden && !self.should_overlay_right_panel()
        {
            if self.right_view == RightView::Search {
                SEARCH_PANEL_WIDTH
            } else {
                RIGHT_PANEL_WIDTH
            }
        } else {
            0.0
        };
        (self.window_width - RAIL_WIDTH - self.effective_sidebar_width() - right_w).max(320.0)
    }
    fn draft_text(&self) -> String {
        let mut s = self.draft_content.text();
        if s.ends_with('\n') {
            s.pop();
        }
        s
    }

    fn save_active_channel_draft(&mut self) {
        let Some(channel_id) = self.state.active_channel_id else {
            return;
        };
        let text = self.draft_text();
        if text.is_empty() && self.attachments.is_empty() && self.editing_message_id.is_none() {
            self.channel_drafts.remove(&channel_id);
        } else {
            self.channel_drafts.insert(
                channel_id,
                ChannelDraft {
                    text,
                    attachments: self.attachments.clone(),
                    editing_message_id: self.editing_message_id,
                },
            );
        }
    }

    fn load_active_channel_draft(&mut self) {
        let draft = self
            .state
            .active_channel_id
            .and_then(|id| self.channel_drafts.get(&id))
            .cloned()
            .unwrap_or_default();
        self.draft_content = text_editor::Content::with_text(&draft.text);
        self.attachments = draft.attachments;
        self.editing_message_id = draft.editing_message_id;
        self.composer_popover = ComposerPopover::None;
    }

    fn switch_to_channel(&mut self, channel_id: EntityId) {
        self.save_active_thread_draft();
        self.channel_menu_open = false;
        if self.state.active_channel_id != Some(channel_id) {
            self.save_active_channel_draft();
            self.state.select_channel(channel_id);
            self.load_active_channel_draft();
        }
        self.center_view = CenterView::Channel;
    }

    fn active_thread_draft_key(&self) -> Option<ThreadDraftKey> {
        match &self.center_view {
            CenterView::Thread {
                thread_id: Some(tid),
                ..
            } => Some(ThreadDraftKey::Message(*tid)),
            CenterView::Thread {
                thread_id: None,
                entity_key: Some(key),
                ..
            } => Some(ThreadDraftKey::CardRoom(key.clone())),
            _ => None,
        }
    }

    fn save_active_thread_draft(&mut self) {
        let Some(key) = self.active_thread_draft_key() else {
            return;
        };
        if self.thread_draft.is_empty() {
            self.thread_drafts.remove(&key);
        } else {
            self.thread_drafts.insert(key, self.thread_draft.clone());
        }
    }

    fn load_thread_draft(&mut self, key: &ThreadDraftKey) {
        self.thread_draft = self.thread_drafts.get(key).cloned().unwrap_or_default();
    }

    fn send_pending_message_task(
        &self,
        local_id: EntityId,
        workspace_id: EntityId,
        channel_id: EntityId,
        thread_id: Option<EntityId>,
        body: String,
    ) -> Task<Message> {
        let client = self.client.clone();
        let author = self.state.username.clone();
        Task::perform(
            async move {
                client
                    .send_message(
                        workspace_id,
                        channel_id,
                        SendMessageRequest {
                            author: ActorRef::ephemeral_user(author),
                            content: MessageContent::plaintext(body),
                            thread_id,
                            client_nonce: Some(local_id.to_string()),
                        },
                    )
                    .await
                    .map_err(|e| humanize_client_error(&e))
            },
            move |result| cosmic::Action::App(Message::MessageSendFinished { local_id, result }),
        )
    }

    fn view_pending_message_row<'a>(&self, pending: &'a PendingMessage) -> Element<'a, Message> {
        let is_failed = matches!(pending.status, PendingSendStatus::Failed(_));
        let status_el: Element<'a, Message> = match &pending.status {
            PendingSendStatus::Sending => muted_caption("Sending…"),
            PendingSendStatus::Failed(_) => tone_pill("Failed to send", Tone::Danger),
        };

        let header = widget::row::with_children(vec![
            widget::text::body(self.state.username.clone())
                .size(14)
                .into(),
            status_el,
        ])
        .spacing(8)
        .align_y(Alignment::Center);

        let mut col = widget::column::with_capacity(4)
            .spacing(6)
            .push(header)
            .push(widget::text::body(pending.body.clone()).size(15));

        if let PendingSendStatus::Failed(reason) = &pending.status {
            col = col.push(colored_caption(reason, to_color(TOKENS.danger)));
            let actions = widget::row::with_children(vec![
                nyar_button(
                    "Retry",
                    BtnKind::Primary,
                    Message::RetryPendingMessage(pending.local_id),
                ),
                nyar_button(
                    "Edit",
                    BtnKind::Subtle,
                    Message::RestorePendingToDraft(pending.local_id),
                ),
                nyar_button(
                    "Discard",
                    BtnKind::Subtle,
                    Message::DismissPendingMessage(pending.local_id),
                ),
            ])
            .spacing(8)
            .align_y(Alignment::Center);
            col = col.push(actions);
        }

        let card = widget::container(col)
            .width(Length::Fill)
            .padding([10, 14])
            .style(move |theme: &cosmic::Theme| {
                let mut style = elevated_box(theme, TOKENS.radius_md);
                if is_failed {
                    let danger = to_color(TOKENS.danger);
                    style.background = Some(Background::Color(alpha(danger, 0.08)));
                    style.border.color = alpha(danger, 0.45);
                }
                style
            });

        widget::container(card)
            .width(Length::Fill)
            .padding([4, 22])
            .into()
    }

    fn view_delete_channel_modal<'a>(
        &self,
        target: &'a DeleteChannelTarget,
    ) -> Element<'a, Message> {
        let ch_name = &target.channel_name;
        let dialog_content = widget::column::with_children(vec![
            widget::text::title4(format!("Delete #{ch_name}?")).into(),
            muted_caption(&format!(
                "This will permanently delete #{ch_name} and all its messages. This action cannot be undone."
            )),
            widget::row::with_children(vec![
                widget::space::horizontal().into(),
                nyar_button("Cancel", BtnKind::Subtle, Message::CancelDeleteChannel),
                nyar_button(
                    &format!("Delete #{ch_name}"),
                    BtnKind::Danger,
                    Message::ConfirmDeleteChannel,
                ),
            ])
            .spacing(10)
            .align_y(Alignment::Center)
            .into(),
        ])
        .spacing(14);

        let card = widget::container(dialog_content)
            .width(Length::Fixed(420.0))
            .padding(20)
            .style(|theme: &cosmic::Theme| {
                let ct = theme.cosmic();
                cosmic::iced::widget::container::Style {
                    background: Some(Background::Color(Color::from(
                        ct.secondary_container_color(),
                    ))),
                    border: cosmic::iced::Border {
                        color: Color::from(ct.bg_divider()),
                        width: 1.0,
                        radius: TOKENS.radius_lg.into(),
                    },
                    shadow: cosmic::iced::Shadow {
                        color: alpha(Color::BLACK, 0.45),
                        offset: cosmic::iced::Vector::new(0.0, 10.0),
                        blur_radius: 28.0,
                    },
                    ..Default::default()
                }
            });

        let backdrop = widget::button::custom(
            widget::container(widget::space::horizontal())
                .width(Length::Fill)
                .height(Length::Fill)
                .style(
                    |_theme: &cosmic::Theme| cosmic::iced::widget::container::Style {
                        background: Some(Background::Color(alpha(Color::BLACK, 0.55))),
                        ..Default::default()
                    },
                ),
        )
        .width(Length::Fill)
        .height(Length::Fill)
        .padding(0)
        .class(flat_hover_button_class(0.0))
        .on_press(Message::CancelDeleteChannel);

        let centered = widget::container(card)
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center);

        cosmic::iced::widget::stack![backdrop, centered]
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    }

    fn fetch_messages_task(&self, channel_id: EntityId) -> Task<Message> {
        let Some(workspace_id) = self
            .state
            .channels
            .iter()
            .find(|c| c.id == channel_id)
            .map(|c| c.workspace_id)
        else {
            return Task::none();
        };
        let client = self.client.clone();
        Task::perform(
            async move {
                let messages = client
                    .list_messages(workspace_id, channel_id, 100)
                    .await
                    .map_err(|e| humanize_client_error(&e))?;
                let reactions = client
                    .list_channel_reactions(workspace_id, channel_id)
                    .await
                    .unwrap_or_default();
                Ok::<_, String>((channel_id, messages, reactions))
            },
            |res| match res {
                Ok((channel_id, messages, reactions)) => {
                    cosmic::Action::App(Message::MessagesLoaded {
                        channel_id,
                        messages,
                        reactions,
                    })
                }
                Err(err) => cosmic::Action::App(Message::Error(err)),
            },
        )
    }

    fn view_center(&self) -> Element<'_, Message> {
        let inner = match &self.center_view {
            CenterView::Channel => self.view_channel_center(),
            CenterView::Settings => self.view_settings_center(),
            CenterView::Thread {
                thread_id,
                title,
                entity_key,
            } => self.view_thread_center(*thread_id, title, entity_key.as_deref()),
        };

        widget::container(inner)
            .width(Length::Fill)
            .height(Length::Fill)
            .padding([18, 0])
            .style(
                |theme: &cosmic::Theme| cosmic::iced::widget::container::Style {
                    background: Some(Background::Color(Color::from(
                        theme.cosmic().primary_container_color(),
                    ))),
                    ..Default::default()
                },
            )
            .into()
    }

    fn view_channel_center(&self) -> Element<'_, Message> {
        let ch_name = self
            .state
            .active_channel()
            .map(|c| c.name.as_str())
            .unwrap_or("general");

        let members_active = self.right_view == RightView::Members;
        let members_icon = widget::svg(widget::svg::Handle::from_memory(SVG_USERS))
            .width(Length::Fixed(18.0))
            .height(Length::Fixed(18.0))
            .class(cosmic::theme::Svg::Custom(std::rc::Rc::new(move |theme| {
                let ct = theme.cosmic();
                let color = if members_active {
                    Color::from(ct.accent_color())
                } else {
                    alpha(Color::from(ct.on_bg_color()), 0.80)
                };
                cosmic::iced::widget::svg::Style { color: Some(color) }
            })));
        let member_count_label = self.workspace_members.len().to_string();
        let members_btn = widget::button::custom(
            widget::container(
                widget::row::with_children(vec![
                    members_icon.into(),
                    widget::text::body(member_count_label).size(14).into(),
                ])
                .spacing(6)
                .align_y(Alignment::Center),
            )
            .padding([6, 10])
            .style(move |theme: &cosmic::Theme| {
                let ct = theme.cosmic();
                if members_active {
                    let accent = Color::from(ct.accent_color());
                    cosmic::iced::widget::container::Style {
                        background: Some(Background::Color(alpha(accent, 0.15))),
                        text_color: Some(accent),
                        border: cosmic::iced::Border {
                            radius: TOKENS.radius_sm.into(),
                            ..cosmic::iced::Border::default()
                        },
                        ..Default::default()
                    }
                } else {
                    cosmic::iced::widget::container::Style {
                        text_color: Some(alpha(Color::from(ct.on_bg_color()), 0.78)),
                        ..Default::default()
                    }
                }
            }),
        )
        .padding(0)
        .class(flat_hover_button_class(TOKENS.radius_sm))
        .on_press(Message::ToggleMembersPanel);

        let sidebar_collapsed = self.sidebar_collapsed;
        let sidebar_icon = widget::svg(widget::svg::Handle::from_memory(SVG_SIDEBAR))
            .width(Length::Fixed(16.0))
            .height(Length::Fixed(16.0))
            .class(cosmic::theme::Svg::Custom(std::rc::Rc::new(move |theme| {
                let ct = theme.cosmic();
                let color = if sidebar_collapsed {
                    Color::from(ct.accent_color())
                } else {
                    alpha(Color::from(ct.on_bg_color()), 0.78)
                };
                cosmic::iced::widget::svg::Style { color: Some(color) }
            })));
        let sidebar_toggle_btn =
            widget::button::custom(widget::container(sidebar_icon).padding([6, 8]).style(
                move |theme: &cosmic::Theme| {
                    let ct = theme.cosmic();
                    if sidebar_collapsed {
                        let accent = Color::from(ct.accent_color());
                        cosmic::iced::widget::container::Style {
                            background: Some(Background::Color(alpha(accent, 0.15))),
                            border: cosmic::iced::Border {
                                radius: TOKENS.radius_sm.into(),
                                ..cosmic::iced::Border::default()
                            },
                            ..Default::default()
                        }
                    } else {
                        cosmic::iced::widget::container::Style::default()
                    }
                },
            ))
            .padding(0)
            .class(flat_hover_button_class(TOKENS.radius_sm))
            .on_press(Message::ToggleSidebar);

        let compact_header = self.effective_center_width() < 640.0;
        let mut reserved_px = 156.0_f32;
        if self.right_view != RightView::Search {
            reserved_px += if compact_header { 240.0 } else { 300.0 };
        }
        if self.state.channels.len() > 1 {
            reserved_px += 54.0;
        }
        let title_available_px = (self.effective_center_width() - reserved_px).max(110.0);
        let max_title_chars = ((title_available_px - 12.0) / 12.0).floor().max(10.0) as usize;
        let full_title = format!("#{ch_name}");
        let display_title = truncate_channel_title(&full_title, max_title_chars);
        let is_title_truncated = display_title != full_title;

        let title_text = widget::container(
            widget::text::body(display_title)
                .size(17)
                .font(cosmic::font::semibold())
                .wrapping(cosmic::iced::widget::text::Wrapping::None),
        )
        .width(Length::Fill)
        .clip(true);

        let title_slot: Element<'_, Message> = if is_title_truncated {
            widget::tooltip(
                title_text,
                widget::container(widget::text::body(full_title))
                    .padding([6, 10])
                    .style(|theme: &cosmic::Theme| elevated_box(theme, TOKENS.radius_sm)),
                widget::tooltip::Position::Bottom,
            )
            .into()
        } else {
            title_text.into()
        };

        let mut header_items: Vec<Element<'_, Message>> =
            vec![sidebar_toggle_btn.into(), title_slot];
        if self.right_view != RightView::Search {
            let active_ws_name = self
                .workspaces
                .get(self.active_workspace_idx)
                .map(|w| w.name.as_str())
                .unwrap_or("workspace");
            let known_apps = self.collect_known_apps();
            let search_controls = view_header_search_controls(
                active_ws_name,
                &self.search,
                false,
                compact_header,
                &self.state.channels,
                &self.workspace_members,
                &known_apps,
            );
            header_items.push(search_controls);
        }
        header_items.push(members_btn.into());
        if self.state.channels.len() > 1 {
            let menu_open = self.channel_menu_open;
            let more_trigger = widget::button::custom(
                widget::container(widget::text::body("⋯").size(16))
                    .padding([6, 10])
                    .style(move |theme: &cosmic::Theme| {
                        let ct = theme.cosmic();
                        if menu_open {
                            let accent = Color::from(ct.accent_color());
                            cosmic::iced::widget::container::Style {
                                background: Some(Background::Color(alpha(accent, 0.15))),
                                text_color: Some(accent),
                                border: cosmic::iced::Border {
                                    radius: TOKENS.radius_sm.into(),
                                    ..cosmic::iced::Border::default()
                                },
                                ..Default::default()
                            }
                        } else {
                            cosmic::iced::widget::container::Style {
                                text_color: Some(alpha(Color::from(ct.on_bg_color()), 0.78)),
                                ..Default::default()
                            }
                        }
                    }),
            )
            .padding(0)
            .class(flat_hover_button_class(TOKENS.radius_sm))
            .on_press(Message::ToggleChannelMenu);

            let channel_menu_popup = menu_open.then(|| {
                let delete_row = widget::button::custom(
                    widget::container(colored_caption(
                        &format!("Delete #{ch_name}"),
                        to_color(TOKENS.danger),
                    ))
                    .width(Length::Fill)
                    .padding([8, 10]),
                )
                .width(Length::Fill)
                .padding(0)
                .class(flat_hover_button_class(TOKENS.radius_md))
                .on_press(Message::RequestDeleteActiveChannel);

                let menu_col = widget::column::with_children(vec![
                    muted_caption("CHANNEL"),
                    delete_row.into(),
                ])
                .spacing(4);
                popup_card(menu_col, Length::Fixed(210.0))
            });

            header_items.push(anchored_popup(
                more_trigger,
                channel_menu_popup,
                PopupPlacement::BottomEnd { gap: 6.0 },
                true,
                Some(Message::CloseChannelMenu),
            ));
        }

        let header = widget::container(
            widget::row::with_children(header_items)
                .spacing(10)
                .align_y(Alignment::Center),
        )
        .width(Length::Fill)
        .height(Length::Fixed(42.0))
        .align_y(Alignment::Center)
        .padding([0, 22]);

        let mut col = widget::column::with_capacity(7)
            .spacing(16)
            .push(header)
            .push(h_hairline());

        let cards = self.state.active_cards();
        if !cards.is_empty() {
            let mut strip = widget::row::with_capacity(cards.len()).spacing(12);
            for entry in &cards {
                strip = strip.push(view_compact_card_chip(entry));
            }
            let card_scroller =
                widget::scrollable(strip).direction(scrollable::Direction::Horizontal(
                    scrollable::Scrollbar::new().width(4).scroller_width(4),
                ));
            col = col.push(
                widget::container(card_scroller)
                    .width(Length::Fill)
                    .padding([2, 22]),
            );
        }

        if let Some(err) = &self.last_error {
            col = col.push(
                widget::container(colored_caption(
                    &format!("Error: {err}"),
                    to_color(TOKENS.danger),
                ))
                .padding([0, 18]),
            );
        } else if let Some(toast) = &self.toast {
            col = col.push(widget::container(tone_caption(toast, Tone::Brand)).padding([0, 18]));
        }

        let active_channel_id = self.state.active_channel_id;
        let all_msgs = self.state.active_messages();
        let top_level: Vec<_> = all_msgs.iter().filter(|m| m.thread_id.is_none()).collect();
        let pending_channel_msgs: Vec<_> = self
            .pending_messages
            .iter()
            .filter(|p| Some(p.channel_id) == active_channel_id && p.thread_id.is_none())
            .collect();
        let msg_spacing = match self.density_mode {
            DensityMode::Comfortable => 14,
            DensityMode::Compact => 4,
        };
        let mut msg_col =
            widget::column::with_capacity(top_level.len() + pending_channel_msgs.len() + 2)
                .spacing(msg_spacing)
                .width(Length::Fill);

        if top_level.is_empty() && pending_channel_msgs.is_empty() {
            msg_col = msg_col
                .height(Length::Fill)
                .push(widget::space::vertical())
                .push(
                    widget::container(muted_caption(&format!(
                        "No messages in #{ch_name} yet. Send a message below to start the conversation."
                    )))
                    .padding([8, 22, 4, 22]),
                );
        } else {
            for msg in top_level {
                let is_hovered = self.hovered_message_id == Some(msg.id);
                let is_highlighted = self.highlighted_message_id == Some(msg.id);
                let menu_anchor = self
                    .context_menu
                    .and_then(|(id, anchor)| (id == msg.id).then_some(anchor));
                let reactions = self
                    .reactions_by_message
                    .get(&msg.id)
                    .map(Vec::as_slice)
                    .unwrap_or(&[]);
                let reply_count = all_msgs
                    .iter()
                    .filter(|m| m.thread_id == Some(msg.id))
                    .count();
                msg_col = msg_col.push(view_message_row(
                    msg,
                    MessageRowState {
                        reply_count,
                        is_hovered,
                        is_highlighted,
                        menu_anchor,
                    },
                    reactions,
                    &self.workspace_members,
                    &self.avatar_cache,
                ));
            }
            for pending in pending_channel_msgs {
                msg_col = msg_col.push(self.view_pending_message_row(pending));
            }
        }

        let draft_text = self.draft_text();
        let compact_composer = self.effective_center_width() < 560.0;
        let composer = widget::container(view_composer(
            ch_name,
            &self.draft_content,
            &draft_text,
            &self.attachments,
            self.composer_popover,
            &self.workspace_members,
            compact_composer,
        ))
        .width(Length::Fill)
        .padding([4, 22, 0, 22]);

        col = col.push(
            widget::scrollable(msg_col)
                .id(self.message_list_scroll_id.clone())
                .height(Length::Fill),
        );
        if self.editing_message_id.is_some() {
            let edit_banner = widget::container(
                widget::row::with_children(vec![
                    tone_caption("✎ Editing message — press Enter to save", Tone::Brand),
                    widget::space::horizontal().into(),
                    nyar_button("Cancel", BtnKind::Subtle, Message::CancelEditMessage),
                ])
                .align_y(Alignment::Center),
            )
            .width(Length::Fill)
            .padding([0, 22]);
            col = col.push(edit_banner);
        }
        if let Some(ch_id) = self.state.active_channel_id {
            let mut active_typers: Vec<&str> = self
                .typing_users
                .iter()
                .filter(|((c, _), (_, seen))| {
                    *c == ch_id && seen.elapsed() < Duration::from_secs(5)
                })
                .map(|(_, (handle, _))| handle.as_str())
                .collect();
            active_typers.sort_unstable();
            if !active_typers.is_empty() {
                let label = match active_typers.as_slice() {
                    [a] => format!("{a} is typing…"),
                    [a, b] => format!("{a} and {b} are typing…"),
                    [a, b, rest @ ..] => {
                        format!("{a}, {b} and {} others are typing…", rest.len())
                    }
                    [] => String::new(),
                };
                col = col.push(
                    widget::container(muted_caption(&label))
                        .width(Length::Fill)
                        .padding([0, 26]),
                );
            }
        }
        col.push(composer).into()
    }

    fn sync_active_workspace_profile_from_members(&mut self) {
        let Some(active_ws) = self.workspaces.get_mut(self.active_workspace_idx) else {
            return;
        };
        if let Some(me) = self
            .workspace_members
            .iter()
            .find(|m| m.handle.eq_ignore_ascii_case(&self.state.username))
        {
            active_ws.display_name = me.display_name.clone();
            active_ws.handle = me.handle.clone();
            active_ws.nickname = me.nickname.clone();
            active_ws.avatar_blob_sha256 = me.avatar_blob_sha256.clone();
        }
    }

    fn sync_profile_editor_from_active_workspace(&mut self) {
        if let Some(ws) = self.workspaces.get(self.active_workspace_idx) {
            self.profile_edit_display_name = ws.display_name.clone();
            self.profile_edit_nickname = ws.nickname.clone().unwrap_or_default();
            self.profile_edit_avatar_sha = ws.avatar_blob_sha256.clone();
        }
    }

    fn fetch_missing_avatars(&mut self) -> Task<Message> {
        let Some(ws_id) = self
            .workspaces
            .get(self.active_workspace_idx)
            .and_then(|w| w.id)
        else {
            return Task::none();
        };
        let mut to_fetch = Vec::new();
        for m in &self.workspace_members {
            if let Some(ref sha) = m.avatar_blob_sha256
                && !sha.is_empty()
                && !self.avatar_cache.contains_key(sha)
                && self.avatar_fetching.insert(sha.clone())
            {
                to_fetch.push(sha.clone());
            }
        }
        if let Some(ref sha) = self.profile_edit_avatar_sha
            && !sha.is_empty()
            && !self.avatar_cache.contains_key(sha)
            && self.avatar_fetching.insert(sha.clone())
        {
            to_fetch.push(sha.clone());
        }
        if to_fetch.is_empty() {
            return Task::none();
        }
        let tasks = to_fetch
            .into_iter()
            .map(|sha256| {
                let client = self.client.clone();
                Task::perform(
                    async move {
                        let bytes = client
                            .download_blob(ws_id, &sha256)
                            .await
                            .unwrap_or_default();
                        (sha256, bytes)
                    },
                    |(sha256, bytes)| {
                        cosmic::Action::App(Message::AvatarBlobLoaded { sha256, bytes })
                    },
                )
            })
            .collect::<Vec<_>>();
        Task::batch(tasks)
    }

    fn view_settings_center(&self) -> Element<'_, Message> {
        let active_ws = self
            .workspaces
            .get(self.active_workspace_idx)
            .unwrap_or(&self.workspaces[0]);

        let header = widget::row::with_children(vec![
            nyar_button("← Back", BtnKind::Subtle, Message::BackToChannel),
            widget::text::title3("Settings & Workspace Profile").into(),
            widget::space::horizontal().into(),
            nyar_button("Refresh", BtnKind::Subtle, Message::OpenSettings),
        ])
        .spacing(12)
        .align_y(Alignment::Center);

        let preview_name = if self.profile_edit_display_name.trim().is_empty() {
            active_ws.handle.as_str()
        } else {
            self.profile_edit_display_name.trim()
        };
        let preview_initial = preview_name
            .chars()
            .next()
            .unwrap_or('?')
            .to_uppercase()
            .to_string();
        let preview_avatar_handle = self
            .profile_edit_avatar_sha
            .as_deref()
            .and_then(|sha| self.avatar_cache.get(sha));
        let preview_avatar = render_avatar(
            56.0,
            TOKENS.radius_lg,
            preview_initial,
            22.0,
            preview_avatar_handle,
            Tone::Brand,
        );

        let mut avatar_actions = widget::row::with_children(vec![nyar_button(
            "Upload avatar",
            BtnKind::Subtle,
            Message::PickAvatarFile,
        )])
        .spacing(8)
        .align_y(Alignment::Center);
        if self.profile_edit_avatar_sha.is_some() {
            avatar_actions =
                avatar_actions.push(nyar_button("Remove", BtnKind::Danger, Message::ClearAvatar));
        }

        let save_label = if self.profile_saving {
            "Saving..."
        } else {
            "Save profile"
        };

        let profile_section = widget::container(
            widget::column::with_children(vec![
                muted_caption(&format!(
                    "WORKSPACE PROFILE · {}",
                    active_ws.name.to_uppercase()
                )),
                widget::row::with_children(vec![
                    preview_avatar,
                    widget::column::with_children(vec![
                        avatar_actions.into(),
                        muted_caption("PNG, JPEG, or WebP up to 2 MB. Scoped to this workspace."),
                    ])
                    .spacing(6)
                    .into(),
                ])
                .spacing(14)
                .align_y(Alignment::Center)
                .into(),
                widget::column::with_children(vec![
                    muted_caption("DISPLAY NAME"),
                    widget::text_input(&active_ws.handle, &self.profile_edit_display_name)
                        .on_input(Message::ProfileDisplayNameChanged)
                        .on_submit(|_| Message::SaveWorkspaceProfile)
                        .width(Length::Fill)
                        .into(),
                ])
                .spacing(4)
                .into(),
                widget::column::with_children(vec![
                    muted_caption("WORKSPACE NICKNAME (OPTIONAL)"),
                    widget::text_input("workspace_nick (optional)", &self.profile_edit_nickname)
                        .on_input(Message::ProfileNicknameChanged)
                        .on_submit(|_| Message::SaveWorkspaceProfile)
                        .width(Length::Fill)
                        .into(),
                ])
                .spacing(4)
                .into(),
                widget::row::with_children(vec![
                    nyar_button(save_label, BtnKind::Primary, Message::SaveWorkspaceProfile),
                    widget::space::horizontal().into(),
                    muted_caption(&format!("Global account: @{}", active_ws.handle)),
                ])
                .spacing(10)
                .align_y(Alignment::Center)
                .into(),
            ])
            .spacing(10),
        )
        .width(Length::Fill)
        .padding(14)
        .style(|theme: &cosmic::Theme| elevated_box(theme, TOKENS.radius_md));

        let theme_section = widget::container(
            widget::column::with_children(vec![
                muted_caption("APPEARANCE"),
                widget::row::with_children(vec![
                    nyar_button(
                        "Nyar",
                        if self.theme_mode == ThemeMode::Nyar {
                            BtnKind::Primary
                        } else {
                            BtnKind::Subtle
                        },
                        Message::SetThemeMode(ThemeMode::Nyar),
                    ),
                    nyar_button(
                        "System",
                        if self.theme_mode == ThemeMode::System {
                            BtnKind::Primary
                        } else {
                            BtnKind::Subtle
                        },
                        Message::SetThemeMode(ThemeMode::System),
                    ),
                ])
                .spacing(8)
                .into(),
                muted_caption(
                    "Nyar uses the brand dark and light palettes automatically; System follows your OS theme.",
                ),
                muted_caption("DENSITY"),
                widget::row::with_children(vec![
                    nyar_button(
                        "Comfortable",
                        if self.density_mode == DensityMode::Comfortable {
                            BtnKind::Primary
                        } else {
                            BtnKind::Subtle
                        },
                        Message::SetDensityMode(DensityMode::Comfortable),
                    ),
                    nyar_button(
                        "Compact",
                        if self.density_mode == DensityMode::Compact {
                            BtnKind::Primary
                        } else {
                            BtnKind::Subtle
                        },
                        Message::SetDensityMode(DensityMode::Compact),
                    ),
                ])
                .spacing(8)
                .into(),
            ])
            .spacing(8),
        )
        .width(Length::Fill)
        .padding(14)
        .style(|theme: &cosmic::Theme| elevated_box(theme, TOKENS.radius_md));

        let mut sessions_col = widget::column::with_capacity(self.active_sessions.len() + 4)
            .spacing(8)
            .push(
                widget::row::with_children(vec![
                    muted_caption("ACTIVE SESSIONS & DEVICES"),
                    widget::space::horizontal().into(),
                    nyar_button(
                        "Sign out other devices",
                        BtnKind::Danger,
                        Message::RevokeOtherSessions,
                    ),
                ])
                .align_y(Alignment::Center),
            );

        if self.sessions_loading {
            sessions_col = sessions_col.push(muted_caption("Loading active sessions..."));
        } else if self.active_sessions.is_empty() {
            sessions_col = sessions_col.push(muted_caption(
                "No persisted sessions (dev/demo mode or signed out).",
            ));
        } else {
            for s in &self.active_sessions {
                let title = s
                    .device_name
                    .as_deref()
                    .or(s.user_agent.as_deref())
                    .unwrap_or("Unknown device");
                let mut meta_parts = Vec::new();
                if let Some(ref ip) = s.ip_address {
                    meta_parts.push(ip.clone());
                }
                if let Some(ref loc) = s.location {
                    meta_parts.push(loc.clone());
                }
                meta_parts.push(format!(
                    "Last seen {}",
                    s.last_seen_at.format("%Y-%m-%d %H:%M")
                ));
                let meta_line = meta_parts.join(" · ");

                let mut top_row = widget::row::with_children(vec![
                    widget::text::body(title.to_string()).size(15).into(),
                ])
                .spacing(8)
                .align_y(Alignment::Center);

                if s.is_current {
                    top_row = top_row.push(tone_pill("Current", Tone::Success));
                }
                top_row = top_row.push(widget::space::horizontal());
                if !s.is_current {
                    top_row = top_row.push(nyar_button(
                        "Revoke",
                        BtnKind::Danger,
                        Message::RevokeSession(s.id),
                    ));
                }

                let card = widget::container(
                    widget::column::with_children(vec![top_row.into(), muted_caption(&meta_line)])
                        .spacing(4),
                )
                .width(Length::Fill)
                .padding([10, 14])
                .style(|theme: &cosmic::Theme| elevated_box(theme, TOKENS.radius_sm));
                sessions_col = sessions_col.push(card);
            }
        }

        let body = widget::column::with_children(vec![
            profile_section.into(),
            h_hairline(),
            theme_section.into(),
            h_hairline(),
            sessions_col.into(),
        ])
        .spacing(12);

        let mut content = widget::column::with_children(vec![
            header.into(),
            h_hairline(),
            widget::scrollable(body).height(Length::Fill).into(),
        ])
        .spacing(12);

        if let Some(ref err) = self.last_error {
            content = content.push(tone_caption(err, Tone::Danger));
        }
        if let Some(ref toast) = self.toast {
            content = content.push(tone_caption(toast, Tone::Brand));
        }

        widget::container(content)
            .width(Length::Fill)
            .height(Length::Fill)
            .padding([0, 22])
            .into()
    }

    fn view_thread_center(
        &self,
        thread_id: Option<EntityId>,
        title: &str,
        entity_key: Option<&str>,
    ) -> Element<'_, Message> {
        let ch_name = self
            .state
            .active_channel()
            .map(|c| c.name.as_str())
            .unwrap_or("general");

        let back_btn = widget::button::custom(
            widget::container(widget::text::body(format!("← #{ch_name}")).size(14))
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
        .on_press(Message::BackToChannel);

        let mut header_row = widget::row::with_capacity(4)
            .spacing(10)
            .align_y(Alignment::Center)
            .push(back_btn)
            .push(
                widget::text::body(title.to_string())
                    .size(17)
                    .font(cosmic::font::semibold()),
            );

        if let Some(sub) = entity_key.filter(|k| *k != title) {
            header_row = header_row.push(muted_caption(sub));
        } else if entity_key.is_none() {
            header_row = header_row.push(muted_caption("Thread"));
        }
        header_row = header_row.push(widget::space::horizontal());

        let header = widget::container(header_row)
            .width(Length::Fill)
            .height(Length::Fixed(42.0))
            .align_y(Alignment::Center);

        let mut col = widget::column::with_capacity(6)
            .spacing(16)
            .push(header)
            .push(h_hairline());

        if let Some(key) = entity_key
            && let Some(entry) = self
                .state
                .active_cards()
                .into_iter()
                .find(|c| c.card.entity_key == key)
        {
            col = col.push(view_full_live_card(entry));
        }

        if let Some(err) = &self.last_error {
            col = col.push(colored_caption(
                &format!("Error: {err}"),
                to_color(TOKENS.danger),
            ));
        } else if let Some(toast) = &self.toast {
            col = col.push(tone_caption(toast, Tone::Brand));
        }

        let mut replies_col = widget::column::with_capacity(16).spacing(10);

        if let Some(tid) = thread_id {
            let all_msgs = self.state.active_messages();
            if let Some(parent) = all_msgs.iter().find(|m| m.id == tid) {
                let parent_box = widget::container(
                    widget::column::with_children(vec![
                        widget::row::with_children(vec![
                            tone_caption(parent.author.display_name(), Tone::Brand),
                            muted_caption(&parent.created_at.format("%H:%M").to_string()),
                        ])
                        .spacing(8)
                        .align_y(Alignment::Center)
                        .into(),
                        widget::text::body(
                            parent
                                .content
                                .as_plaintext()
                                .unwrap_or("[encrypted message]")
                                .to_string(),
                        )
                        .size(15)
                        .into(),
                    ])
                    .spacing(4),
                )
                .width(Length::Fill)
                .padding(12)
                .style(|theme: &cosmic::Theme| elevated_box(theme, TOKENS.radius_md));
                replies_col = replies_col.push(parent_box);
            }

            let pending_replies: Vec<_> = self
                .pending_messages
                .iter()
                .filter(|p| {
                    Some(p.channel_id) == self.state.active_channel_id && p.thread_id == Some(tid)
                })
                .collect();
            let replies: Vec<_> = all_msgs
                .iter()
                .filter(|m| m.thread_id == Some(tid))
                .collect();
            if replies.is_empty() && pending_replies.is_empty() {
                replies_col =
                    replies_col.push(muted_caption("No replies yet. Start the thread below."));
            } else {
                for reply in replies {
                    let item = widget::column::with_children(vec![
                        widget::row::with_children(vec![
                            widget::button::link(reply.author.display_name().to_string())
                                .padding(0)
                                .on_press(Message::OpenProfile(
                                    reply.author.display_name().to_string(),
                                ))
                                .into(),
                            muted_caption(&reply.created_at.format("%H:%M").to_string()),
                        ])
                        .spacing(8)
                        .align_y(Alignment::Center)
                        .into(),
                        widget::text::body(
                            reply
                                .content
                                .as_plaintext()
                                .unwrap_or("[encrypted message]")
                                .to_string(),
                        )
                        .size(15)
                        .into(),
                    ])
                    .spacing(3);
                    replies_col = replies_col.push(item);
                }
                for pending in pending_replies {
                    replies_col = replies_col.push(self.view_pending_message_row(pending));
                }
            }
        } else {
            replies_col = replies_col.push(muted_caption("Live card discussion room."));
        }

        let footer: Element<'_, Message> = if thread_id.is_some() {
            let can_send = !self.thread_draft.trim().is_empty();
            widget::row::with_children(vec![
                widget::text_input("Reply in thread…", &self.thread_draft)
                    .on_input(Message::ThreadDraftChanged)
                    .on_submit(|_| Message::SendThreadReply)
                    .width(Length::Fill)
                    .into(),
                nyar_icon_button(
                    SVG_SEND,
                    if can_send {
                        BtnKind::Primary
                    } else {
                        BtnKind::Subtle
                    },
                    Message::SendThreadReply,
                ),
            ])
            .spacing(8)
            .into()
        } else {
            widget::container(
                widget::row::with_children(vec![
                    muted_caption(&format!(
                        "Card room replies are not available yet — discuss in #{ch_name}."
                    )),
                    widget::space::horizontal().into(),
                    nyar_button(
                        &format!("Open #{ch_name}"),
                        BtnKind::Subtle,
                        Message::BackToChannel,
                    ),
                ])
                .spacing(10)
                .align_y(Alignment::Center),
            )
            .width(Length::Fill)
            .padding([10, 14])
            .style(|theme: &cosmic::Theme| elevated_box(theme, TOKENS.radius_md))
            .into()
        };

        widget::container(
            col.push(widget::scrollable(replies_col).height(Length::Fill))
                .push(footer),
        )
        .width(Length::Fill)
        .height(Length::Fill)
        .padding([0, 18])
        .into()
    }
}

fn humanize_client_error(err: &ClientError) -> String {
    match err {
        ClientError::NotFound(_) => "Requested resource was not found.".to_string(),
        ClientError::Http(http_err) => {
            if http_err.is_connect() {
                "Unable to reach server. Check your connection or if the server is running."
                    .to_string()
            } else if http_err.is_timeout() {
                "Request timed out. Please try again.".to_string()
            } else if let Some(status) = http_err.status() {
                match status.as_u16() {
                    401 => "Session expired. Please sign in again.".to_string(),
                    403 => "You don't have permission to perform this action.".to_string(),
                    404 => "Channel or message was not found.".to_string(),
                    429 => "Too many requests. Please wait a moment and try again.".to_string(),
                    500..=599 => format!(
                        "Server error ({}). Please try again later.",
                        status.as_u16()
                    ),
                    code => format!("Request failed (HTTP {code})."),
                }
            } else if http_err.is_request() {
                "Couldn't send request to server. Check your connection.".to_string()
            } else {
                "Network error. Please try again.".to_string()
            }
        }
    }
}

fn bootstrap_task(client: NyarClient) -> Task<Message> {
    enum BootstrapErr {
        Unauthorized,
        Other(String),
    }
    Task::perform(
        async move {
            let workspaces = client.list_workspaces().await.map_err(|e| {
                if e.is_unauthorized() {
                    BootstrapErr::Unauthorized
                } else {
                    BootstrapErr::Other(humanize_client_error(&e))
                }
            })?;
            let Some(ws) = workspaces.first() else {
                return Err(BootstrapErr::Other(
                    "No workspaces found on server.".to_string(),
                ));
            };
            let channels = client
                .list_channels(ws.id)
                .await
                .map_err(|e| BootstrapErr::Other(humanize_client_error(&e)))?;
            let cards = client
                .list_cards(ws.id)
                .await
                .map_err(|e| BootstrapErr::Other(humanize_client_error(&e)))?;
            let members = client.list_members(ws.id).await.unwrap_or_default();
            let presence = client.list_presence(ws.id).await.unwrap_or_default();
            Ok::<_, BootstrapErr>((workspaces, channels, cards, members, presence))
        },
        |res| match res {
            Ok((workspaces, channels, cards, members, presence)) => {
                cosmic::Action::App(Message::Bootstrapped {
                    workspaces,
                    channels,
                    cards,
                    members,
                    presence,
                })
            }
            Err(BootstrapErr::Unauthorized) => cosmic::Action::App(Message::AuthRequired),
            Err(BootstrapErr::Other(err)) => cosmic::Action::App(Message::Error(err)),
        },
    )
}

fn load_workspace_task(client: NyarClient, workspace_id: EntityId) -> Task<Message> {
    Task::perform(
        async move {
            let channels = client
                .list_channels(workspace_id)
                .await
                .map_err(|e| humanize_client_error(&e))?;
            let cards = client
                .list_cards(workspace_id)
                .await
                .map_err(|e| humanize_client_error(&e))?;
            let members = client.list_members(workspace_id).await.unwrap_or_default();
            let presence = client.list_presence(workspace_id).await.unwrap_or_default();
            Ok::<_, String>((channels, cards, members, presence))
        },
        |res| match res {
            Ok((channels, cards, members, presence)) => {
                cosmic::Action::App(Message::WorkspaceLoaded {
                    channels,
                    cards,
                    members,
                    presence,
                })
            }
            Err(err) => cosmic::Action::App(Message::Error(err)),
        },
    )
}

fn spawn_desktop_notification(summary: String, body: String) {
    tokio::task::spawn_blocking(move || {
        let _ = std::process::Command::new("notify-send")
            .args(["--app-name=nyar", "--urgency=normal", "--", &summary, &body])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    });
}

fn gateway_task(client: NyarClient, gen_id: u64) -> Task<Message> {
    Task::stream(stream::channel(32, async move |mut output| {
        let (tx, mut rx) = tokio::sync::mpsc::channel(32);
        tokio::spawn(async move {
            client.run_gateway_loop(tx).await;
        });
        while let Some(update) = rx.recv().await {
            if output
                .send(cosmic::Action::App(Message::Gateway(gen_id, update)))
                .await
                .is_err()
            {
                break;
            }
        }
    }))
}

fn fetch_providers_task(client: NyarClient) -> Task<Message> {
    Task::perform(
        async move { client.auth_providers().await.map_err(|e| e.to_string()) },
        |res| cosmic::Action::App(Message::AuthProvidersLoaded(res)),
    )
}

fn cosmic_device_name() -> String {
    let host = std::fs::read_to_string("/etc/hostname")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    match host {
        Some(h) => format!("nyar COSMIC ({h})"),
        None => "nyar COSMIC (Linux)".to_string(),
    }
}

fn truncate_channel_title(title: &str, max_chars: usize) -> String {
    let chars: Vec<char> = title.chars().collect();
    if chars.len() <= max_chars || max_chars < 6 {
        return title.to_string();
    }
    let budget = max_chars - 1;
    let head = ((budget * 45) / 100).max(3).min(budget - 2);
    let tail = budget - head;
    let mut out = String::with_capacity(title.len());
    out.extend(chars[..head].iter());
    out.push('…');
    out.extend(chars[chars.len() - tail..].iter());
    out
}

fn save_screenshot_png(
    path: &std::path::Path,
    shot: &window::Screenshot,
) -> Result<(), Box<dyn std::error::Error>> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let file = std::fs::File::create(path)?;
    let w = std::io::BufWriter::new(file);
    let mut encoder = png::Encoder::new(w, shot.size.width, shot.size.height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header()?;
    writer.write_image_data(&shot.rgba)?;
    Ok(())
}

fn infer_mime_from_path(path: &std::path::Path) -> &'static str {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .as_deref()
    {
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("svg") => "image/svg+xml",
        Some("pdf") => "application/pdf",
        Some("txt" | "log") => "text/plain",
        Some("md") => "text/markdown",
        Some("json") => "application/json",
        Some("zip") => "application/zip",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use super::truncate_channel_title;

    #[test]
    fn middle_truncates_long_channel_names_preserving_suffix() {
        assert_eq!(truncate_channel_title("#general", 20), "#general");
        let long = "#release-engineering-platform-shared-infrastructure";
        let narrow = truncate_channel_title(long, 16);
        assert_eq!(narrow.chars().count(), 16);
        assert!(narrow.starts_with("#relea"));
        assert!(narrow.contains('…'));
        assert!(narrow.ends_with("structure"));
    }
}
