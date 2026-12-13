pub mod attention;
pub mod card;
pub mod channel;
pub mod event;
pub mod id;
pub mod identity;
pub mod rbac;

pub use attention::{AlertEvent, AttentionLevel};
pub use card::{CardAction, CardMetric, CardPhase, CardStatus, LiveCard, PhaseState};
pub use channel::{Channel, ChannelKind, Message, MessageContent, Thread, ThreadParent, Workspace};
pub use event::{ReadCursor, SearchHit, WorkspaceEventRecord};
pub use id::EntityId;
pub use identity::{
    ActorRef, App, AppCapability, AppInstallation, MemberStatus, Role, User, UserIdentity,
    WorkspaceMember, WorkspaceMemberInfo,
};
pub use rbac::{AuthContext, ChannelOverride, Permissions, evaluate_rbac};

#[cfg(test)]
mod tests {
    use chrono::Utc;

    use super::*;

    #[test]
    fn live_card_roundtrip_json() {
        let now = Utc::now();
        let card = LiveCard {
            id: EntityId::now(),
            workspace_id: EntityId::now(),
            entity_key: "deploy:payments:v1.42".into(),
            channel_id: EntityId::now(),
            title: "Payments v1.42 Canary".into(),
            status: CardStatus::Running,
            version: 1,
            phases: vec![
                CardPhase {
                    key: "build".into(),
                    label: "Build".into(),
                    state: PhaseState::Done,
                    detail: None,
                },
                CardPhase {
                    key: "canary-50".into(),
                    label: "Canary 50%".into(),
                    state: PhaseState::Active,
                    detail: Some("err 0.01%".into()),
                },
            ],
            metrics: vec![CardMetric {
                label: "p99".into(),
                value: "118".into(),
                unit: Some("ms".into()),
            }],
            actions: vec![CardAction {
                id: "rollback".into(),
                label: "Rollback".into(),
                require_confirm: true,
                required_role: Some("oncall".into()),
            }],
            pinned: true,
            created_at: now,
            updated_at: now,
        };

        let json = serde_json::to_string(&card).expect("serialize live card");
        let decoded: LiveCard = serde_json::from_str(&json).expect("deserialize live card");
        assert_eq!(decoded, card);
    }
}
