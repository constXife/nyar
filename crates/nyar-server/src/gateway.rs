use std::collections::HashMap;
use std::sync::Arc;

use axum::extract::ws::{Message as WsMessage, WebSocket};
use futures_util::{SinkExt, StreamExt};
use nyar_core::{AuthContext, EntityId, Permissions};
use nyar_db::EventLogStore;
use nyar_protocol::{ClientFrame, GatewayEvent, ServerFrame};
use uuid::Uuid;

use crate::auth::Authorizer;
use crate::bus::EventBus;

const MAX_REPLAY_BATCH: usize = 500;

fn event_channel_id(event: &GatewayEvent) -> Option<EntityId> {
    match event {
        GatewayEvent::MessageCreated { message } | GatewayEvent::MessageUpdated { message } => {
            Some(message.channel_id)
        }
        GatewayEvent::CardUpserted { card, .. } => Some(card.channel_id),
        GatewayEvent::CardActionExecuted { callback } => Some(callback.channel_id),
        GatewayEvent::ReactionToggled { channel_id, .. }
        | GatewayEvent::MessageDeleted { channel_id, .. }
        | GatewayEvent::ChannelDeleted { channel_id, .. } => Some(*channel_id),
        GatewayEvent::MemberProfileUpdated { .. } => None,
    }
}

pub async fn handle_socket(
    socket: WebSocket,
    ctx: AuthContext,
    authorizer: Arc<dyn Authorizer>,
    bus: Arc<dyn EventBus>,
    events: Arc<dyn EventLogStore>,
) {
    let (mut sender, mut receiver) = socket.split();
    let session_id = Uuid::now_v7().to_string();

    let ready = ServerFrame::Ready {
        session_id: session_id.clone(),
    };
    if send_frame(&mut sender, &ready).await.is_err() {
        return;
    }

    let mut rx = bus.subscribe();
    let mut last_sent_seq: HashMap<EntityId, u64> = HashMap::new();

    loop {
        tokio::select! {
            incoming = receiver.next() => {
                match incoming {
                    Some(Ok(WsMessage::Text(text))) => {
                        let Ok(frame) = serde_json::from_str::<ClientFrame>(&text) else {
                            continue;
                        };
                        match frame {
                            ClientFrame::Hello { .. } => {
                                let _ = send_frame(&mut sender, &ServerFrame::Ready { session_id: session_id.clone() }).await;
                            }
                            ClientFrame::Resume { workspace_id: Some(ws_id), last_seq, .. } => {
                                if !authorizer.authorize(&ctx, ws_id, Permissions::VIEW_CHANNEL, None).await {
                                    continue;
                                }
                                if let Ok(replayed) = events.replay_workspace_events(ws_id, last_seq, MAX_REPLAY_BATCH).await {
                                    for rec in replayed {
                                        let Ok(payload) = serde_json::from_str::<GatewayEvent>(&rec.payload_json) else {
                                            continue;
                                        };
                                        if !authorizer.authorize(&ctx, ws_id, Permissions::VIEW_CHANNEL, event_channel_id(&payload)).await {
                                            continue;
                                        }
                                        let entry = last_sent_seq.entry(ws_id).or_insert(0);
                                        *entry = (*entry).max(rec.seq);
                                        let frame = ServerFrame::Event {
                                            workspace_id: ws_id,
                                            seq: rec.seq,
                                            payload,
                                        };
                                        if send_frame(&mut sender, &frame).await.is_err() {
                                            return;
                                        }
                                    }
                                }
                            }
                            ClientFrame::Resume { workspace_id: None, .. } => {}
                            ClientFrame::Ping => {
                                if send_frame(&mut sender, &ServerFrame::Pong).await.is_err() {
                                    return;
                                }
                            }
                        }
                    }
                    Some(Ok(WsMessage::Close(_))) | None => break,
                    Some(Err(_)) => break,
                    _ => {}
                }
            }
            event = rx.recv() => {
                match event {
                    Ok(ev) => {
                        if !authorizer
                            .authorize(&ctx, ev.workspace_id, Permissions::VIEW_CHANNEL, event_channel_id(&ev.payload))
                            .await
                        {
                            continue;
                        }
                        let entry = last_sent_seq.entry(ev.workspace_id).or_insert(0);
                        if ev.seq > *entry {
                            *entry = ev.seq;
                            let frame = ServerFrame::Event {
                                workspace_id: ev.workspace_id,
                                seq: ev.seq,
                                payload: ev.payload,
                            };
                            if send_frame(&mut sender, &frame).await.is_err() {
                                return;
                            }
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        }
    }
}

async fn send_frame<S>(sender: &mut S, frame: &ServerFrame) -> Result<(), axum::Error>
where
    S: SinkExt<WsMessage, Error = axum::Error> + Unpin,
{
    let text = serde_json::to_string(frame).expect("serialize ServerFrame");
    sender.send(WsMessage::Text(text.into())).await
}
