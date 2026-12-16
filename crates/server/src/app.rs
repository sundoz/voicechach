use std::time::{Duration, Instant};

use axum::{
    Router,
    extract::{MatchedPath, Request},
    http::{HeaderName, HeaderValue, Method, StatusCode, header},
    middleware::{self, Next},
    response::Response,
    routing::get,
};
use tower_http::{
    cors::CorsLayer,
    request_id::{MakeRequestUuid, PropagateRequestIdLayer, SetRequestIdLayer},
    timeout::TimeoutLayer,
    trace::TraceLayer,
};
use tracing_opentelemetry::OpenTelemetrySpanExt;

use crate::{config::ServerSettings, gateway, routes, state::AppState, telemetry};

const REQUEST_ID: HeaderName = HeaderName::from_static("x-request-id");

/// Собирает роутер со всеми middleware.
pub fn router(state: AppState, settings: &ServerSettings) -> Router {
    let cors = CorsLayer::new()
        .allow_origin(
            settings
                .cors_origins
                .iter()
                .filter_map(|o| o.parse::<HeaderValue>().ok())
                .collect::<Vec<_>>(),
        )
        .allow_methods([Method::GET, Method::POST, Method::PATCH, Method::DELETE])
        .allow_headers([header::AUTHORIZATION, header::CONTENT_TYPE]);

    // Таймаут только у обычных запросов. Сокет живёт дольше request_timeout_secs,
    // и слой на всём роутере оборвал бы его вместе с ответом на upgrade.
    let api = routes::router().layer(TimeoutLayer::with_status_code(
        StatusCode::REQUEST_TIMEOUT,
        Duration::from_secs(settings.request_timeout_secs),
    ));

    // Последний слой — внешний: запрос идёт снизу вверх по этому списку.
    // Id ставится до спана, иначе в трейсе его ещё нет.
    telemetry::metrics_handle();
    Router::new()
        .merge(api)
        .route("/ws", get(gateway::connect))
        .route("/metrics", get(routes::scrape))
        .layer(middleware::from_fn(record_http))
        .layer(
            TraceLayer::new_for_http()
                .make_span_with(|req: &Request| {
                    let request_id = req
                        .headers()
                        .get(&REQUEST_ID)
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("-");
                    let route = http_route(req);
                    let span = tracing::info_span!(
                        "http",
                        method = %req.method(),
                        route = %route,
                        http.status_code = tracing::field::Empty,
                        request_id,
                    );
                    if let Some(parent) = telemetry::remote_parent(req.headers()) {
                        let _ = span.set_parent(parent);
                    }
                    span
                })
                .on_response(
                    |response: &Response, latency: Duration, span: &tracing::Span| {
                        span.record("http.status_code", response.status().as_u16() as i64);
                        tracing::debug!(
                            parent: span,
                            status = response.status().as_u16(),
                            latency_ms = latency.as_millis() as u64,
                            "response"
                        );
                    },
                ),
        )
        .layer(PropagateRequestIdLayer::new(REQUEST_ID))
        .layer(SetRequestIdLayer::new(REQUEST_ID, MakeRequestUuid))
        .layer(cors)
        .with_state(state)
}

fn http_route(req: &Request) -> String {
    match req
        .extensions()
        .get::<MatchedPath>()
        .map(|path| path.as_str())
    {
        Some(path) if !path.contains('*') => path.to_owned(),
        _ => telemetry::UNMATCHED_ROUTE.to_owned(),
    }
}

fn counted_route(route: &str) -> bool {
    // Скрейп и проверки здоровья быстрые и частые: они разбавляют долю 5xx и p95.
    route != "/metrics" && !route.starts_with("/health/")
}

async fn record_http(req: Request, next: Next) -> Response {
    let method = req.method().as_str().to_owned();
    let route = http_route(&req);
    let started = Instant::now();
    let response = next.run(req).await;
    if !counted_route(&route) {
        return response;
    }
    let status = response.status().as_u16().to_string();
    metrics::counter!(
        telemetry::HTTP_REQUESTS,
        "method" => method.clone(),
        "route" => route.clone(),
        "status" => status.clone(),
    )
    .increment(1);
    metrics::histogram!(
        telemetry::HTTP_DURATION,
        "method" => method,
        "route" => route,
        "status" => status,
    )
    .record(started.elapsed().as_secs_f64());
    response
}

/// Ждёт Ctrl+C или SIGTERM (его шлют Docker/Kubernetes при остановке).
pub async fn shutdown_signal() {
    let ctrl_c = async {
        tokio::signal::ctrl_c()
            .await
            .expect("failed to install Ctrl+C handler");
    };

    #[cfg(unix)]
    let terminate = async {
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("failed to install SIGTERM handler")
            .recv()
            .await;
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        () = ctrl_c => {},
        () = terminate => {},
    }
    tracing::info!("shutdown signal received");
}
