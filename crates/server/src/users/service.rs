//! Картинка профиля: только изображения, копия на ключ без PUT клиента.

use uuid::Uuid;

use super::{User, present, repo};
use crate::{
    error::{AppError, AppResult},
    state::AppState,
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
    let content_type = clean_type(content_type)?;
    let size_bytes = clean_size(size_bytes)?;
    let id = Uuid::now_v7();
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
    let content_type = clean_type(content_type)?;
    let size_bytes = clean_size(size_bytes)?;
    let staging = format!("staging/avatars/{user_id}/{id}");
    let key = format!("avatars/{user_id}/{id}");
    let committed = store
        .commit_upload(&staging, &key, &content_type, size_bytes as u64)
        .await?;
    if !committed {
        return Err(AppError::BadRequest("avatar was not uploaded".into()));
    }
    let previous = repo::set_avatar(&state.db, user_id, &key, &content_type).await?;
    if let Some(old) = previous
        && let Err(error) = store.delete(&old).await
    {
        tracing::warn!(%error, "avatar delete failed");
    }
    let row = repo::find_by_id(&state.db, user_id)
        .await?
        .ok_or(AppError::NotFound)?;
    Ok(present(row, Some(store)))
}

pub async fn clear(state: &AppState, user_id: Uuid) -> AppResult<User> {
    let previous = repo::clear_avatar(&state.db, user_id).await?;
    if let Some(old) = previous
        && let Some(store) = &state.storage
        && let Err(error) = store.delete(&old).await
    {
        tracing::warn!(%error, "avatar delete failed");
    }
    let row = repo::find_by_id(&state.db, user_id)
        .await?
        .ok_or(AppError::NotFound)?;
    Ok(present(row, state.storage.as_deref()))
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
