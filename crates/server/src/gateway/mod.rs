//! События одного процесса. Сокет — в `session`, рассылка — `broadcast`.
//! Между несколькими инстансами это заменит Redis, сам протокол останется.

mod session;

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, MutexGuard},
};

use axum::{
    extract::{State, ws::WebSocketUpgrade},
    response::IntoResponse,
};
use serde::Serialize;
use tokio::sync::broadcast;
use uuid::Uuid;

use crate::{chat::Message, state::AppState};

const CAPACITY: usize = 256;

/// То, что уходит всем живым сокетам. Получатель сам решает, его ли это канал.
#[derive(Clone, Debug, Serialize)]
#[serde(tag = "event", content = "data", rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Dispatch {
    MessageCreate(Message),
    MessageUpdate(Message),
    MessageDelete { id: Uuid, channel_id: Uuid },
    Typing(Typing),
    PresenceUpdate(Presence),
}

#[derive(Clone, Debug, Serialize)]
pub struct Typing {
    pub channel_id: Uuid,
    pub user_id: Uuid,
    pub username: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct Presence {
    pub user_id: Uuid,
    pub username: String,
    pub status: PresenceStatus,
}

#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum PresenceStatus {
    Online,
    Offline,
}

#[derive(Clone)]
pub struct Hub {
    events: broadcast::Sender<Dispatch>,
    presence: Arc<Mutex<HashMap<Uuid, Online>>>,
}

struct Online {
    username: String,
    connections: usize,
}

impl Hub {
    pub fn new() -> Self {
        let (events, _) = broadcast::channel(CAPACITY);
        Self {
            events,
            presence: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Dispatch> {
        self.events.subscribe()
    }

    pub fn publish(&self, event: Dispatch) {
        // Нет слушателей — не ошибка: REST работает и без открытых сокетов.
        let _ = self.events.send(event);
    }

    /// `true`, если это первое соединение пользователя.
    pub fn join(&self, user_id: Uuid, username: &str) -> bool {
        let mut guard = lock(&self.presence);
        let entry = guard.entry(user_id).or_insert(Online {
            username: username.to_owned(),
            connections: 0,
        });
        entry.username = username.to_owned();
        entry.connections += 1;
        entry.connections == 1
    }

    /// Имя, если это было последнее соединение и пользователь ушёл оффлайн.
    pub fn leave(&self, user_id: Uuid) -> Option<String> {
        let mut guard = lock(&self.presence);
        let entry = guard.get_mut(&user_id)?;
        entry.connections = entry.connections.saturating_sub(1);
        if entry.connections > 0 {
            return None;
        }
        let username = entry.username.clone();
        guard.remove(&user_id);
        Some(username)
    }

    pub fn online(&self) -> Vec<Presence> {
        lock(&self.presence)
            .iter()
            .map(|(user_id, entry)| Presence {
                user_id: *user_id,
                username: entry.username.clone(),
                status: PresenceStatus::Online,
            })
            .collect()
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poison| poison.into_inner())
}

pub async fn connect(ws: WebSocketUpgrade, State(state): State<AppState>) -> impl IntoResponse {
    // Кадры протокола короткие. Сообщения создаются через REST, не через сокет.
    ws.max_message_size(8 * 1024)
        .on_upgrade(move |socket| session::run(socket, state))
}
