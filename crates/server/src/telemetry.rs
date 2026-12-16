//! Логи, метрики Prometheus и трейсы OTLP.
//!
//! `/metrics` отвечает всегда. Трейсы уходят по HTTP/protobuf, только если
//! в конфиге задан `telemetry.otlp_endpoint`. Пустой адрес — обычные логи,
//! без экспортёра.

use std::{sync::OnceLock, time::Duration};

use metrics_exporter_prometheus::{Matcher, PrometheusBuilder, PrometheusHandle};
use opentelemetry::propagation::Extractor;
use opentelemetry::trace::TracerProvider as _;
use opentelemetry_sdk::{Resource, propagation::TraceContextPropagator, trace::SdkTracerProvider};
use tracing_opentelemetry::OpenTelemetryLayer;
use tracing_subscriber::{EnvFilter, Layer, layer::SubscriberExt, util::SubscriberInitExt};

use crate::config::{LogFormat, Settings};

pub(crate) const HTTP_REQUESTS: &str = "http_requests";
pub(crate) const HTTP_DURATION: &str = "http_request_duration_seconds";
pub(crate) const WEBSOCKETS: &str = "websocket_connections";
pub(crate) const DB_POOL: &str = "db_pool_connections";
pub(crate) const DB_POOL_IDLE: &str = "db_pool_idle_connections";
pub(crate) const UNMATCHED_ROUTE: &str = "unmatched";

const HTTP_BUCKETS: &[f64] = &[
    0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0,
];

static METRICS: OnceLock<PrometheusHandle> = OnceLock::new();

/// Subscriber жив до конца процесса. Провайдер нужен, чтобы при остановке
/// дослать пачку спанов.
pub struct Telemetry {
    provider: Option<SdkTracerProvider>,
}

impl Telemetry {
    pub fn shutdown(mut self) {
        self.shutdown_inner();
    }

    fn shutdown_inner(&mut self) {
        if let Some(provider) = self.provider.take()
            && let Err(error) = provider.shutdown()
        {
            tracing::warn!(%error, "trace shutdown failed");
        }
    }
}

impl Drop for Telemetry {
    fn drop(&mut self) {
        self.shutdown_inner();
    }
}

/// Инициализирует глобальный subscriber для `tracing`.
/// `RUST_LOG`, если задан, имеет приоритет над конфигом.
pub fn init(settings: &Settings) -> anyhow::Result<Telemetry> {
    let service = service_name(&settings.telemetry.service_name)?;
    let endpoint = match settings.telemetry.otlp_endpoint.as_deref() {
        Some(raw) => traces_endpoint(raw)?,
        None => None,
    };

    let provider = endpoint
        .as_deref()
        .map(|endpoint| install_traces(service, endpoint))
        .transpose()?;

    let filter =
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(&settings.log.level));
    let format = match settings.log.format {
        LogFormat::Json => tracing_subscriber::fmt::layer()
            .json()
            .flatten_event(true)
            .boxed(),
        LogFormat::Pretty => tracing_subscriber::fmt::layer().boxed(),
    };
    let traces = provider
        .as_ref()
        .map(|provider| OpenTelemetryLayer::new(provider.tracer(service.to_owned())).boxed());

    tracing_subscriber::registry()
        .with(filter)
        .with(traces)
        .with(format)
        .init();

    if let Some(endpoint) = &endpoint {
        tracing::info!(%endpoint, service, "exporting traces");
    }
    Ok(Telemetry { provider })
}

fn install_traces(service: &str, endpoint: &str) -> anyhow::Result<SdkTracerProvider> {
    use opentelemetry_otlp::WithExportConfig;

    let exporter = opentelemetry_otlp::SpanExporter::builder()
        .with_http()
        .with_endpoint(endpoint)
        .with_protocol(opentelemetry_otlp::Protocol::HttpBinary)
        .with_timeout(Duration::from_secs(5))
        .build()
        .map_err(|error| anyhow::anyhow!("otlp exporter: {error}"))?;

    let environment = std::env::var("APP_ENV").unwrap_or_else(|_| "local".to_owned());
    let resource = Resource::builder()
        .with_service_name(service.to_owned())
        .with_attribute(opentelemetry::KeyValue::new(
            "service.version",
            env!("CARGO_PKG_VERSION"),
        ))
        .with_attribute(opentelemetry::KeyValue::new(
            "deployment.environment",
            environment,
        ))
        .build();

    let provider = SdkTracerProvider::builder()
        .with_batch_exporter(exporter)
        .with_resource(resource)
        .build();

    opentelemetry::global::set_text_map_propagator(TraceContextPropagator::new());
    opentelemetry::global::set_tracer_provider(provider.clone());
    Ok(provider)
}

pub(crate) fn metrics_handle() -> &'static PrometheusHandle {
    METRICS.get_or_init(|| {
        let handle = PrometheusBuilder::new()
            .with_recommended_naming(true)
            .set_buckets_for_metric(Matcher::Full(HTTP_DURATION.to_owned()), HTTP_BUCKETS)
            .expect("http duration buckets are not empty")
            .install_recorder()
            .expect("install prometheus recorder");

        metrics::describe_counter!(HTTP_REQUESTS, "HTTP responses by method, route and status");
        metrics::describe_histogram!(HTTP_DURATION, "HTTP request duration in seconds");
        metrics::describe_gauge!(WEBSOCKETS, "Open WebSocket connections on this process");
        metrics::describe_gauge!(DB_POOL, "Postgres connections in the pool, idle and in use");
        metrics::describe_gauge!(DB_POOL_IDLE, "Idle Postgres connections in the pool");
        metrics::gauge!(WEBSOCKETS).set(0.0);
        handle
    })
}

