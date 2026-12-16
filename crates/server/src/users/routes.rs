use axum::{
    Json, Router,
    extract::State,
    routing::{get, post},
};
use serde::Deserialize;
use utoipa::ToSchema;
use uuid::Uuid;
use validator::Validate;

use super::{User, present, repo, service};
use crate::{
    auth::AuthUser,
    error::{AppError, AppResult},
    extract::ValidJson,
    gateway::{AvatarUpdate, Dispatch},
    state::AppState,
};

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/@me", get(me))
        .route("/@me/avatar", post(prepare_avatar).delete(clear_avatar))
        .route("/@me/avatar/complete", post(complete_avatar))
}

/// Наличие `AuthUser` в аргументах = эндпоинт требует авторизации.
async fn me(State(state): State<AppState>, user: AuthUser) -> AppResult<Json<User>> {
    let row = repo::find_by_id(&state.db, user.id)
        .await?
        .ok_or(AppError::NotFound)?;
    Ok(Json(present(row, state.storage.as_deref())))
}

#[derive(Deserialize, Validate, ToSchema)]
struct PrepareAvatar {
    #[validate(length(min = 1, max = 80))]
    content_type: String,
    size_bytes: i64,
}

#[derive(serde::Serialize, ToSchema)]
struct AvatarUpload {
    id: Uuid,
    upload_url: String,
}

#[derive(Deserialize, Validate, ToSchema)]
struct CompleteAvatar {
    id: Uuid,
    #[validate(length(min = 1, max = 80))]
    content_type: String,
    size_bytes: i64,
}

async fn prepare_avatar(
    State(state): State<AppState>,
    user: AuthUser,
    ValidJson(body): ValidJson<PrepareAvatar>,
) -> AppResult<Json<AvatarUpload>> {
    state.gateway.allow_messages(user.id).await?;
    let (id, upload_url) =
        service::prepare(&state, user.id, &body.content_type, body.size_bytes).await?;
    Ok(Json(AvatarUpload { id, upload_url }))
}

async fn complete_avatar(
    State(state): State<AppState>,
    user: AuthUser,
    ValidJson(body): ValidJson<CompleteAvatar>,
) -> AppResult<Json<User>> {
    state.gateway.allow_messages(user.id).await?;
    let profile = service::complete(
        &state,
        user.id,
        body.id,
        &body.content_type,
        body.size_bytes,
    )
    .await?;
    publish_avatar(&state, &profile).await;
    Ok(Json(profile))
}

async fn clear_avatar(State(state): State<AppState>, user: AuthUser) -> AppResult<Json<User>> {
    state.gateway.allow_messages(user.id).await?;
    let profile = service::clear(&state, user.id).await?;
    publish_avatar(&state, &profile).await;
    Ok(Json(profile))
}

async fn publish_avatar(state: &AppState, profile: &User) {
    state
        .gateway
        .publish(Dispatch::AvatarUpdate(AvatarUpdate {
            user_id: profile.id,
            avatar_url: profile.avatar_url.clone(),
        }))
        .await;
}
