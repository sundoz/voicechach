pub mod repo;
mod routes;
mod service;

use chrono::{DateTime, Utc};
use serde::Serialize;
use uuid::Uuid;

pub use routes::router;

use crate::storage::Store;

/// Пользователь в том виде, в каком его можно отдавать наружу.
/// Хэша пароля здесь нет намеренно: его невозможно случайно сериализовать.
#[derive(Debug, Clone, Serialize)]
pub struct User {
    pub id: Uuid,
    pub username: String,
    pub email: String,
    pub display_name: Option<String>,
    pub created_at: DateTime<Utc>,
    /// Подписанная ссылка. Пусто, если картинки нет или хранилище выключено.
    pub avatar_url: Option<String>,
}

/// Строка `users` до подписи ссылки на аватар.
pub struct UserRow {
    pub id: Uuid,
    pub username: String,
    pub email: String,
    pub display_name: Option<String>,
    pub created_at: DateTime<Utc>,
    pub avatar_key: Option<String>,
    pub avatar_type: Option<String>,
}

pub(crate) fn present(row: UserRow, store: Option<&Store>) -> User {
    let avatar_url = avatar_url(store, row.avatar_key.as_deref(), row.avatar_type.as_deref());
    User {
        id: row.id,
        username: row.username,
        email: row.email,
        display_name: row.display_name,
        created_at: row.created_at,
        avatar_url,
    }
}

pub(crate) fn avatar_url(
    store: Option<&Store>,
    key: Option<&str>,
    content_type: Option<&str>,
) -> Option<String> {
    match (store, key, content_type) {
        (Some(store), Some(key), Some(content_type)) => Some(store.image_url(key, content_type)),
        _ => None,
    }
}