pub(crate) fn render() -> String {
    metrics_handle().render()
}

pub(crate) fn observe_pool(size: u32, idle: usize) {
    let _ = metrics_handle();
    metrics::gauge!(DB_POOL).set(f64::from(size));
    metrics::gauge!(DB_POOL_IDLE).set(idle as f64);
}

pub(crate) fn socket_opened() {
    let _ = metrics_handle();
    metrics::gauge!(WEBSOCKETS).increment(1.0);
}

pub(crate) fn socket_closed() {
    let _ = metrics_handle();
    metrics::gauge!(WEBSOCKETS).decrement(1.0);
}

/// Родительский спан из `traceparent`, если заголовок валидный.
pub(crate) fn remote_parent(headers: &axum::http::HeaderMap) -> Option<opentelemetry::Context> {
    use opentelemetry::trace::TraceContextExt;

    let context = opentelemetry::global::get_text_map_propagator(|propagator| {
        propagator.extract(&HeaderExtractor(headers))
    });
    context.span().span_context().is_valid().then_some(context)
}

struct HeaderExtractor<'a>(&'a axum::http::HeaderMap);

impl Extractor for HeaderExtractor<'_> {
    fn get(&self, key: &str) -> Option<&str> {
        self.0.get(key).and_then(|value| value.to_str().ok())
    }

    fn keys(&self) -> Vec<&str> {
        self.0.keys().map(|key| key.as_str()).collect()
    }
}

fn service_name(raw: &str) -> anyhow::Result<&str> {
    let name = raw.trim();
    if name.is_empty() || name.chars().any(char::is_control) {
        anyhow::bail!("telemetry.service_name must be a non-empty name");
    }
    Ok(name)
}

/// Пустая строка выключает экспорт. Иначе это базовый URL коллектора:
/// к нему добавляется `/v1/traces`, если пути ещё нет.
fn traces_endpoint(raw: &str) -> anyhow::Result<Option<String>> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Ok(None);
    }
    if raw
        .chars()
        .any(|c| c.is_whitespace() || c == '?' || c == '#' || c == '\\')
    {
        anyhow::bail!("telemetry.otlp_endpoint must be an http(s) URL without a query");
    }
    let Some((scheme, rest)) = raw.split_once("://") else {
        anyhow::bail!("telemetry.otlp_endpoint must start with http:// or https://");
    };
    if scheme != "http" && scheme != "https" {
        anyhow::bail!("telemetry.otlp_endpoint scheme must be http or https");
    }
    if rest.is_empty() || rest.starts_with('/') {
        anyhow::bail!("telemetry.otlp_endpoint needs a host");
    }
    let (authority, path) = match rest.split_once('/') {
        Some((authority, path)) => (authority, format!("/{path}")),
        None => (rest, String::new()),
    };
    if authority.is_empty() || authority.contains('@') || authority.starts_with(':') {
        anyhow::bail!("telemetry.otlp_endpoint needs a host and must not include credentials");
    }
    if authority.contains("::") && !authority.starts_with('[') {
        anyhow::bail!("telemetry.otlp_endpoint IPv6 host must be in brackets");
    }
    let path = path.trim_end_matches('/');
    let url = if path.is_empty() {
        format!("{scheme}://{authority}/v1/traces")
    } else if path.ends_with("/v1/traces") {
        format!("{scheme}://{authority}{path}")
    } else {
        format!("{scheme}://{authority}{path}/v1/traces")
    };
    Ok(Some(url))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn traces_endpoint_appends_signal_path() {
        let cases = [
            ("http://tempo:4318", Some("http://tempo:4318/v1/traces")),
            ("http://tempo:4318/", Some("http://tempo:4318/v1/traces")),
            (
                "http://tempo:4318/v1/traces",
                Some("http://tempo:4318/v1/traces"),
            ),
            (
                "https://otel.example/otlp/",
                Some("https://otel.example/otlp/v1/traces"),
            ),
            (
                "  http://127.0.0.1:4318  ",
                Some("http://127.0.0.1:4318/v1/traces"),
            ),
            ("http://[::1]:4318", Some("http://[::1]:4318/v1/traces")),
            ("", None),
            ("   ", None),
        ];
        for (raw, expected) in cases {
            assert_eq!(traces_endpoint(raw).unwrap().as_deref(), expected, "{raw}");
        }
        for bad in [
            "tempo:4318",
            "ftp://tempo:4318",
            "http://",
            "http:///v1/traces",
            "http://user:pass@tempo:4318",
            "http://tempo:4318?x=1",
            "http://tempo:4318#frag",
            "http://::1:4318",
        ] {
            assert!(traces_endpoint(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn service_name_rejects_empty() {
        assert!(service_name("voicechach").is_ok());
        assert!(service_name("  ").is_err());
        assert!(service_name("bad\nname").is_err());
    }

    #[test]
    fn otlp_is_off_unless_configured() {
        let settings = Settings::load().expect("config");
        assert_eq!(settings.telemetry.service_name, "voicechach");
        assert!(settings.telemetry.otlp_endpoint.is_none());
    }
}
