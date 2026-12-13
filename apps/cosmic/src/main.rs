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
use std::time::Duration;

use cosmic::app::{Core, Settings, Task};
use cosmic::iced::core::layout::Limits;
use cosmic::iced::widget::text_editor;
use cosmic::iced::{
    Alignment, Background, Color, Length, Size, Subscription, keyboard, stream, window,
};
use cosmic::widget;
use cosmic::{Element, executor};
use futures_util::SinkExt;
use nyar_client::{GatewayUpdate, NyarClient, SessionInfo, WorkspaceMemberInfo};
use nyar_client_sqlite::{WorkspaceCachePolicy, WorkspaceLocalCache};
use nyar_core::{ActorRef, ChannelKind, EntityId, MessageContent, SearchHit};
use nyar_protocol::{
    CreateChannelRequest, CreateWorkspaceRequest, EditMessageRequest, GatewayEvent,
    SendMessageRequest, UpdateMemberProfileRequest,
};
use nyar_ui_core::{AppState, ConnectionState, Tone};

use crate::message::{
    AuthMode, CenterView, ComposerPopover, Flags, LoginStep, MenuAnchor, Message, RailTab,
    RightView, ThemeMode, WorkspaceProfile, default_workspaces,
};
use crate::widgets::composer::{active_mention_query, view_composer};
use crate::widgets::live_card::{view_compact_card_chip, view_full_live_card};
use crate::widgets::login::{LoginFormState, normalize_server_url, view_login_screen};
use crate::widgets::message::view_message_row;
use crate::widgets::panels::{view_right_panel, view_sidebar, view_workspace_rail};
use crate::widgets::resize::{
    SIDEBAR_DEFAULT_WIDTH, SIDEBAR_MAX_WIDTH, SIDEBAR_MIN_WIDTH, sidebar_resize_handle,
};
use crate::widgets::{
    BtnKind, SVG_SEND, SVG_USERS, SVG_VOICE, TOKENS, alpha, colored_caption, elevated_box,
    flat_hover_button_class, h_hairline, muted_caption, nyar_button, nyar_icon_button,
    render_avatar, to_color, tone_caption, tone_pill, v_hairline,
};

