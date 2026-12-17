//! Одно соединение: сначала identify, потом подписка на текстовый канал.

use std::{
    collections::{HashMap, HashSet},
    time::{Duration, Instant},
};

use axum::extract::ws::{Message, Utf8Bytes, WebSocket};
use futures_util::{SinkExt, Stream, StreamExt, sink::Sink};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::broadcast;
use uuid::Uuid;

use super::{Dispatch, Hub, Typing};
use crate::{
    chat::{can_receive, may_type, watch_channel},
    error::AppError,
    state::AppState,
    users::{self, User},
};

const IDENTIFY_WAIT: Duration = Duration::from_secs(10);
const IDLE: Duration = Duration::from_secs(45);
const TYPING_EVERY: Duration = Duration::from_secs(3);

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum ClientFrame {
    Identify {
        token: String,
    },
    Heartbeat,
    VoiceOffer {
        id: Uuid,
        channel_id: Uuid,
        sdp: String,
    },
    VoiceLeave {
        id: Uuid,
    },
    Subscribe {
        channel_id: Uuid,
    },
    Unsubscribe,
    Typing {
        channel_id: Uuid,
    },
}

pub async fn run(socket: WebSocket, state: AppState) {
    let _sockets = SocketCount::enter();
    let (mut sink, mut stream) = socket.split();
    let Some(user) = identify(&mut sink, &mut stream, &state).await else {
        return;
    };

    // Локальная подписка раньше publish: кадр вернётся из Redis и не должен
    // обогнать получателя. Своё «онлайн» это соединение отфильтрует.
    let mut status = state.gateway.subscription_status();
    let mut events = state.gateway.subscribe();
    let socket = Uuid::now_v7();
    if let Err(error) = state.gateway.renew(user.id, socket, &user.username).await {
        tracing::warn!(%error, "presence join failed");
        return;
    }
    let _guard = OfflineOnDrop {
        hub: state.gateway.clone(),
        user_id: user.id,
        socket,
    };
    let renewal = Duration::from_secs(15);
    let mut renew = tokio::time::interval_at(tokio::time::Instant::now() + renewal, renewal);
    renew.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    let presences = state.gateway.online().await.unwrap_or_else(|error| {
        tracing::warn!(%error, "presence list failed");
        Vec::new()
    });
    let ready = json!({
        "op": "ready",
        "user": { "id": user.id, "username": user.username },
        "presences": presences,
    });
    if !send_json(&mut sink, &ready).await {
        return;
    }

    let mut call = super::voice::Call::default();
    let mut channels = HashSet::new();
    let mut typing_at: HashMap<Uuid, Instant> = HashMap::new();
    let mut idle = std::pin::pin!(tokio::time::sleep(IDLE));

    loop {
        tokio::select! {
            _ = idle.as_mut() => {
                tracing::debug!(user_id = %user.id, "websocket idle timeout");
                break;
            }
            _ = renew.tick() => {
                if let Err(error) = state.gateway.renew(user.id, socket, &user.username).await {
                    tracing::warn!(%error, "presence renewal failed");
                }
            }
            changed = status.changed() => {
                if changed.is_err() { break; }
                if !*status.borrow_and_update() { continue; }
                // Pub/Sub cannot replay missed frames. Re-register this socket
                // in case Redis lost its data, then refresh the client snapshot.
                if state.gateway.renew(user.id, socket, &user.username).await.is_err() {
                    break;
                }
                let Ok(presences) = state.gateway.online().await else { break };
                let snapshot = json!({"op":"resync","presences":presences});
                if !send_json(&mut sink, &snapshot).await { break; }
            }
            event = call.next_event() => {
                if !send_json(&mut sink, &event).await {
                    break;
                }
            }
            incoming = stream.next() => {
                let Some(frame) = incoming else { break };
                let Ok(frame) = frame else { break };
                idle.as_mut().reset(tokio::time::Instant::now() + IDLE);
                if !handle_frame(&mut sink, &state, &user, &mut channels, &mut typing_at, &mut call, frame).await {
                    break;
                }
            }
            event = events.recv() => {
                match event {
                    Ok(event) => {
                        if !deliver(&mut sink, &state, &user, &channels, event).await {
                            break;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(skipped)) => {
                        tracing::debug!(user_id = %user.id, skipped, "websocket lagged");
                        let notice = json!({
                            "op": "error",
                            "code": "lagged",
                            "message": "missed events, reload the channel",
                        });
                        if !send_json(&mut sink, &notice).await {
                            break;
                        }
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        }
    }
}

async fn identify<S, R>(sink: &mut S, stream: &mut R, state: &AppState) -> Option<User>
where
    S: Sink<Message, Error = axum::Error> + Unpin,
    R: Stream<Item = Result<Message, axum::Error>> + Unpin,
{
    let frame = tokio::time::timeout(IDENTIFY_WAIT, stream.next()).await;
    let Ok(Some(Ok(Message::Text(text)))) = frame else {
        return None;
    };
    let token = match serde_json::from_str::<ClientFrame>(&text) {
        Ok(ClientFrame::Identify { token }) => token,
        _ => {
            let _ = send_error(sink, "unauthorized", "identify required").await;
            return None;
        }
    };
    let token = token.trim().trim_start_matches("Bearer ").trim();
    let Some(claims) = state.jwt.verify(token) else {
        let _ = send_error(sink, "unauthorized", "invalid token").await;
        return None;
    };
    match users::repo::find_by_id(&state.db, claims.sub).await {
        Ok(Some(row)) => Some(users::present(row, state.storage.as_deref())),
        _ => {
            let _ = send_error(sink, "unauthorized", "invalid token").await;
            None
        }
    }
}

async fn handle_frame<S>(
    sink: &mut S,
    state: &AppState,
    user: &User,
    channels: &mut HashSet<Uuid>,
    typing_at: &mut HashMap<Uuid, Instant>,
    call: &mut super::voice::Call,
    frame: Message,
) -> bool
where
    S: Sink<Message, Error = axum::Error> + Unpin,
{
    let Message::Text(text) = frame else {
        return true;
    };
    let parsed = match serde_json::from_str::<ClientFrame>(&text) {
        Ok(parsed) => parsed,
        Err(_) => return send_error(sink, "bad_request", "invalid frame").await,
    };
    match parsed {
        ClientFrame::Identify { .. } => send_error(sink, "bad_request", "already identified").await,
        ClientFrame::VoiceOffer {
            id,
            channel_id,
            sdp,
        } => {
            let result = call.offer(state, user, channel_id, id, sdp).await;
            send_json(sink, &result).await
        }
        ClientFrame::VoiceLeave { id } => {
            call.leave(id);
            true
        }
        ClientFrame::Heartbeat => send_json(sink, &json!({ "op": "heartbeat_ack" })).await,
        ClientFrame::Subscribe { channel_id } => {
            subscribe(sink, state, user, channels, channel_id).await
        }
        ClientFrame::Unsubscribe => {
            channels.clear();
            send_json(sink, &json!({ "op": "unsubscribed" })).await
        }
        ClientFrame::Typing { channel_id } => {
            typing(sink, state, user, channels, typing_at, channel_id).await
        }
    }
}

async fn subscribe<S>(
    sink: &mut S,
    state: &AppState,
    user: &User,
    channels: &mut HashSet<Uuid>,
    channel_id: Uuid,
) -> bool
where
    S: Sink<Message, Error = axum::Error> + Unpin,
{
    match watch_channel(&state.db, user.id, channel_id).await {
        Ok(_) => {
            // Подписка добавляет канал, а не заменяет набор: клиент слушает
            // все текстовые каналы гильдии, чтобы считать непрочитанные.
            // `unsubscribe` по-прежнему очищает набор целиком.
            channels.insert(channel_id);
            send_json(
                sink,
                &json!({ "op": "subscribed", "channel_id": channel_id }),
            )
            .await
        }
        Err(error) => send_app_error(sink, error).await,
    }
}

async fn typing<S>(
    sink: &mut S,
    state: &AppState,
    user: &User,
    channels: &HashSet<Uuid>,
    typing_at: &mut HashMap<Uuid, Instant>,
    channel_id: Uuid,
) -> bool
where
    S: Sink<Message, Error = axum::Error> + Unpin,
{
    if !channels.contains(&channel_id) {
        return send_error(sink, "bad_request", "subscribe to the channel first").await;
    }
    if typing_at
        .get(&channel_id)
        .is_some_and(|at| at.elapsed() < TYPING_EVERY)
    {
        return true;
    }
    match may_type(&state.db, user.id, channel_id).await {
        Ok(()) => {
            typing_at.insert(channel_id, Instant::now());
            state
                .gateway
                .publish(Dispatch::Typing(Typing {
                    channel_id,
                    user_id: user.id,
                    username: user.username.clone(),
                }))
                .await;
            true
        }
        Err(error) => send_app_error(sink, error).await,
    }
}

async fn deliver<S>(
    sink: &mut S,
    state: &AppState,
    user: &User,
    channels: &HashSet<Uuid>,
    event: Dispatch,
) -> bool
where
    S: Sink<Message, Error = axum::Error> + Unpin,
{
    // Права могли измениться на другом экземпляре после подписки.
    let channel_id = match &event {
        Dispatch::MessageCreate(message) | Dispatch::MessageUpdate(message) => {
            Some(message.channel_id)
        }
        Dispatch::MessageDelete { channel_id, .. } => Some(*channel_id),
        Dispatch::Typing(typing) if typing.user_id != user.id => Some(typing.channel_id),
        Dispatch::PresenceUpdate(presence) if presence.user_id != user.id => None,
        Dispatch::DirectOpen(opened) if opened.users.iter().any(|person| person.id == user.id) => {
            None
        }
        Dispatch::AvatarUpdate(_) => None,
        _ => return true,
    };
    if let Some(id) = channel_id {
        if !channels.contains(&id) {
            return true;
        }
        match can_receive(&state.db, user.id, id).await {
            Ok(true) => {}
            Ok(false) => return true,
            Err(error) => {
                tracing::warn!(%error, "websocket access check failed");
                return false;
            }
        }
    }
    let mut value = serde_json::to_value(&event).unwrap_or(Value::Null);
    if let Some(object) = value.as_object_mut() {
        object.insert("op".into(), json!("dispatch"));
    }
    send_json(sink, &value).await
}

async fn send_app_error<S>(sink: &mut S, error: AppError) -> bool
where
    S: Sink<Message, Error = axum::Error> + Unpin,
{
    let (code, message) = match error {
        AppError::NotFound => ("not_found", "not found"),
        AppError::Forbidden => ("forbidden", "forbidden"),
        AppError::BadRequest(message) => return send_error(sink, "bad_request", &message).await,
        AppError::Unauthorized => ("unauthorized", "unauthorized"),
        AppError::RateLimited => ("rate_limited", "too many requests"),
        other => {
            tracing::error!(error = ?other, "websocket request failed");
            ("internal", "internal server error")
        }
    };
    send_error(sink, code, message).await
}

async fn send_error<S>(sink: &mut S, code: &str, message: &str) -> bool
where
    S: Sink<Message, Error = axum::Error> + Unpin,
{
    send_json(
        sink,
        &json!({ "op": "error", "code": code, "message": message }),
    )
    .await
}

async fn send_json<S>(sink: &mut S, value: &Value) -> bool
where
    S: Sink<Message, Error = axum::Error> + Unpin,
{
    let Ok(text) = serde_json::to_string(value) else {
        return false;
    };
    // A stalled writer must not hold the presence lease and SFU peer forever.
    let write = sink.send(Message::Text(Utf8Bytes::from(text)));
    matches!(
        tokio::time::timeout(Duration::from_secs(5), write).await,
        Ok(Ok(()))
    )
}

struct SocketCount;

impl SocketCount {
    fn enter() -> Self {
        crate::telemetry::socket_opened();
        Self
    }
}

impl Drop for SocketCount {
    fn drop(&mut self) {
        crate::telemetry::socket_closed();
    }
}

struct OfflineOnDrop {
    socket: Uuid,
    hub: Hub,
    user_id: Uuid,
}

impl Drop for OfflineOnDrop {
    fn drop(&mut self) {
        let hub = self.hub.clone();
        let user_id = self.user_id;
        let socket = self.socket;
        tokio::spawn(async move {
            if let Err(error) = hub.leave(user_id, socket).await {
                tracing::warn!(%error, "presence leave failed");
            }
        });
    }
}
