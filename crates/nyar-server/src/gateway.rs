use axum::extract::ws::{Message as WsMessage, WebSocket};
use futures_util::{SinkExt, StreamExt};
use nyar_protocol::{ClientFrame, ServerFrame};
use uuid::Uuid;

use crate::bus::EventBus;

pub async fn handle_socket(socket: WebSocket, bus: EventBus) {
    let (mut sender, mut receiver) = socket.split();
    let session_id = Uuid::now_v7().to_string();

    // Send Ready immediately so simple clients can start receiving right away,
    // while still supporting explicit Hello / Resume frames.
    let ready = ServerFrame::Ready {
        session_id: session_id.clone(),
    };
    if send_frame(&mut sender, &ready).await.is_err() {
        return;
    }

    let mut rx = bus.subscribe();
    let mut last_sent_seq = 0u64;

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
                            ClientFrame::Resume { last_seq, .. } => {
                                for event in bus.replay_after(last_seq).await {
                                    last_sent_seq = last_sent_seq.max(event.seq);
                                    let frame = ServerFrame::Event {
                                        seq: event.seq,
                                        payload: event.payload,
                                    };
                                    if send_frame(&mut sender, &frame).await.is_err() {
                                        return;
                                    }
                                }
                            }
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
                    Ok(ev) if ev.seq > last_sent_seq => {
                        last_sent_seq = ev.seq;
                        let frame = ServerFrame::Event {
                            seq: ev.seq,
                            payload: ev.payload,
                        };
                        if send_frame(&mut sender, &frame).await.is_err() {
                            return;
                        }
                    }
                    Ok(_) => {}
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