const WINDOW_SIZE: Size = Size::new(1280.0, 760.0);
const WINDOW_MIN: Size = Size::new(960.0, 600.0);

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
        },
    )?;
    Ok(())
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
    avatar_cache: HashMap<String, widget::image::Handle>,
    avatar_fetching: HashSet<String>,
    profile_edit_display_name: String,
    profile_edit_nickname: String,
    profile_edit_avatar_sha: Option<String>,
    profile_saving: bool,
    invite_handle_input: String,
    creating_channel: bool,
    new_channel_name: String,
    creating_workspace: bool,
    new_workspace_name: String,
    active_rail_tab: RailTab,
    self_profile_menu_open: bool,
    sidebar_width: f32,
    in_voice: bool,
    draft_content: text_editor::Content,
    editing_message_id: Option<EntityId>,
    composer_popover: ComposerPopover,
    attachments: Vec<(String, Option<String>)>,
    search_query: String,
    search_results: Vec<SearchHit>,
    search_loading: bool,
    theme_mode: ThemeMode,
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
                avatar_cache: HashMap::new(),
                avatar_fetching: HashSet::new(),
                profile_edit_display_name: String::new(),
                profile_edit_nickname: String::new(),
                profile_edit_avatar_sha: None,
                profile_saving: false,
                invite_handle_input: String::new(),
                creating_channel: false,
                new_channel_name: String::new(),
                creating_workspace: false,
                new_workspace_name: String::new(),
                active_rail_tab: RailTab::Channels,
                self_profile_menu_open: flags.open_demo_profile_menu,
                sidebar_width: SIDEBAR_DEFAULT_WIDTH,
                in_voice: false,
                draft_content: text_editor::Content::with_text(&flags.initial_draft),
                editing_message_id: None,
                composer_popover: ComposerPopover::None,
                attachments: Vec::new(),
                search_query: String::new(),
                search_results: Vec::new(),
                search_loading: false,
                theme_mode: ThemeMode::System,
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
            } => {
                self.last_error = None;
                self.workspace_members = members;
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
                return Task::batch(tasks);
            }
            Message::WorkspaceLoaded {
                channels,
                cards,
                members,
            } => {
                self.last_error = None;
                self.workspace_members = members;
                self.reactions_by_message.clear();
                self.center_view = CenterView::Channel;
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
                self.state.select_channel(ch_id);
                self.center_view = CenterView::Channel;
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
                if self.screenshot_path.is_some() && !self.screenshot_requested {
                    self.screenshot_requested = true;
                    return Task::perform(
                        async {
                            tokio::time::sleep(Duration::from_millis(250)).await;
                        },
                        |()| cosmic::Action::App(Message::CaptureScreenshot),
                    );
                }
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
            Message::ToggleCreateChannel => {
                self.creating_channel = !self.creating_channel;
                self.creating_workspace = false;
                self.new_channel_name.clear();
            }
            Message::NewChannelNameChanged(name) => {
                self.new_channel_name = name;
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
                    self.creating_channel = false;
                    return Task::none();
                }
                self.creating_channel = false;
                self.new_channel_name.clear();
                let client = self.client.clone();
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
                            .map_err(|e| e.to_string())
                    },
                    |res| cosmic::Action::App(Message::ChannelCreated(res)),
                );
            }
            Message::ChannelCreated(Ok(ch)) => {
                let ch_id = ch.id;
                self.state.channels.push(ch);
                self.state.select_channel(ch_id);
                self.center_view = CenterView::Channel;
                return self.fetch_messages_task(ch_id);
            }
            Message::ChannelCreated(Err(err)) => {
                self.last_error = Some(format!("Failed to create channel: {err}"));
            }
            Message::ToggleCreateWorkspace => {
                self.creating_workspace = !self.creating_workspace;
                self.creating_channel = false;
                self.new_workspace_name.clear();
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
                self.state.select_channel(channel_id);
                if let Some(ref cache) = self.local_cache
                    && let Ok(cached) = cache.list_messages(channel_id, 100)
                    && !cached.is_empty()
                {
                    self.state.set_messages(channel_id, cached);
                }
                self.center_view = CenterView::Channel;
                self.context_menu = None;
                self.toast = None;
                return self.fetch_messages_task(channel_id);
            }
            Message::OpenCardRoom {
                channel_id,
                entity_key,
                title,
            } => {
                self.state.select_channel(channel_id);
                self.center_view = CenterView::Thread {
                    thread_id: None,
                    title,
                    entity_key: Some(entity_key),
                };
                self.context_menu = None;
                self.toast = None;
                return self.fetch_messages_task(channel_id);
            }
            Message::OpenMessageThread { thread_id, title } => {
                self.context_menu = None;
                self.thread_draft.clear();
                self.center_view = CenterView::Thread {
                    thread_id: Some(thread_id),
                    title,
                    entity_key: None,
                };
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
                let client = self.client.clone();
                let author = self.state.username.clone();
                return Task::perform(
                    async move {
                        client
                            .send_message(
                                workspace_id,
                                channel_id,
                                SendMessageRequest {
                                    author: ActorRef::ephemeral_user(author),
                                    content: MessageContent::plaintext(body),
                                    thread_id: Some(tid),
                                    client_nonce: Some(EntityId::now().to_string()),
                                },
                            )
                            .await
                            .map(|_| ())
                            .map_err(|e| e.to_string())
                    },
                    |res| cosmic::Action::App(Message::SendFinished(res)),
                );
            }
            Message::ToggleSearch => {
                if self.show_login {
                    return Task::none();
                }
                if self.center_view == CenterView::Search {
                    self.center_view = CenterView::Channel;
                } else {
                    self.center_view = CenterView::Search;
                    self.context_menu = None;
                    self.composer_popover = ComposerPopover::None;
                }
            }
            Message::OpenSettings => {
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
                        let sha256 = client
                            .upload_blob(ws_id, bytes.clone())
                            .await
                            .map_err(|e| format!("Avatar upload failed: {e}"))?;
                        Ok((sha256, bytes))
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
                    ThemeMode::System => "Theme set to System (OS Native)".into(),
                    ThemeMode::Nyar => "Theme set to Nyar Brand (#7C6AF7)".into(),
                });
            }
            Message::SearchQueryChanged(q) => {
                self.search_query = q;
            }
            Message::SubmitSearch => {
                let q = self.search_query.trim().to_string();
                if q.is_empty() {
                    self.search_results.clear();
                    return Task::none();
                }
                let Some(ws_id) = self
                    .workspaces
                    .get(self.active_workspace_idx)
                    .and_then(|w| w.id)
                else {
                    return Task::none();
                };
                self.search_loading = true;
                let client = self.client.clone();
                return Task::perform(
                    async move {
                        client
                            .search_messages(ws_id, &q, 25)
                            .await
                            .map_err(|e| e.to_string())
                    },
                    |res| cosmic::Action::App(Message::SearchResultsLoaded(res)),
                );
            }
            Message::SearchResultsLoaded(Ok(hits)) => {
                self.search_loading = false;
                self.search_results = hits;
            }
            Message::SearchResultsLoaded(Err(err)) => {
                self.search_loading = false;
                self.last_error = Some(format!("Search failed: {err}"));
            }
            Message::BackToChannel => {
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
                    if let Some(ws_id) = self.workspaces[idx].id {
                        return load_workspace_task(self.client.clone(), ws_id);
                    }
                }
            }
            Message::SelectRailTab(tab) => {
                self.active_rail_tab = tab;
                self.self_profile_menu_open = false;
                if tab != RailTab::Channels {
                    let name = match tab {
                        RailTab::Channels => "Channels",
                        RailTab::Inbox => "Inbox & Alerts",
                        RailTab::LiveOps => "Live Ops",
                    };
                    self.toast = Some(format!("{name} view (mockup)"));
                } else {
                    self.toast = None;
                }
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
                if let Some(ws) = self.workspaces.get_mut(self.active_workspace_idx) {
                    ws.presence = status;
                    self.toast = Some(format!("Presence in {} set to {}", ws.name, status.label()));
                }
                self.self_profile_menu_open = false;
            }
            Message::ResizeSidebar(width) => {
                self.sidebar_width = width.clamp(SIDEBAR_MIN_WIDTH, SIDEBAR_MAX_WIDTH);
            }
            Message::ToggleVoice => {
                self.in_voice = !self.in_voice;
                self.toast = Some(if self.in_voice {
                    "Joined drop-in voice (mockup)".into()
                } else {
                    "Left drop-in voice".into()
                });
            }
            Message::DraftAction(action) => {
                self.draft_content.perform(action);
                let text = self.draft_text();
                if text.starts_with('/') || active_mention_query(&text).is_some() {
                    self.composer_popover = ComposerPopover::None;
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
                            .map_err(|e| e.to_string())
                    },
                    |res| cosmic::Action::App(Message::SendFinished(res)),
                );
            }
            Message::DeleteActiveChannel => {
                let Some(ch) = self.state.active_channel() else {
                    return Task::none();
                };
                let ws_id = ch.workspace_id;
                let ch_id = ch.id;
                let client = self.client.clone();
                return Task::perform(
                    async move {
                        client
                            .delete_channel(ws_id, ch_id)
                            .await
                            .map_err(|e| e.to_string())
                    },
                    |res| cosmic::Action::App(Message::SendFinished(res)),
                );
            }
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
                        let bytes = tokio::fs::read(&path)
                            .await
                            .map_err(|e| format!("Failed to read file: {e}"))?;
                        if bytes.len() > 10 * 1024 * 1024 {
                            return Err("File exceeds 10 MB limit".to_string());
                        }
                        let sha256 = client
                            .upload_blob(ws_id, bytes)
                            .await
                            .map_err(|e| format!("Upload failed: {e}"))?;
                        Ok((name, sha256))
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
            Message::AttachDemoFile(name) => {
                self.composer_popover = ComposerPopover::None;
                self.attachments.push((name, None));
            }
            Message::RemoveAttachment(idx) => {
                if idx < self.attachments.len() {
                    self.attachments.remove(idx);
                }
            }
            Message::CardActionClicked(label) => {
                self.context_menu = None;
                self.toast = Some(format!("Action triggered: {label} (mockup)"));
            }
            Message::SendMessage => {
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

                let client = self.client.clone();
                let author = self.state.username.clone();
                return Task::perform(
                    async move {
                        if let Some(msg_id) = editing_id {
                            client
                                .edit_message(
                                    workspace_id,
                                    channel_id,
                                    msg_id,
                                    EditMessageRequest {
                                        content: MessageContent::plaintext(body),
                                    },
                                )
                                .await
                                .map(|_| ())
                                .map_err(|e| e.to_string())
                        } else {
                            client
                                .send_message(
                                    workspace_id,
                                    channel_id,
                                    SendMessageRequest {
                                        author: ActorRef::ephemeral_user(author),
                                        content: MessageContent::plaintext(body),
                                        thread_id: None,
                                        client_nonce: Some(EntityId::now().to_string()),
                                    },
                                )
                                .await
                                .map(|_| ())
                                .map_err(|e| e.to_string())
                        }
                    },
                    |res| cosmic::Action::App(Message::SendFinished(res)),
                );
            }
            Message::SendFinished(Err(err)) | Message::Error(err) => {
                self.last_error = Some(err);
            }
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
                        if let Some(ref cache) = self.local_cache {
                            match &event {
                                GatewayEvent::MessageCreated { message }
                                | GatewayEvent::MessageUpdated { message } => {
                                    let _ = cache.upsert_message(message);
                                }
                                GatewayEvent::CardUpserted { card, .. } => {
                                    let _ = cache.upsert_card(card);
                                }
                                GatewayEvent::CardActionExecuted { .. }
                                | GatewayEvent::ReactionToggled { .. }
                                | GatewayEvent::MessageDeleted { .. }
                                | GatewayEvent::ChannelDeleted { .. }
                                | GatewayEvent::MemberProfileUpdated { .. } => {}
                            }
                        }
                        let mut avatar_fetch_task = Task::none();
                        if let GatewayEvent::MemberProfileUpdated {
                            workspace_id,
                            ref member,
                        } = event
                            && self
                                .workspaces
                                .get(self.active_workspace_idx)
                                .and_then(|w| w.id)
                                == Some(workspace_id)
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
                        self.state.apply_gateway_event(event);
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
        cosmic::iced::event::listen_with(|event, _status, _id| {
            if let cosmic::iced::Event::Keyboard(keyboard::Event::KeyPressed {
                key, modifiers, ..
            }) = event
                && modifiers.command()
                && matches!(key, keyboard::Key::Character(ref c) if c.eq_ignore_ascii_case("k"))
            {
                return Some(Message::ToggleSearch);
            }
            None
        })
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
        let sidebar = view_sidebar(
            &self.state,
            active_ws,
            &self.center_view,
            self.sidebar_width,
            self.creating_channel,
            &self.new_channel_name,
            self.creating_workspace,
            &self.new_workspace_name,
            !self.workspace_members.is_empty(),
        );
        let resize_handle = sidebar_resize_handle(self.sidebar_width, Message::ResizeSidebar);
        let center = self.view_center();

        let mut panes = vec![rail, v_hairline(), sidebar, resize_handle, center];
        if let Some(right) = view_right_panel(
            &self.right_view,
            &self.workspace_members,
            &self.invite_handle_input,
            &self.avatar_cache,
        ) {
            panes.push(v_hairline());
            panes.push(right);
        }

        widget::column::with_children(vec![
            h_hairline(),
            widget::row::with_children(panes)
                .height(Length::Fill)
                .width(Length::Fill)
                .into(),
        ])
        .height(Length::Fill)
        .width(Length::Fill)
        .into()
    }
}

