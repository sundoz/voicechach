//! Текстовый чат: гильдии, роли, каналы, сообщения.
//!
//! Права — битовая маска. Роли только добавляют биты (побитовое ИЛИ),
//! забрать право может только правка роли, у которой оно уже есть.
//! Владелец гильдии проходит любую проверку, отдельного бита у него нет.

mod livekit;
mod repo;
mod routes;
mod service;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

pub(crate) use repo::can_receive;
pub(crate) use routes::{ApiDoc, channel_router, direct_router, guild_router};
pub(crate) use service::{may_type, readable_channel, watch_channel};

/// Канал виден, история читается.
pub const VIEW_CHANNEL: i64 = 1 << 0;
/// Можно писать в текстовый канал.
pub const SEND_MESSAGES: i64 = 1 << 1;
/// Можно удалять чужие сообщения.
pub const MANAGE_MESSAGES: i64 = 1 << 2;
/// Можно создавать каналы.
pub const MANAGE_CHANNELS: i64 = 1 << 3;
/// Можно создавать роли и назначать их.
pub const MANAGE_ROLES: i64 = 1 << 4;
/// Зарезервировано под настройки гильдии.
pub const MANAGE_GUILD: i64 = 1 << 5;
/// Можно писать `@everyone` в канале сервера. У роли по умолчанию этого бита нет.
pub const MENTION_EVERYONE: i64 = 1 << 6;

/// Все биты, которые можно записать в роль. Остальные отклоняются.
pub const KNOWN_PERMISSIONS: i64 = VIEW_CHANNEL
    | SEND_MESSAGES
    | MANAGE_MESSAGES
    | MANAGE_CHANNELS
    | MANAGE_ROLES
    | MANAGE_GUILD
    | MENTION_EVERYONE;

/// Роль @everyone: пол и право писать. Её получает каждый участник.
pub const EVERYONE_PERMISSIONS: i64 = VIEW_CHANNEL | SEND_MESSAGES;

pub(crate) const EVERYONE_ROLE: &str = "@everyone";

#[derive(Debug)]
pub(crate) struct Access {
    pub is_owner: bool,
    pub permissions: i64,
}

impl Access {
    pub(crate) fn allows(&self, bit: i64) -> bool {
        self.is_owner || self.permissions & bit == bit
    }
}

/// Сервер, в котором состоят участники.
#[derive(Debug, Serialize, ToSchema)]
pub struct Guild {
    pub id: Uuid,
    pub name: String,
    pub owner_id: Uuid,
    pub invite_code: String,
    pub created_at: DateTime<Utc>,
}

/// Канал гильдии или личный диалог (`kind = dm`, `guild_id = null`).
#[derive(Debug, Serialize, ToSchema)]
pub struct Channel {
    pub id: Uuid,
    pub guild_id: Option<Uuid>,
    pub kind: String,
    pub name: String,
    pub position: i32,
}

/// Роль и её маска прав.
#[derive(Debug, Serialize, ToSchema)]
pub struct Role {
    pub id: Uuid,
    pub guild_id: Uuid,
    pub name: String,
    pub permissions: i64,
    pub position: i32,
}

/// Файл, уже привязанный к сообщению. `url` пустой, если хранилище выключено.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct Attachment {
    pub id: Uuid,
    pub filename: String,
    pub content_type: String,
    pub size_bytes: i64,
    pub url: String,
}

/// Реакция без флага «моя»: каждый клиент сравнивает `users` со своим id.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct Reaction {
    pub emoji: String,
    pub users: Vec<Uuid>,
}

/// Упоминание участника этой гильдии.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct Mention {
    pub user_id: Uuid,
    pub username: String,
}

/// Участник личного диалога. Почта сюда не попадает.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DirectUser {
    pub id: Uuid,
    pub username: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar_url: Option<String>,
    /// Ключ бакета до подписи. В JSON и в Redis не уходит.
    #[serde(skip)]
    pub avatar_key: Option<String>,
    #[serde(skip)]
    pub avatar_type: Option<String>,
}

/// Личный диалог текущего пользователя с одним собеседником.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct DirectChannel {
    pub id: Uuid,
    pub peer: DirectUser,
    pub unread: i64,
}

/// Сообщение, которое ещё не удалено. Удалённые в выдачу не попадают.
///
/// Новые списки пустые по умолчанию: событие из Redis, записанное до этапа 6,
/// всё ещё разбирается.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct Message {
    pub id: Uuid,
    pub channel_id: Uuid,
    pub author_id: Uuid,
    pub author_username: String,
    pub content: String,
    pub reply_to: Option<Uuid>,
    pub created_at: DateTime<Utc>,
    pub edited_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub attachments: Vec<Attachment>,
    #[serde(default)]
    pub reactions: Vec<Reaction>,
    #[serde(default)]
    pub mentions: Vec<Mention>,
    /// `@everyone` в канале сервера. В старых событиях поля нет.
    #[serde(default)]
    pub mentions_everyone: bool,
    /// Текущая картинка автора, не снимок на момент отправки.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author_avatar_url: Option<String>,
    #[serde(skip)]
    pub author_avatar_key: Option<String>,
    #[serde(skip)]
    pub author_avatar_type: Option<String>,
}

/// Сколько чужих сообщений в канале новее курсора прочтения.
#[derive(Debug, Serialize, ToSchema)]
pub struct Unread {
    pub channel_id: Uuid,
    pub count: i64,
}

/// Страница истории. Сообщения идут от новых к старым.
/// `next_before` — курсор следующей, более старой страницы.
#[derive(Debug, Serialize, ToSchema)]
pub struct MessagePage {
    pub messages: Vec<Message>,
    pub next_before: Option<Uuid>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn owner_bypasses_bits_and_roles_only_add() {
        let member = Access {
            is_owner: false,
            permissions: EVERYONE_PERMISSIONS,
        };
        assert!(member.allows(SEND_MESSAGES));
        assert!(!member.allows(MANAGE_CHANNELS));

        let owner = Access {
            is_owner: true,
            permissions: 0,
        };
        assert!(owner.allows(MANAGE_ROLES));
    }
}
