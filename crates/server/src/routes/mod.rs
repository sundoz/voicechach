mod health;
mod metrics;

pub(crate) use metrics::scrape;

use axum::{Router, routing::get};

use crate::{auth, chat, error::AppError, openapi, state::AppState, users};

pub fn router() -> Router<AppState> {
    Router::new()
        .nest("/health", health::router())
        .nest("/auth", auth::router())
        .nest("/users", users::router())
        .nest("/guilds", chat::guild_router())
        .nest("/channels", chat::channel_router())
        .nest("/dms", chat::direct_router())
        .route("/openapi.json", get(openapi::spec))
        .fallback(|| async { AppError::NotFound })
}
