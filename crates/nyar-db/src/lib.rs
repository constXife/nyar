pub mod memory;
pub mod sqlite;
pub mod traits;

pub use memory::InMemoryStore;
pub use sqlite::SqliteStore;
pub use traits::{
    AppTokenRecord, AttachmentStore, AuthStore, CardStore, ChatStore, DbError, EventLogStore,
    RbacStore, ReactionRecord, SearchStore, SessionRecord, WorkspaceInvite, WorkspaceMemberInfo,
    WorkspaceStore,
};

#[cfg(test)]
mod tests {
    use chrono::Utc;
    use nyar_core::{
        ActorRef, CardStatus, Channel, ChannelKind, EntityId, LiveCard, Message, MessageContent,
        ReadCursor, Workspace,
    };

    use super::*;

    async fn run_store_contract_suite<S>(store: S)
    where
        S: WorkspaceStore + ChatStore + CardStore + EventLogStore + SearchStore,
    {
        let now = Utc::now();
        let ws_a = store
            .create_workspace(Workspace {
                id: EntityId::now(),
                slug: format!("ws-a-{}", EntityId::now()),
                name: "Workspace A".into(),
                created_at: now,
            })
            .await
            .expect("create ws_a");
        let ws_b = store
            .create_workspace(Workspace {
                id: EntityId::now(),
                slug: format!("ws-b-{}", EntityId::now()),
                name: "Workspace B".into(),
                created_at: now,
            })
            .await
            .expect("create ws_b");

        let ch_a = store
            .create_channel(Channel {
                id: EntityId::now(),
                workspace_id: ws_a.id,
                name: "general".into(),
                kind: ChannelKind::Text,
                encrypted: false,
                created_at: now,
            })
            .await
            .expect("create ch_a");
        let ch_b = store
            .create_channel(Channel {
                id: EntityId::now(),
                workspace_id: ws_b.id,
                name: "general".into(),
                kind: ChannelKind::Text,
                encrypted: false,
                created_at: now,
            })
            .await
            .expect("create ch_b");

        // 1. Workspace isolation for channels.
        assert_eq!(store.list_channels(ws_a.id).await.unwrap().len(), 1);
        assert!(store.get_channel(ws_a.id, ch_b.id).await.unwrap().is_none());

        // 2. Message idempotency via client_nonce + E2EE excluded from FTS.
        let alice = ActorRef::User {
            id: EntityId::now(),
            handle: "alice".into(),
        };
        let m1 = store
            .append_message(Message {
                id: EntityId::now(),
                workspace_id: ws_a.id,
                channel_id: ch_a.id,
                thread_id: None,
                author: alice.clone(),
                content: MessageContent::plaintext("Investigating INC-402 checkout timeout"),
                client_nonce: Some("nonce-1".into()),
                created_at: now,
            })
            .await
            .expect("append m1");
        let m1_dup = store
            .append_message(Message {
                id: EntityId::now(),
                workspace_id: ws_a.id,
                channel_id: ch_a.id,
                thread_id: None,
                author: alice.clone(),
                content: MessageContent::plaintext("Duplicate payload should be ignored"),
                client_nonce: Some("nonce-1".into()),
                created_at: now,
            })
            .await
            .expect("append m1 dup");
        assert_eq!(m1.id, m1_dup.id);
        assert_eq!(
            store
                .list_messages(ws_a.id, ch_a.id, 10)
                .await
                .unwrap()
                .len(),
            1
        );

        // Encrypted message must not leak into FTS search.
        store
            .append_message(Message {
                id: EntityId::now(),
                workspace_id: ws_a.id,
                channel_id: ch_a.id,
                thread_id: None,
                author: alice.clone(),
                content: MessageContent::Encrypted {
                    epoch: 1,
                    ciphertext: b"secret-token-xyz".to_vec(),
                },
                client_nonce: None,
                created_at: now,
            })
            .await
            .expect("append encrypted");

        // 3. FTS & structured search scoped by workspace_id.
        let page_a = store
            .search(ws_a.id, &nyar_core::SearchRequest::new("INC-402", 10))
            .await
            .expect("search ws_a");
        assert_eq!(page_a.hits.len(), 1);
        assert_eq!(page_a.hits[0].id, m1.id);
        assert_eq!(page_a.total, 1);

        let page_b = store
            .search(ws_b.id, &nyar_core::SearchRequest::new("INC-402", 10))
            .await
            .expect("search ws_b");
        assert!(page_b.hits.is_empty());

        // Filter-only & RBAC channel allowlist check.
        let mut restricted_req = nyar_core::SearchRequest::new("from:alice in:general", 10);
        restricted_req.allowed_channel_ids = Some(vec![EntityId::now()]);
        let restricted = store
            .search(ws_a.id, &restricted_req)
            .await
            .expect("restricted search");
        assert!(restricted.hits.is_empty());

        // Context window jump-to-message check.
        let around = store
            .list_messages_around(ws_a.id, ch_a.id, m1.id, 10)
            .await
            .expect("list_messages_around");
        assert!(around.iter().any(|m| m.id == m1.id));

        // 4. LiveCard idempotency + version bump + workspace isolation.
        let c1 = store
            .upsert_card(LiveCard {
                id: EntityId::now(),
                workspace_id: ws_a.id,
                entity_key: "deploy:api:v1".into(),
                channel_id: ch_a.id,
                title: "API v1".into(),
                status: CardStatus::Running,
                version: 1,
                phases: vec![],
                metrics: vec![],
                actions: vec![],
                pinned: false,
                created_at: now,
                updated_at: now,
            })
            .await
            .expect("upsert c1");
        assert_eq!(c1.version, 1);

        let c2 = store
            .upsert_card(LiveCard {
                id: EntityId::now(),
                workspace_id: ws_a.id,
                entity_key: "deploy:api:v1".into(),
                channel_id: ch_a.id,
                title: "API v1".into(),
                status: CardStatus::Succeeded,
                version: 1,
                phases: vec![],
                metrics: vec![],
                actions: vec![],
                pinned: true,
                created_at: now,
                updated_at: Utc::now(),
            })
            .await
            .expect("upsert c2");
        assert_eq!(c1.id, c2.id);
        assert_eq!(c2.version, 2);
        assert!(
            store
                .get_card_by_key(ws_b.id, "deploy:api:v1")
                .await
                .unwrap()
                .is_none()
        );

        // 5. EventLogStore monotonic seq + replay + read_cursors.
        let e1 = store
            .append_workspace_event(ws_a.id, "message_created", "{}".into())
            .await
            .expect("event 1");
        let e2 = store
            .append_workspace_event(ws_a.id, "card_upserted", "{}".into())
            .await
            .expect("event 2");
        assert_eq!(e1.seq, 1);
        assert_eq!(e2.seq, 2);
        assert_eq!(store.latest_workspace_seq(ws_a.id).await.unwrap(), 2);
        assert_eq!(store.latest_workspace_seq(ws_b.id).await.unwrap(), 0);

        let replayed = store
            .replay_workspace_events(ws_a.id, 1, 10)
            .await
            .expect("replay");
        assert_eq!(replayed.len(), 1);
        assert_eq!(replayed[0].seq, 2);

        let user_id = EntityId::now();
        store
            .upsert_read_cursor(ReadCursor {
                user_id,
                workspace_id: ws_a.id,
                channel_id: ch_a.id,
                last_read_seq: 2,
                updated_at: now,
            })
            .await
            .expect("upsert cursor");
        let cursors = store.list_read_cursors(user_id, ws_a.id).await.unwrap();
        assert_eq!(cursors.len(), 1);
        assert_eq!(cursors[0].last_read_seq, 2);
    }

    #[tokio::test]
    async fn contract_suite_in_memory() {
        run_store_contract_suite(InMemoryStore::default()).await;
    }

    #[tokio::test]
    async fn contract_suite_sqlite() {
        let store = SqliteStore::in_memory().await.expect("sqlite in-memory");
        run_store_contract_suite(store).await;
    }
}
