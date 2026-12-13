use serde::{Deserialize, Serialize};

use crate::{ActorRef, EntityId, Role};

/// Bitmask permission flags (Discord-style RBAC + App capability scopes).
pub struct Permissions;

impl Permissions {
    pub const VIEW_CHANNEL: u64 = 1 << 0;
    pub const SEND_MESSAGES: u64 = 1 << 1;
    pub const MANAGE_CHANNELS: u64 = 1 << 2;
    pub const UPSERT_CARDS: u64 = 1 << 3;
    pub const EXECUTE_CARD_ACTIONS: u64 = 1 << 4;
    pub const UPLOAD_BLOBS: u64 = 1 << 5;
    pub const MANAGE_ROLES: u64 = 1 << 6;
    pub const MANAGE_APPS: u64 = 1 << 7;
    pub const ADMIN: u64 = 1 << 63;

    pub const DEFAULT_MEMBER: u64 = Self::VIEW_CHANNEL
        | Self::SEND_MESSAGES
        | Self::UPSERT_CARDS
        | Self::EXECUTE_CARD_ACTIONS
        | Self::UPLOAD_BLOBS;
}

/// Per-channel role permission override (`deny` takes precedence over `allow`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChannelOverride {
    pub channel_id: EntityId,
    pub role_id: EntityId,
    pub allow: u64,
    pub deny: u64,
}

/// Authenticated caller context returned by `AuthProvider`.
/// Supports both human members (workspace roles) and App/STS tokens (`token_scopes` + `allowed_channels`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthContext {
    pub actor: ActorRef,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<EntityId>,
    #[serde(default)]
    pub role_ids: Vec<EntityId>,
    /// Optional narrowing capability bitmask (for `App` tokens and STS JWTs).
    /// Effective permissions are intersected with `token_scopes` when present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_scopes: Option<u64>,
    /// Optional channel allowlist (for channel-scoped `App` / STS tokens).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allowed_channels: Option<Vec<EntityId>>,
}

