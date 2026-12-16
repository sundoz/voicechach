//! Картинка профиля: только изображения, копия на ключ без PUT клиента.
//!
//! Более новый id побеждает. Предыдущий объект не удаляется сразу: выданная
//! ссылка живёт час, следующая смена аватара убирает уже просроченные.

use chrono::{Duration, Utc};
use uuid::Uuid;

use super::{User, present, repo};
use crate::{
    error::{AppError, AppResult},
    state::AppState,
    storage::GET_TTL,
};

const AVATAR_TYPES: &[&str] = &["image/png", "image/jpeg", "image/gif", "image/webp"];
const MAX_AVATAR_BYTES: i64 = 2 * 1024 * 1024;

pub async fn prepare(
    state: &AppState,
    user_id: Uuid,
    content_type: &str,
    size_bytes: i64,
) -> AppResult<(Uuid, String)> {
    let store = state
        .storage
        .as_ref()
        .ok_or_else(|| AppError::Unavailable("file storage is disabled".into()))?;
    purge_retired(state).await;
    let content_type = clean_type(content_type)?;
    let size_bytes = clean_size(size_bytes)?;
    let id = Uuid::now_v7();
    let reserved = repo::reserve_upload(&state.db, user_id, id, &content_type, size_bytes).await?;
    if !reserved {
        return Err(AppError::BadRequest("too many unfinished uploads".into()));
    }
    let staging = format!("staging/avatars/{user_id}/{id}");
    Ok((
        id,
        store.upload_url(&staging, &content_type, size_bytes as u64),
    ))
}

pub async fn complete(
    state: &AppState,
    user_id: Uuid,
    id: Uuid,
    content_type: &str,
    size_bytes: i64,
) -> AppResult<User> {
    let store = state
        .storage
        .as_ref()
        .ok_or_else(|| AppError::Unavailable("file storage is disabled".into()))?;
    purge_retired(state).await;
    let content_type = clean_type(content_type)?;
    let size_bytes = clean_size(size_bytes)?;
    let key = format!("avatars/{user_id}/{id}");
    let Some(pending) = repo::pending_upload(&state.db, user_id, id).await? else {
        return finished_upload(state, user_id, &key).await;
    };
    if pending.content_type != content_type || pending.size_bytes != size_bytes {
        return Err(AppError::BadRequest("avatar was not uploaded".into()));
    }
    let staging = format!("staging/avatars/{user_id}/{id}");
    let committed = store
        .commit_upload(&staging, &key, &content_type, size_bytes as u64)
        .await?;
    if !committed {
        return Err(AppError::BadRequest("avatar was not uploaded".into()));
    }
    let claim = repo::claim_avatar(
        &state.db,
        user_id,
        id,
        &key,
        &content_type,
        Utc::now() + Duration::seconds(GET_TTL.as_secs() as i64),
    )
    .await?;
    repo::finish_upload(&state.db, user_id, id).await?;
    if !claim.applied
        && claim.current_key.as_deref() != Some(key.as_str())
        && !repo::avatar_is_retired(&state.db, &key).await?
        && let Err(error) = store.delete(&key).await
    {
        tracing::warn!(%error, "avatar delete failed");
    }
    current_user(state, user_id).await
}

pub async fn clear(state: &AppState, user_id: Uuid) -> AppResult<User> {
    purge_retired(state).await;
    repo::clear_avatar(
        &state.db,
        user_id,
        Uuid::now_v7(),
        Utc::now() + Duration::seconds(GET_TTL.as_secs() as i64),
    )
    .await?;
    let row = repo::find_by_id(&state.db, user_id)
        .await?
        .ok_or(AppError::NotFound)?;
    Ok(present(row, state.storage.as_deref()))
}

/// Повтор complete после успеха: объекта уже нет в очереди, но он в профиле или ждёт срока ссылки.
async fn finished_upload(state: &AppState, user_id: Uuid, key: &str) -> AppResult<User> {
    let row = repo::find_by_id(&state.db, user_id)
        .await?
        .ok_or(AppError::NotFound)?;
    if row.avatar_key.as_deref() == Some(key) || repo::avatar_is_retired(&state.db, key).await? {
        return Ok(present(row, state.storage.as_deref()));
    }
    Err(AppError::BadRequest("avatar was not uploaded".into()))
}

async fn current_user(state: &AppState, user_id: Uuid) -> AppResult<User> {
    let row = repo::find_by_id(&state.db, user_id)
        .await?
        .ok_or(AppError::NotFound)?;
    Ok(present(row, state.storage.as_deref()))
}

async fn purge_retired(state: &AppState) {
    let Some(store) = state.storage.as_ref() else {
        return;
    };
    let keys = match repo::claim_expired_avatars(&state.db).await {
        Ok(keys) => keys,
        Err(error) => {
            tracing::warn!(%error, "avatar purge failed");
            return;
        }
    };
    for key in keys {
        if let Err(error) = store.delete(&key).await {
            tracing::warn!(%error, "avatar delete failed");
            let retry = Utc::now();
            if let Err(error) = repo::retire_avatar(&state.db, &key, retry).await {
                tracing::warn!(%error, "avatar retire retry failed");
            }
        }
    }
}

fn clean_type(content_type: &str) -> AppResult<String> {
    let content_type = content_type.trim().to_ascii_lowercase();
    if AVATAR_TYPES.contains(&content_type.as_str()) {
        Ok(content_type)
    } else {
        Err(AppError::BadRequest("unsupported content type".into()))
    }
}

fn clean_size(size_bytes: i64) -> AppResult<i64> {
    if (1..=MAX_AVATAR_BYTES).contains(&size_bytes) {
        Ok(size_bytes)
    } else {
        Err(AppError::BadRequest("file is too large".into()))
    }
}
