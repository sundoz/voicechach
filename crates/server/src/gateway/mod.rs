//! Сокет — в `session`, рассылка и presence — в Redis (`hub`).
//! Локальный `broadcast` только доносит кадр до сокетов этого процесса.

mod hub;
mod session;
mod voice;

use axum::{
    extract::{State, ws::WebSocketUpgrade},
    response::IntoResponse,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{
    chat::{DirectUser, Message},
    state::AppState,
};

pub(crate) use hub::Hub;

/// То, что уходит всем живым сокетам. Получатель сам решает, его ли это канал.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "event", content = "data", rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Dispatch {
    MessageCreate(Message),
    MessageUpdate(Message),
    MessageDelete {
        id: Uuid,
        channel_id: Uuid,
    },
    Typing(Typing),
    PresenceUpdate(Presence),
    /// Новый личный диалог. Кадр получают оба участника, даже без подписки.
    DirectOpen(DirectOpened),
    /// Текущая картинка профиля. Кадр получают все живые сокеты.
    AvatarUpdate(AvatarUpdate),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AvatarUpdate {
    pub user_id: Uuid,
    pub avatar_url: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DirectOpened {
    pub channel_id: Uuid,
    pub users: Vec<DirectUser>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Typing {
    pub channel_id: Uuid,
    pub user_id: Uuid,
    pub username: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Presence {
    pub user_id: Uuid,
    pub username: String,
    pub status: PresenceStatus,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PresenceStatus {
    Online,
    Offline,
}

pub async fn connect(ws: WebSocketUpgrade, State(state): State<AppState>) -> impl IntoResponse {
    // SDP вместе с ICE-кандидатами может занимать больше 8 КиБ.
    ws.max_message_size(32 * 1024)
        .on_upgrade(move |socket| session::run(socket, state))
}
