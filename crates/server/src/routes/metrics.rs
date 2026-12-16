use axum::{
    extract::State,
    http::{HeaderValue, header},
    response::IntoResponse,
};

use crate::{state::AppState, telemetry};

/// Текст Prometheus. Без авторизации: скрейпер ходит по внутренней сети.
pub(crate) async fn scrape(State(state): State<AppState>) -> impl IntoResponse {
    telemetry::observe_pool(state.db.size(), state.db.num_idle());
    (
        [
            (
                header::CONTENT_TYPE,
                HeaderValue::from_static("text/plain; version=0.0.4; charset=utf-8"),
            ),
            (header::CACHE_CONTROL, HeaderValue::from_static("no-store")),
        ],
        telemetry::render(),
    )
}
