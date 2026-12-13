use std::path::PathBuf;

use cosmic::iced::widget::text_editor;
use cosmic::iced::window;
use nyar_client::{
    AuthProvidersInfo, AuthSessionResponse, GatewayUpdate, PresenceState, SessionInfo,
    UserPresence, WorkspaceMemberInfo,
};
use nyar_core::{
    Channel, EntityId, LiveCard, Message as ChatMessage, SearchPage, SearchSort, Workspace,
};
use nyar_protocol::ReactionSummary;
use nyar_ui_core::FilterMenuLevel;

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
    pub initial_search_query: Option<String>,
    pub open_palette: bool,
    pub open_filter_menu: bool,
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

    pub const fn to_protocol(self) -> PresenceState {
        match self {
            Self::Online => PresenceState::Online,
            Self::OnCall => PresenceState::OnCall,
            Self::Focus => PresenceState::Focus,
            Self::Dnd => PresenceState::Dnd,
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DensityMode {
    Comfortable,
    Compact,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CenterView {
    Channel,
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
    Search,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ComposerPopover {
    None,
    Attach,
    Emoji,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PendingSendStatus {
    Sending,
    Failed(String),
}

#[derive(Debug, Clone)]
pub struct PendingMessage {
    pub local_id: EntityId,
    pub workspace_id: EntityId,
    pub channel_id: EntityId,
    pub thread_id: Option<EntityId>,
    pub body: String,
    pub status: PendingSendStatus,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeleteChannelTarget {
    pub workspace_id: EntityId,
    pub channel_id: EntityId,
    pub channel_name: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuAnchor {
    Button,
    Cursor,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyShortcut {
    Palette,
    FindInChannel,
    FindAll,
    ToggleSidebar,
    Escape,
    ArrowUp,
    ArrowDown,
    Enter,
}

#[derive(Debug, Clone)]
pub enum CreateChannelFailure {
    Duplicate(String),
    Forbidden,
    Other(String),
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
        presence: Vec<UserPresence>,
    },
    WorkspaceLoaded {
        channels: Vec<Channel>,
        cards: Vec<LiveCard>,
        members: Vec<WorkspaceMemberInfo>,
        presence: Vec<UserPresence>,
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
    ToggleChannelsSection,
    TogglePaymentsSection,
    ToggleCreateChannel,
    OpenCreateChannel,
    CancelCreateChannel,
    NewChannelNameChanged(String),
    SubmitCreateChannel,
    ChannelCreated(Result<Channel, CreateChannelFailure>),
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
    OpenPalette(String),
    ClosePalette,
    PaletteQueryChanged(String),
    PaletteMoveSelection(isize),
    PaletteActivateSelected,
    PaletteActivateIndex(usize),
    PaletteConfirmCommand,
    PaletteCancelConfirm,
    OpenSearchPanel(Option<String>),
    CloseSearchPanel,
    ReopenSavedSearch,
    ToggleSearchFilterMenu,
    CloseSearchFilterMenu,
    SearchFilterMenuNavigate(FilterMenuLevel),
    SearchFilterMenuMove(isize),
    SearchFilterMenuActivate,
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
    SetDensityMode(DensityMode),
    SearchQueryChanged(String),
    SearchClearQuery,
    SearchClearFilters,
    ToggleSearchExtraFilters,
    SearchAfterDateChanged(String),
    SearchBeforeDateChanged(String),
    SearchSortChanged(SearchSort),
    SearchApplyFilter {
        key: String,
        value: Option<String>,
        from_dropdown: bool,
    },
    SubmitSearch,
    SearchLoadMore,
    SearchResultsLoaded {
        query: String,
        sort: SearchSort,
        append: bool,
        result: Result<SearchPage, String>,
        local_only: bool,
    },
    SearchSelectHit(usize),
    SearchMoveSelection(isize),
    SearchOpenHit(usize),
    SearchOpenSelected,
    KeyShortcut(KeyShortcut),
    JumpToMessage {
        channel_id: EntityId,
        message_id: EntityId,
    },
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
    WindowFocusChanged(bool),
    TypingCleanupTick,
    ResizeSidebar(f32),
    ToggleSidebar,
    WindowResized(f32),
    ToggleVoice,
    DraftAction(text_editor::Action),
    ThreadDraftChanged(String),
    InsertDraftSnippet(String),
    ToggleComposerPopover(ComposerPopover),
    CloseComposerPopover,
    PickAttachmentFile,
    AttachmentUploaded(Result<(String, String), String>),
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
    CopyMessageText(String),
    StartEditMessage {
        id: EntityId,
        body: String,
    },
    CancelEditMessage,
    DeleteMessage(EntityId),
    ToggleChannelMenu,
    CloseChannelMenu,
    RequestDeleteActiveChannel,
    CancelDeleteChannel,
    ConfirmDeleteChannel,
    ChannelDeleted {
        workspace_id: EntityId,
        channel_id: EntityId,
        channel_name: String,
        result: Result<(), String>,
    },
    SendMessage,
    MessageSendFinished {
        local_id: EntityId,
        result: Result<ChatMessage, String>,
    },
    EditMessageFinished {
        channel_id: EntityId,
        message_id: EntityId,
        body: String,
        result: Result<(), String>,
    },
    RetryPendingMessage(EntityId),
    RestorePendingToDraft(EntityId),
    DismissPendingMessage(EntityId),
    SendFinished(Result<(), String>),
    ExecuteCardAction {
        workspace_id: EntityId,
        entity_key: String,
        action_id: String,
        label: String,
        expected_version: u64,
    },
    CardActionFinished {
        label: String,
        result: Result<(), String>,
    },
    Gateway(u64, GatewayUpdate),
    CaptureScreenshot,
    ScreenshotCaptured(window::Screenshot),
    Error(String),
    Noop,
}