/// Pure, deterministic RBAC + Channel Override + Capability-Scope evaluator.
///
/// Precedence:
/// 1. If `ctx.workspace_id` is scoped to a different workspace -> `false`.
/// 2. If `ctx.allowed_channels` is set and `channel_id` is outside it -> `false`.
/// 3. Effective role mask = union of assigned `Role.permissions`.
///    - If `Permissions::ADMIN` is set on roles, base mask is `u64::MAX` (all permissions).
///    - Otherwise apply matching `ChannelOverride`s: `allow` bits first, then clear `deny` bits.
/// 4. If `ctx.token_scopes` is set (App/STS narrowing), intersect: `effective &= token_scopes`.
/// 5. Check `(effective & required) == required`.
pub fn evaluate_rbac(
    ctx: &AuthContext,
    workspace_id: EntityId,
    workspace_roles: &[Role],
    channel_overrides: &[ChannelOverride],
    required: u64,
    channel_id: Option<EntityId>,
) -> bool {
    if let Some(scoped_ws) = ctx.workspace_id
        && scoped_ws != workspace_id
    {
        return false;
    }

    if let (Some(allowed), Some(ch_id)) = (&ctx.allowed_channels, channel_id)
        && !allowed.contains(&ch_id)
    {
        return false;
    }

    let mut base_perms: u64 = 0;
    for role in workspace_roles {
        if role.workspace_id == workspace_id && ctx.role_ids.contains(&role.id) {
            base_perms |= role.permissions;
        }
    }

    let mut effective = if (base_perms & Permissions::ADMIN) != 0 {
        u64::MAX
    } else if let Some(ch_id) = channel_id {
        let mut allow_mask = 0u64;
        let mut deny_mask = 0u64;
        for ov in channel_overrides {
            if ov.channel_id == ch_id && ctx.role_ids.contains(&ov.role_id) {
                allow_mask |= ov.allow;
                deny_mask |= ov.deny;
            }
        }
        (base_perms | allow_mask) & !deny_mask
    } else {
        base_perms
    };

    if let Some(scopes) = ctx.token_scopes {
        effective &= scopes;
    }

    (effective & required) == required
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rbac_channel_deny_beats_allow_and_admin_bypasses() {
        let ws_id = EntityId::now();
        let ch_id = EntityId::now();
        let member_role = Role {
            id: EntityId::now(),
            workspace_id: ws_id,
            name: "member".into(),
            permissions: Permissions::DEFAULT_MEMBER,
            mentionable: false,
            external_id: None,
        };
        let admin_role = Role {
            id: EntityId::now(),
            workspace_id: ws_id,
            name: "admin".into(),
            permissions: Permissions::ADMIN,
            mentionable: false,
            external_id: None,
        };
        let overrides = vec![ChannelOverride {
            channel_id: ch_id,
            role_id: member_role.id,
            allow: 0,
            deny: Permissions::SEND_MESSAGES,
        }];

        let member_ctx = AuthContext {
            actor: ActorRef::ephemeral_user("alice"),
            workspace_id: Some(ws_id),
            role_ids: vec![member_role.id],
            token_scopes: None,
            allowed_channels: None,
        };
        assert!(evaluate_rbac(
            &member_ctx,
            ws_id,
            &[member_role.clone(), admin_role.clone()],
            &overrides,
            Permissions::VIEW_CHANNEL,
            Some(ch_id),
        ));
        assert!(!evaluate_rbac(
            &member_ctx,
            ws_id,
            &[member_role.clone(), admin_role.clone()],
            &overrides,
            Permissions::SEND_MESSAGES,
            Some(ch_id),
        ));

        let admin_ctx = AuthContext {
            actor: ActorRef::ephemeral_user("root"),
            workspace_id: Some(ws_id),
            role_ids: vec![admin_role.id],
            token_scopes: None,
            allowed_channels: None,
        };
        assert!(evaluate_rbac(
            &admin_ctx,
            ws_id,
            &[member_role, admin_role],
            &overrides,
            Permissions::SEND_MESSAGES,
            Some(ch_id),
        ));
    }

    #[test]
    fn sts_token_scopes_and_channel_allowlist_narrow_permissions() {
        let ws_id = EntityId::now();
        let ch_deploys = EntityId::now();
        let ch_secret = EntityId::now();
        let admin_role = Role {
            id: EntityId::now(),
            workspace_id: ws_id,
            name: "admin".into(),
            permissions: Permissions::ADMIN,
            mentionable: false,
            external_id: None,
        };

        // Even if the underlying actor/delegator is Admin, the STS token narrows it
        // to UPSERT_CARDS in ch_deploys only.
        let narrowed_ctx = AuthContext {
            actor: ActorRef::App {
                app_id: EntityId::now(),
                installation_id: EntityId::now(),
                name: "ci-deployer".into(),
                category: Some("ci".into()),
                delegated_by: Some(EntityId::now()),
            },
            workspace_id: Some(ws_id),
            role_ids: vec![admin_role.id],
            token_scopes: Some(Permissions::UPSERT_CARDS),
            allowed_channels: Some(vec![ch_deploys]),
        };

        assert!(evaluate_rbac(
            &narrowed_ctx,
            ws_id,
            std::slice::from_ref(&admin_role),
            &[],
            Permissions::UPSERT_CARDS,
            Some(ch_deploys),
        ));
        // Cannot send messages even though role is ADMIN
        assert!(!evaluate_rbac(
            &narrowed_ctx,
            ws_id,
            std::slice::from_ref(&admin_role),
            &[],
            Permissions::SEND_MESSAGES,
            Some(ch_deploys),
        ));
        // Cannot touch ch_secret
        assert!(!evaluate_rbac(
            &narrowed_ctx,
            ws_id,
            &[admin_role],
            &[],
            Permissions::UPSERT_CARDS,
            Some(ch_secret),
        ));
    }
}
