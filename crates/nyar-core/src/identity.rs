use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::EntityId;

/// Unified actor reference for messages, card actions, and audit logs.
/// Supports STS delegation (`delegated_by` / RFC 8693 `act` claim) for AI agents and apps.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ActorRef {
    User {
        id: EntityId,
        handle: String,
    },
    App {
        app_id: EntityId,
        installation_id: EntityId,
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        category: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        delegated_by: Option<EntityId>,
    },
}

impl ActorRef {
    pub fn display_name(&self) -> &str {
        match self {
            Self::User { handle, .. } => handle,
            Self::App { name, .. } => name,
        }
    }

    pub fn is_app(&self) -> bool {
        matches!(self, Self::App { .. })
    }

    pub fn app_category(&self) -> Option<&str> {
        match self {
            Self::App { category, .. } => category.as_deref(),
            Self::User { .. } => None,
        }
    }

    /// Stable storage key used for idempotency scoping (`client_nonce`) and audit trails.
    pub fn actor_key(&self) -> String {
        match self {
            Self::User { id, .. } => format!("user:{id}"),
            Self::App {
                installation_id, ..
            } => format!("app:{installation_id}"),
        }
    }

    pub fn ephemeral_user(handle: impl Into<String>) -> Self {
        Self::User {
            id: EntityId::now(),
            handle: handle.into(),
        }
    }
}

/// Global user account across workspaces.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct User {
    pub id: EntityId,
    pub handle: String,
    pub display_name: String,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemberStatus {
    Active,
    Suspended,
    Deactivated,
}

/// Workspace membership, separated from global `User` so SCIM deactivation scopes cleanly.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceMember {
    pub workspace_id: EntityId,
    pub user_id: EntityId,
    pub status: MemberStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nickname: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar_blob_sha256: Option<String>,
    pub joined_at: DateTime<Utc>,
}

/// Workspace member summary with resolved per-workspace profile fields and role names.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceMemberInfo {
    pub user_id: EntityId,
    pub handle: String,
    pub display_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nickname: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar_blob_sha256: Option<String>,
    pub roles: Vec<String>,
}

impl WorkspaceMemberInfo {
    /// Returns the workspace-scoped nickname if set, otherwise the global handle.
    pub fn effective_handle(&self) -> &str {
        self.nickname
            .as_deref()
            .filter(|n| !n.is_empty())
            .unwrap_or(&self.handle)
    }
}

/// Authentication identity link (local password/passkey, OIDC, SAML, SCIM).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserIdentity {
    pub id: EntityId,
    pub user_id: EntityId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<EntityId>,
    pub provider_type: String,
    pub provider_id: String,
    pub external_subject: String,
    pub created_at: DateTime<Utc>,
}

/// Workspace-scoped RBAC role with bitmask permissions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Role {
    pub id: EntityId,
    pub workspace_id: EntityId,
    pub name: String,
    pub permissions: u64,
    pub mentionable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_id: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AppCapability {
    InboundApi,
    Events,
    Actions,
    Triage,
}

/// Unified workload definition (replaces separate webhooks, bots, and plugins).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct App {
    pub id: EntityId,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub created_at: DateTime<Utc>,
}

/// Installation of an `App` into a specific `Workspace` with granular scopes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppInstallation {
    pub id: EntityId,
    pub workspace_id: EntityId,
    pub app_id: EntityId,
    pub scopes: u64,
    #[serde(default)]
    pub capabilities: Vec<AppCapability>,
    pub created_at: DateTime<Utc>,
}
