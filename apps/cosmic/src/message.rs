use std::path::PathBuf;

use cosmic::iced::widget::text_editor;
use cosmic::iced::window;
use nyar_client::{
    AuthProvidersInfo, AuthSessionResponse, GatewayUpdate, SessionInfo, WorkspaceMemberInfo,
};
use nyar_core::{Channel, EntityId, LiveCard, Message as ChatMessage, SearchHit, Workspace};
use nyar_protocol::ReactionSummary;

#[derive(Clone, Debug)]
pub struct Flags {
    pub server_url: String,
    pub server_explicit: bool,
    pub username: String,
    pub token: Option<String>,
    pub force_login: bool,
    pub screenshot_path: Option<PathBuf>,
    pub initial_thread_key: Option<String>,
    pub initial_profile: Option<String>,
    pub initial_draft: String,
    pub open_demo_context_menu: bool,
    pub open_demo_profile_menu: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthMode {
    Login,
    Register,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoginStep {
    ServerSelect,
    Credentials,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RailTab {
    Channels,
    Inbox,
    LiveOps,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PresenceStatus {
    Online,
    OnCall,
    Focus,
    Dnd,
}

impl PresenceStatus {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Online => "Online",
            Self::OnCall => "On-call",
            Self::Focus => "Focus",
            Self::Dnd => "Do Not Disturb",
        }
    }
}

#[derive(Debug, Clone)]
pub struct WorkspaceProfile {
    pub id: Option<EntityId>,
    pub name: String,
    pub short_mark: String,
    pub use_logo: bool,
    pub display_name: String,
    pub handle: String,
    pub nickname: Option<String>,
    pub avatar_blob_sha256: Option<String>,
    pub custom_status: String,
    pub presence: PresenceStatus,
    pub has_urgent_alert: bool,
}

impl WorkspaceProfile {
    pub fn from_server_workspace(ws: &Workspace, handle: &str, idx: usize) -> Self {
        let short_mark = ws
            .name
            .chars()
            .next()
            .unwrap_or('N')
            .to_uppercase()
            .to_string();
        Self {
            id: Some(ws.id),
            name: ws.name.clone(),
            short_mark,
            use_logo: idx == 0,
            display_name: handle.to_string(),
            handle: handle.to_string(),
            nickname: None,
            avatar_blob_sha256: None,
            custom_status: "Connected".to_string(),
            presence: PresenceStatus::Online,
            has_urgent_alert: false,
        }
    }

    pub fn effective_handle(&self) -> &str {
        self.nickname
            .as_deref()
            .filter(|n| !n.is_empty())
            .unwrap_or(&self.handle)
    }
}

pub fn default_workspaces() -> Vec<WorkspaceProfile> {
    vec![WorkspaceProfile {
        id: None,
        name: "nyar".into(),
        short_mark: "N".into(),
        use_logo: true,
        display_name: "alice".into(),
        handle: "alice".into(),
        nickname: None,
        avatar_blob_sha256: None,
        custom_status: "Connecting...".into(),
        presence: PresenceStatus::Online,
        has_urgent_alert: false,
    }]
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThemeMode {
    System,
    Nyar,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CenterView {
    Channel,
    Search,
    Settings,
    Thread {
        thread_id: Option<EntityId>,
        title: String,
        entity_key: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RightView {
    Hidden,
    Members,
    Profile(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ComposerPopover {
    None,
    Attach,
    Emoji,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuAnchor {
    Button,
    Cursor,
}

#[derive(Debug, Clone)]
#[allow(clippy::enum_variant_names)]
pub enum Message {
    AuthRequired,
    AuthConnectServer,
    AuthChangeServer,
    AuthProvidersLoaded(Result<AuthProvidersInfo, String>),
    AuthModeChanged(AuthMode),
    AuthServerUrlChanged(String),
    AuthHandleChanged(String),
    AuthDisplayNameChanged(String),
    AuthPasswordChanged(String),
    AuthInviteCodeChanged(String),
    AuthTokenPasteChanged(String),
    AuthSubmit,
    AuthStartOidc,
    AuthOidcCompleted(Result<(String, String), String>),
    AuthApplyPastedToken,
    AuthSucceeded(AuthSessionResponse),
    AuthFailed(String),
    SignOut,
    Bootstrapped {
        workspaces: Vec<Workspace>,
        channels: Vec<Channel>,
        cards: Vec<LiveCard>,
        members: Vec<WorkspaceMemberInfo>,
    },
    WorkspaceLoaded {
        channels: Vec<Channel>,
        cards: Vec<LiveCard>,
        members: Vec<WorkspaceMemberInfo>,
    },
    MembersLoaded(Vec<WorkspaceMemberInfo>),
    InviteHandleChanged(String),
    SubmitAddMember,
    MemberAdded(Result<(), String>),
    OpenDm(String),
    DmOpened(Result<Channel, String>),
    MessagesLoaded {
        channel_id: EntityId,
        messages: Vec<ChatMessage>,
        reactions: Vec<ReactionSummary>,
    },
    ReactionsLoaded {
        reactions: Vec<ReactionSummary>,
    },
    ToggleCreateChannel,
    NewChannelNameChanged(String),
    SubmitCreateChannel,
    ChannelCreated(Result<Channel, String>),
    ToggleCreateWorkspace,
    NewWorkspaceNameChanged(String),
    SubmitCreateWorkspace,
    WorkspaceCreated(Result<Workspace, String>),
    SelectChannel(EntityId),
    OpenCardRoom {
        channel_id: EntityId,
        entity_key: String,
        title: String,
    },
    OpenMessageThread {
        thread_id: EntityId,
        title: String,
    },
    SendThreadReply,
    ToggleSearch,
    OpenSettings,
    ProfileDisplayNameChanged(String),
    ProfileNicknameChanged(String),
    PickAvatarFile,
    AvatarUploaded(Result<(String, Vec<u8>), String>),
    ClearAvatar,
    SaveWorkspaceProfile,
    WorkspaceProfileSaved(Result<WorkspaceMemberInfo, String>),
    AvatarBlobLoaded {
        sha256: String,
        bytes: Vec<u8>,
    },
    SessionsLoaded(Result<Vec<SessionInfo>, String>),
    RevokeSession(EntityId),
    RevokeOtherSessions,
    SetThemeMode(ThemeMode),
    SearchQueryChanged(String),
    SubmitSearch,
    SearchResultsLoaded(Result<Vec<SearchHit>, String>),
    BackToChannel,
    OpenProfile(String),
    BackToMembers,
    ToggleMembersPanel,
    CloseRightPanel,
    SelectWorkspace(usize),
    SelectRailTab(RailTab),
    ToggleSelfProfileMenu,
    CloseSelfProfileMenu,
    SetPresence(PresenceStatus),
    ResizeSidebar(f32),
    ToggleVoice,
    DraftAction(text_editor::Action),
    ThreadDraftChanged(String),
    InsertDraftSnippet(String),
    ToggleComposerPopover(ComposerPopover),
    CloseComposerPopover,
    PickAttachmentFile,
    AttachmentUploaded(Result<(String, String), String>),
    AttachDemoFile(String),
    RemoveAttachment(usize),
    HoverMessage(Option<EntityId>),
    OpenMessageMenu {
        id: EntityId,
        anchor: MenuAnchor,
    },
    CloseMessageMenu,
    AddReaction {
        message_id: EntityId,
        emoji: String,
    },
    StartEditMessage {
        id: EntityId,
        body: String,
    },
    CancelEditMessage,
    DeleteMessage(EntityId),
    DeleteActiveChannel,
    SendMessage,
    SendFinished(Result<(), String>),
    CardActionClicked(String),
    Gateway(u64, GatewayUpdate),
    CaptureScreenshot,
    ScreenshotCaptured(window::Screenshot),
    Error(String),
}

pub struct MemberProfile {
    pub username: &'static str,
    pub full_name: &'static str,
    pub title: &'static str,
    pub online: bool,
    pub status_text: &'static str,
    pub timezone: &'static str,
    pub roles: &'static [&'static str],
    pub is_bot: bool,
}

pub const MOCK_MEMBERS: &[MemberProfile] = &[
    MemberProfile {
        username: "alice",
        full_name: "Alice K.",
        title: "Staff Backend Engineer",
        online: true,
        status_text: "On-call · Watching payments rollout",
        timezone: "UTC+4 (18:30 local)",
        roles: &["@oncall", "@payments"],
        is_bot: false,
    },
    MemberProfile {
        username: "bob",
        full_name: "Bob M.",
        title: "SRE / Observability",
        online: true,
        status_text: "Reviewing Grafana alerts",
        timezone: "UTC+1 (15:30 local)",
        roles: &["@sre", "@backend"],
        is_bot: false,
    },
    MemberProfile {
        username: "ops-agent",
        full_name: "Nyar Ops Agent",
        title: "LLM Alert Triage & RCA Bot",
        online: true,
        status_text: "Monitoring #general & #ops-alerts",
        timezone: "Always online",
        roles: &["BOT", "@triage"],
        is_bot: true,
    },
    MemberProfile {
        username: "charlie",
        full_name: "Charlie D.",
        title: "Infrastructure Engineer",
        online: false,
        status_text: "Offline",
        timezone: "UTC+0 (14:30 local)",
        roles: &["@infra"],
        is_bot: false,
    },
    MemberProfile {
        username: "dave",
        full_name: "Dave R.",
        title: "Product Engineer",
        online: false,
        status_text: "In focus mode",
        timezone: "UTC-5 (09:30 local)",
        roles: &["@frontend"],
        is_bot: false,
    },
];