impl App {
    fn draft_text(&self) -> String {
        let mut s = self.draft_content.text();
        if s.ends_with('\n') {
            s.pop();
        }
        s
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
                    .map_err(|e| e.to_string())?;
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
            CenterView::Search => self.view_search_center(),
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

        let in_voice = self.in_voice;
        let voice_icon = widget::svg(widget::svg::Handle::from_memory(SVG_VOICE))
            .width(Length::Fixed(16.0))
            .height(Length::Fixed(16.0))
            .class(cosmic::theme::Svg::Custom(std::rc::Rc::new(move |theme| {
                let ct = theme.cosmic();
                let color = if in_voice {
                    Color::from(ct.accent_color())
                } else {
                    alpha(Color::from(ct.on_bg_color()), 0.80)
                };
                cosmic::iced::widget::svg::Style { color: Some(color) }
            })));
        let voice_label = if in_voice { "In Voice (1)" } else { "Voice" };
        let voice_btn: Element<'_, Message> = widget::button::custom(
            widget::container(
                widget::row::with_children(vec![
                    voice_icon.into(),
                    widget::text::body(voice_label).size(14).into(),
                ])
                .spacing(6)
                .align_y(Alignment::Center),
            )
            .padding([8, 12])
            .style(move |theme: &cosmic::Theme| {
                let ct = theme.cosmic();
                if in_voice {
                    let accent = Color::from(ct.accent_color());
                    cosmic::iced::widget::container::Style {
                        background: Some(Background::Color(alpha(accent, 0.16))),
                        text_color: Some(accent),
                        border: cosmic::iced::Border {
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
        .on_press(Message::ToggleVoice)
        .into();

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
        let member_count_label = if self.workspace_members.is_empty() {
            "5".to_string()
        } else {
            self.workspace_members.len().to_string()
        };
        let members_btn = widget::button::custom(
            widget::container(
                widget::row::with_children(vec![
                    members_icon.into(),
                    widget::text::body(member_count_label).size(14).into(),
                ])
                .spacing(6)
                .align_y(Alignment::Center),
            )
            .padding([8, 12])
            .style(move |theme: &cosmic::Theme| {
                let ct = theme.cosmic();
                if members_active {
                    let accent = Color::from(ct.accent_color());
                    cosmic::iced::widget::container::Style {
                        background: Some(Background::Color(alpha(accent, 0.16))),
                        text_color: Some(accent),
                        border: cosmic::iced::Border {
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
        .on_press(Message::ToggleMembersPanel);

        let mut title_col = widget::column::with_capacity(2)
            .spacing(2)
            .push(widget::text::title3(format!("#{ch_name}")));
        if self.workspace_members.is_empty() {
            title_col = title_col.push(muted_caption("Team updates, deploys & live incidents"));
        }

        let mut header_items: Vec<Element<'_, Message>> = vec![
            title_col.into(),
            widget::space::horizontal().into(),
            voice_btn,
            members_btn.into(),
        ];
        if self.state.channels.len() > 1 {
            header_items.push(nyar_button(
                "Delete",
                BtnKind::Danger,
                Message::DeleteActiveChannel,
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
            col = col.push(
                widget::container(strip)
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

        let all_msgs = self.state.active_messages();
        let top_level: Vec<_> = all_msgs.iter().filter(|m| m.thread_id.is_none()).collect();
        let mut msg_col = widget::column::with_capacity(top_level.len() + 2)
            .spacing(6)
            .width(Length::Fill);

        if top_level.is_empty() {
            msg_col = msg_col
                .height(Length::Fill)
                .push(widget::space::vertical())
                .push(
                    widget::container(
                        widget::column::with_children(vec![
                            widget::text::title2(format!("#{ch_name}")).into(),
                            muted_caption(&format!(
                                "This is the start of #{ch_name}. Send a message below to get started."
                            )),
                        ])
                        .spacing(6),
                    )
                    .padding([16, 22]),
                );
        } else {
            for msg in top_level {
                let is_hovered = self.hovered_message_id == Some(msg.id);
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
                    reply_count,
                    is_hovered,
                    menu_anchor,
                    reactions,
                    &self.workspace_members,
                    &self.avatar_cache,
                ));
            }
        }

        let draft_text = self.draft_text();
        let composer = widget::container(view_composer(
            ch_name,
            &self.draft_content,
            &draft_text,
            &self.attachments,
            self.composer_popover,
        ))
        .width(Length::Fill)
        .padding([4, 22, 0, 22]);

        col = col.push(widget::scrollable(msg_col).height(Length::Fill));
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
        col.push(composer).into()
    }

    fn view_search_center(&self) -> Element<'_, Message> {
        let header = widget::row::with_children(vec![
            nyar_button("← Back", BtnKind::Subtle, Message::BackToChannel),
            widget::text::title3("Search & Quick Jump").into(),
            widget::space::horizontal().into(),
            tone_pill("Ctrl+K", Tone::Muted),
        ])
        .spacing(12)
        .align_y(Alignment::Center);

        let search_bar = widget::row::with_children(vec![
            widget::text_input(
                "Jump to channel or search messages (Enter)...",
                &self.search_query,
            )
            .on_input(Message::SearchQueryChanged)
            .on_submit(|_| Message::SubmitSearch)
            .width(Length::Fill)
            .into(),
            nyar_button(
                if self.search_loading {
                    "Searching..."
                } else {
                    "Search"
                },
                BtnKind::Primary,
                Message::SubmitSearch,
            ),
        ])
        .spacing(8)
        .align_y(Alignment::Center);

        let q_lower = self.search_query.trim().to_lowercase();
        let mut results_col = widget::column::with_capacity(24).spacing(8);

        let matching_channels: Vec<_> = self
            .state
            .channels
            .iter()
            .filter(|c| q_lower.is_empty() || c.name.to_lowercase().contains(&q_lower))
            .collect();
        if !matching_channels.is_empty() {
            results_col = results_col.push(muted_caption("CHANNELS"));
            for ch in matching_channels {
                let btn = widget::button::custom(
                    widget::container(widget::text::body(format!("# {}", ch.name)).size(15))
                        .width(Length::Fill)
                        .padding([8, 12])
                        .style(|theme: &cosmic::Theme| elevated_box(theme, TOKENS.radius_sm)),
                )
                .width(Length::Fill)
                .padding(0)
                .class(flat_hover_button_class(TOKENS.radius_sm))
                .on_press(Message::SelectChannel(ch.id));
                results_col = results_col.push(btn);
            }
        }

        if !self.search_results.is_empty() {
            results_col = results_col.push(h_hairline());
            results_col = results_col.push(muted_caption("MESSAGE MATCHES (FTS5)"));
            for hit in &self.search_results {
                let ch_label = self
                    .state
                    .channels
                    .iter()
                    .find(|c| c.id == hit.channel_id)
                    .map(|c| format!("#{}", c.name))
                    .unwrap_or_else(|| "#channel".into());
                let card = widget::column::with_children(vec![
                    widget::row::with_children(vec![
                        tone_caption(&hit.author_name, Tone::Brand),
                        muted_caption(&ch_label),
                        widget::space::horizontal().into(),
                        muted_caption(&hit.created_at.format("%H:%M").to_string()),
                    ])
                    .spacing(8)
                    .align_y(Alignment::Center)
                    .into(),
                    widget::text::body(hit.snippet.clone()).size(14).into(),
                ])
                .spacing(4);
                let btn = widget::button::custom(
                    widget::container(card)
                        .width(Length::Fill)
                        .padding([10, 12])
                        .style(|theme: &cosmic::Theme| elevated_box(theme, TOKENS.radius_sm)),
                )
                .width(Length::Fill)
                .padding(0)
                .class(flat_hover_button_class(TOKENS.radius_sm))
                .on_press(Message::SelectChannel(hit.channel_id));
                results_col = results_col.push(btn);
            }
        } else if !q_lower.is_empty() && !self.search_loading {
            results_col = results_col.push(muted_caption("Press Enter to search message history."));
        }

        widget::container(
            widget::column::with_children(vec![
                header.into(),
                h_hairline(),
                search_bar.into(),
                widget::scrollable(results_col).height(Length::Fill).into(),
            ])
            .spacing(12),
        )
        .width(Length::Fill)
        .height(Length::Fill)
        .padding([0, 22])
        .into()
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
            avatar_actions = avatar_actions.push(nyar_button(
                "Remove",
                BtnKind::Danger,
                Message::ClearAvatar,
            ));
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
                        "System (OS Native)",
                        if self.theme_mode == ThemeMode::System {
                            BtnKind::Primary
                        } else {
                            BtnKind::Subtle
                        },
                        Message::SetThemeMode(ThemeMode::System),
                    ),
                    nyar_button(
                        "Nyar Brand",
                        if self.theme_mode == ThemeMode::Nyar {
                            BtnKind::Primary
                        } else {
                            BtnKind::Subtle
                        },
                        Message::SetThemeMode(ThemeMode::Nyar),
                    ),
                ])
                .spacing(8)
                .into(),
                muted_caption(
                    "System inherits your OS accent and surfaces; Nyar Brand uses Indigo #7C6AF7.",
                ),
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

        let header = widget::row::with_children(vec![
            nyar_button(
                &format!("← #{ch_name}"),
                BtnKind::Subtle,
                Message::BackToChannel,
            ),
            widget::column::with_children(vec![
                widget::text::title4(title.to_string()).into(),
                muted_caption(entity_key.unwrap_or("Thread discussion")),
            ])
            .spacing(2)
            .into(),
            widget::space::horizontal().into(),
            nyar_button(
                if self.in_voice {
                    "In Voice"
                } else {
                    "Join Voice (3)"
                },
                if self.in_voice {
                    BtnKind::Primary
                } else {
                    BtnKind::Subtle
                },
                Message::ToggleVoice,
            ),
        ])
        .spacing(10)
        .align_y(Alignment::Center);

        let mut col = widget::column::with_capacity(6)
            .spacing(12)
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

        if let Some(toast) = &self.toast {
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

            let replies: Vec<_> = all_msgs
                .iter()
                .filter(|m| m.thread_id == Some(tid))
                .collect();
            if replies.is_empty() {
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
            }
        } else {
            replies_col = replies_col.push(muted_caption("Live card discussion room."));
        }

        let reply_composer = widget::row::with_children(vec![
            widget::text_input("Reply in thread…", &self.thread_draft)
                .on_input(Message::ThreadDraftChanged)
                .on_submit(|_| Message::SendThreadReply)
                .width(Length::Fill)
                .into(),
            nyar_icon_button(SVG_SEND, BtnKind::Primary, Message::SendThreadReply),
        ])
        .spacing(8);

        widget::container(
            col.push(widget::scrollable(replies_col).height(Length::Fill))
                .push(reply_composer),
        )
        .width(Length::Fill)
        .height(Length::Fill)
        .padding([0, 18])
        .into()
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
                    BootstrapErr::Other(e.to_string())
                }
            })?;
            let Some(ws) = workspaces.first() else {
                return Err(BootstrapErr::Other("no workspaces on server".to_string()));
            };
            let channels = client
                .list_channels(ws.id)
                .await
                .map_err(|e| BootstrapErr::Other(e.to_string()))?;
            let cards = client
                .list_cards(ws.id)
                .await
                .map_err(|e| BootstrapErr::Other(e.to_string()))?;
            let members = client.list_members(ws.id).await.unwrap_or_default();
            Ok::<_, BootstrapErr>((workspaces, channels, cards, members))
        },
        |res| match res {
            Ok((workspaces, channels, cards, members)) => {
                cosmic::Action::App(Message::Bootstrapped {
                    workspaces,
                    channels,
                    cards,
                    members,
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
                .map_err(|e| e.to_string())?;
            let cards = client
                .list_cards(workspace_id)
                .await
                .map_err(|e| e.to_string())?;
            let members = client.list_members(workspace_id).await.unwrap_or_default();
            Ok::<_, String>((channels, cards, members))
        },
        |res| match res {
            Ok((channels, cards, members)) => cosmic::Action::App(Message::WorkspaceLoaded {
                channels,
                cards,
                members,
            }),
            Err(err) => cosmic::Action::App(Message::Error(err)),
        },
    )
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
