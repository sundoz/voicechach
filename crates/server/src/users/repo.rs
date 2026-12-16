//! Слой доступа к данным. Только SQL, без бизнес-логики.
//!
//! `query_as!` проверяет запрос против реальной схемы во время компиляции:
//! опечатка в имени колонки или несовпадение типов — ошибка `cargo build`.

use chrono::{DateTime, Utc};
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

pub struct AvatarClaim {
    /// Строка сменилась на этот ключ. Повтор того же или более старого id — false.
    pub applied: bool,
    pub current_key: Option<String>,
}

pub struct PendingAvatar {
    pub content_type: String,
    pub size_bytes: i64,
}

/// Резервирует слот. `false` — уже восемь незавершённых загрузок.
pub async fn reserve_upload(
    db: &PgPool,
    user_id: Uuid,
    id: Uuid,
    content_type: &str,
    size_bytes: i64,
) -> sqlx::Result<bool> {
    let mut tx = db.begin().await?;
    sqlx::query!("SELECT id FROM users WHERE id = $1 FOR UPDATE", user_id)
        .fetch_one(&mut *tx)
        .await?;
    let count = sqlx::query_scalar!(
        r#"SELECT COUNT(*) AS "count!" FROM avatar_uploads WHERE user_id = $1"#,
        user_id,
    )
    .fetch_one(&mut *tx)
    .await?;
    if count >= 8 {
        return Ok(false);
    }
    sqlx::query!(
        r#"
        INSERT INTO avatar_uploads (id, user_id, content_type, size_bytes)
        VALUES ($1, $2, $3, $4)
        "#,
        id,
        user_id,
        content_type,
        size_bytes,
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(true)
}

pub async fn pending_upload(
    db: &PgPool,
    user_id: Uuid,
    id: Uuid,
) -> sqlx::Result<Option<PendingAvatar>> {
    sqlx::query_as!(
        PendingAvatar,
        r#"
        SELECT content_type, size_bytes
        FROM avatar_uploads
        WHERE id = $1 AND user_id = $2
        "#,
        id,
        user_id,
    )
    .fetch_optional(db)
    .await
}

pub async fn finish_upload(db: &PgPool, user_id: Uuid, id: Uuid) -> sqlx::Result<()> {
    sqlx::query!(
        "DELETE FROM avatar_uploads WHERE id = $1 AND user_id = $2",
        id,
        user_id,
    )
    .execute(db)
    .await?;
    Ok(())
}

/// Ставит аватар, только если его id новее пола. Предыдущий ключ уходит в отложенное удаление.
pub async fn claim_avatar(
    db: &PgPool,
    user_id: Uuid,
    avatar_id: Uuid,
    key: &str,
    content_type: &str,
    delete_after: DateTime<Utc>,
) -> sqlx::Result<AvatarClaim> {
    let mut tx = db.begin().await?;
    let previous = sqlx::query!(
        "SELECT avatar_key, avatar_floor FROM users WHERE id = $1 FOR UPDATE",
        user_id,
    )
    .fetch_one(&mut *tx)
    .await?;
    let updated = sqlx::query!(
        r#"
        UPDATE users
        SET avatar_key = $2, avatar_type = $3, avatar_floor = $4, updated_at = now()
        WHERE id = $1
          AND (avatar_floor IS NULL OR avatar_floor < $4)
        "#,
        user_id,
        key,
        content_type,
        avatar_id,
    )
    .execute(&mut *tx)
    .await?;
    let applied = updated.rows_affected() == 1;
    if applied && previous.avatar_key.as_deref().is_some_and(|old| old != key) {
        retire(
            &mut tx,
            previous.avatar_key.as_deref().unwrap(),
            delete_after,
        )
        .await?;
    }
    let current_key = sqlx::query_scalar!("SELECT avatar_key FROM users WHERE id = $1", user_id,)
        .fetch_one(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(AvatarClaim {
        applied,
        current_key,
    })
}

pub async fn clear_avatar(
    db: &PgPool,
    user_id: Uuid,
    floor: Uuid,
    delete_after: DateTime<Utc>,
) -> sqlx::Result<AvatarClaim> {
    let mut tx = db.begin().await?;
    let previous = sqlx::query!(
        "SELECT avatar_key, avatar_floor FROM users WHERE id = $1 FOR UPDATE",
        user_id,
    )
    .fetch_one(&mut *tx)
    .await?;
    let updated = sqlx::query!(
        r#"
        UPDATE users
        SET avatar_key = NULL, avatar_type = NULL, avatar_floor = $2, updated_at = now()
        WHERE id = $1
          AND (avatar_floor IS NULL OR avatar_floor < $2)
        "#,
        user_id,
        floor,
    )
    .execute(&mut *tx)
    .await?;
    let applied = updated.rows_affected() == 1;
    if applied && let Some(old) = previous.avatar_key.as_deref() {
        retire(&mut tx, old, delete_after).await?;
    }
    let current_key = sqlx::query_scalar!("SELECT avatar_key FROM users WHERE id = $1", user_id,)
        .fetch_one(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(AvatarClaim {
        applied,
        current_key,
    })
}

async fn retire(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    key: &str,
    delete_after: DateTime<Utc>,
) -> sqlx::Result<()> {
    sqlx::query!(
        r#"
        INSERT INTO retired_avatars (object_key, delete_after)
        VALUES ($1, $2)
        ON CONFLICT (object_key) DO UPDATE SET delete_after = EXCLUDED.delete_after
        "#,
        key,
        delete_after,
    )
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub async fn avatar_is_retired(db: &PgPool, key: &str) -> sqlx::Result<bool> {
    let found = sqlx::query_scalar!(
        "SELECT object_key FROM retired_avatars WHERE object_key = $1",
        key,
    )
    .fetch_optional(db)
    .await?;
    Ok(found.is_some())
}

/// Забирает ключи, чья ссылка уже истекла и которые больше не стоят в профиле.
pub async fn claim_expired_avatars(db: &PgPool) -> sqlx::Result<Vec<String>> {
    let rows = sqlx::query_scalar!(
        r#"
        DELETE FROM retired_avatars AS retired
        WHERE retired.delete_after <= now()
          AND NOT EXISTS (
              SELECT 1 FROM users WHERE users.avatar_key = retired.object_key
          )
        RETURNING retired.object_key
        "#,
    )
    .fetch_all(db)
    .await?;
    Ok(rows)
}

pub async fn retire_avatar(
    db: &PgPool,
    key: &str,
    delete_after: DateTime<Utc>,
) -> sqlx::Result<()> {
    let mut tx = db.begin().await?;
    retire(&mut tx, key, delete_after).await?;
    tx.commit().await?;
    Ok(())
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
