//! Слой доступа к данным. Только SQL, без бизнес-логики.
//!
//! `query_as!` проверяет запрос против реальной схемы во время компиляции:
//! опечатка в имени колонки или несовпадение типов — ошибка `cargo build`.

use sqlx::{PgExecutor, PgPool};
use uuid::Uuid;

use super::UserRow;

pub struct NewUser<'a> {
    pub username: &'a str,
    pub email: &'a str,
    pub password_hash: &'a str,
}

pub struct Credentials {
    pub id: Uuid,
    pub password_hash: String,
}

pub async fn insert(db: impl PgExecutor<'_>, new: NewUser<'_>) -> sqlx::Result<UserRow> {
    sqlx::query_as!(
        UserRow,
        r#"
        INSERT INTO users (id, username, email, password_hash)
        VALUES ($1, $2, $3, $4)
        RETURNING id, username, email, display_name, created_at, avatar_key, avatar_type
        "#,
        Uuid::now_v7(),
        new.username,
        new.email,
        new.password_hash,
    )
    .fetch_one(db)
    .await
}

pub async fn find_by_id(db: impl PgExecutor<'_>, id: Uuid) -> sqlx::Result<Option<UserRow>> {
    sqlx::query_as!(
        UserRow,
        r#"
        SELECT id, username, email, display_name, created_at, avatar_key, avatar_type
        FROM users WHERE id = $1
        "#,
        id,
    )
    .fetch_optional(db)
    .await
}

/// Ставит аватар и возвращает предыдущий ключ, если он был и это не тот же объект.
pub async fn set_avatar(
    db: &PgPool,
    id: Uuid,
    key: &str,
    content_type: &str,
) -> sqlx::Result<Option<String>> {
    let previous = sqlx::query_scalar!("SELECT avatar_key FROM users WHERE id = $1", id,)
        .fetch_one(db)
        .await?;
    sqlx::query!(
        r#"
        UPDATE users
        SET avatar_key = $2, avatar_type = $3, updated_at = now()
        WHERE id = $1
        "#,
        id,
        key,
        content_type,
    )
    .execute(db)
    .await?;
    Ok(previous.filter(|old| old != key))
}

pub async fn clear_avatar(db: &PgPool, id: Uuid) -> sqlx::Result<Option<String>> {
    let previous = sqlx::query_scalar!("SELECT avatar_key FROM users WHERE id = $1", id,)
        .fetch_one(db)
        .await?;
    sqlx::query!(
        r#"
        UPDATE users
        SET avatar_key = NULL, avatar_type = NULL, updated_at = now()
        WHERE id = $1
        "#,
        id,
    )
    .execute(db)
    .await?;
    Ok(previous)
}

/// Ищет по username или email без учёта регистра.
/// Условие совпадает с выражением в уникальных индексах, поэтому они используются.
pub async fn find_credentials(
    db: impl PgExecutor<'_>,
    login: &str,
) -> sqlx::Result<Option<Credentials>> {
    sqlx::query_as!(
        Credentials,
        r#"
        SELECT id, password_hash FROM users
        WHERE lower(username) = lower($1) OR lower(email) = lower($1)
        "#,
        login,
    )
    .fetch_optional(db)
    .await
}
