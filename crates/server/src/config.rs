use serde::Deserialize;

/// Конфигурация приложения. Источники (по возрастанию приоритета):
/// 1. `config/default.toml`
/// 2. `config/<APP_ENV>.toml` (например, `production`)
/// 3. переменные окружения `APP__SECTION__KEY`
#[derive(Debug, Clone, Deserialize)]
pub struct Settings {
    pub server: ServerSettings,
    pub database: DatabaseSettings,
    pub redis: RedisSettings,
    pub rate_limit: RateLimitSettings,
    pub log: LogSettings,
    #[serde(default)]
    pub telemetry: TelemetrySettings,
    pub auth: AuthSettings,
    #[serde(default)]
    pub voice: Option<VoiceSettings>,
    pub sfu_turn: Option<TurnSettings>,
    pub sfu_socket: Option<std::path::PathBuf>,
    /// Пусто — загрузка файлов отвечает 503, процесс всё равно стартует.
    #[serde(default)]
    pub storage: Option<StorageSettings>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ServerSettings {
    pub host: String,
    pub port: u16,
    pub request_timeout_secs: u64,
    pub cors_origins: Vec<String>,
}

impl ServerSettings {
    pub fn addr(&self) -> String {
        format!("{}:{}", self.host, self.port)
    }
}

#[derive(Clone, Deserialize)]
pub struct RedisSettings {
    pub url: String,
    pub key_prefix: String,
}

impl std::fmt::Debug for RedisSettings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RedisSettings")
            .field("url", &redact_redis_url(&self.url))
            .field("key_prefix", &self.key_prefix)
            .finish()
    }
}

fn redact_redis_url(url: &str) -> String {
    let Some(scheme) = url.find("://") else {
        return url.to_owned();
    };
    let rest = &url[scheme + 3..];
    let Some(at) = rest.find('@') else {
        return url.to_owned();
    };
    if rest[..at].contains(':') {
        format!("{}://[redacted]@{}", &url[..scheme], &rest[at + 1..])
    } else {
        url.to_owned()
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct RateLimitSettings {
    pub auth_per_minute: u32,
    pub auth_burst: u32,
    pub messages_per_minute: u32,
    pub messages_burst: u32,
    pub search_per_minute: u32,
    pub search_burst: u32,
}

#[derive(Debug, Clone, Deserialize)]
pub struct DatabaseSettings {
    pub url: String,
    pub max_connections: u32,
    pub run_migrations: bool,
}

#[derive(Clone, Deserialize)]
pub struct AuthSettings {
    pub jwt_secret: String,
    pub access_token_ttl_secs: i64,
    pub refresh_token_ttl_days: i64,
}

// Debug реализован вручную, чтобы секрет не утёк в логи через `{:?}`.
impl std::fmt::Debug for AuthSettings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AuthSettings")
            .field("jwt_secret", &"[redacted]")
            .field("access_token_ttl_secs", &self.access_token_ttl_secs)
            .field("refresh_token_ttl_days", &self.refresh_token_ttl_days)
            .finish()
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct LogSettings {
    pub level: String,
    pub format: LogFormat,
}

#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum LogFormat {
    Pretty,
    Json,
}

/// Метрики включены всегда. `otlp_endpoint` пустой — трейсы никуда не шлём.
#[derive(Debug, Clone, Deserialize)]
pub struct TelemetrySettings {
    #[serde(default = "default_service_name")]
    pub service_name: String,
    #[serde(default)]
    pub otlp_endpoint: Option<String>,
}

fn default_service_name() -> String {
    "voicechach".to_owned()
}

impl Default for TelemetrySettings {
    fn default() -> Self {
        Self {
            service_name: default_service_name(),
            otlp_endpoint: None,
        }
    }
}

impl Settings {
    pub fn load() -> Result<Self, config::ConfigError> {
        let env = std::env::var("APP_ENV").unwrap_or_else(|_| "local".into());
        let dir = std::env::var("APP_CONFIG_DIR")
            .unwrap_or_else(|_| concat!(env!("CARGO_MANIFEST_DIR"), "/config").to_string());

        config::Config::builder()
            .add_source(config::File::with_name(&format!("{dir}/default")))
            .add_source(config::File::with_name(&format!("{dir}/{env}")).required(false))
            .add_source(
                config::Environment::with_prefix("APP")
                    .prefix_separator("__")
                    .separator("__")
                    .list_separator(",")
                    .with_list_parse_key("server.cors_origins")
                    .with_list_parse_key("voice.turn.urls")
                    .with_list_parse_key("sfu_turn.urls")
                    .try_parsing(true),
            )
            .build()?
            .try_deserialize()
    }
}

#[derive(Clone, Deserialize)]
pub struct VoiceSettings {
    pub control_url: Option<String>,
    pub url: String,
    pub api_key: String,
    pub api_secret: String,
    pub turn: Option<TurnSettings>,
}

#[derive(Clone, Deserialize)]
pub struct TurnSettings {
    pub urls: Vec<String>,
    pub secret: String,
    #[serde(default)]
    pub relay_only: bool,
}

impl std::fmt::Debug for VoiceSettings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("VoiceSettings([redacted])")
    }
}

impl std::fmt::Debug for TurnSettings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("TurnSettings([redacted])")
    }
}

#[derive(Clone, Deserialize)]
pub struct StorageSettings {
    /// URL, который откроет браузер. Попадает в подпись как Host.
    pub endpoint: String,
    /// URL, с которого сервер делает HEAD. По умолчанию совпадает с `endpoint`.
    #[serde(default)]
    pub internal_endpoint: Option<String>,
    pub bucket: String,
    pub region: String,
    pub access_key: String,
    pub secret_key: String,
}

impl std::fmt::Debug for StorageSettings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StorageSettings")
            .field("endpoint", &self.endpoint)
            .field("internal_endpoint", &self.internal_endpoint)
            .field("bucket", &self.bucket)
            .field("region", &self.region)
            .field("access_key", &self.access_key)
            .field("secret_key", &"[redacted]")
            .finish()
    }
}
