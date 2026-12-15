//! Спека OpenAPI собирается из аннотаций хендлеров и отдаётся как JSON.

use axum::Json;
use utoipa::OpenApi;

use crate::chat::ApiDoc;

pub async fn spec() -> Json<utoipa::openapi::OpenApi> {
    Json(ApiDoc::openapi())
}
