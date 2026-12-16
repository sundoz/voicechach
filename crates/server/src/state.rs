use std::{sync::Arc, time::Duration};

use anyhow::Context;
use sqlx::{PgPool, postgres::PgPoolOptions};

use crate::{auth::jwt::Jwt, config::Settings, gateway::Hub};

/// Общее состояние, доступное всем хендлерам через `State<AppState>`.
/// Клонируется на каждый запрос, поэтому внутри только дешёвые
/// для клонирования вещи (`PgPool` и `Arc` — это счётчики ссылок).
#[derive(Clone)]
pub struct AppState {
    pub db: PgPool,
    pub jwt: Arc<Jwt>,
    pub refresh_ttl: chrono::Duration,
    /// События и presence. Несколько процессов делят один Redis.
    pub gateway: Hub,
    pub voice: Option<Arc<crate::config::VoiceSettings>>,
    pub sfu_turn: Option<Arc<crate::config::TurnSettings>>,
    pub sfu_socket: Option<std::path::PathBuf>,
    pub storage: Option<Arc<crate::storage::Store>>,
}

impl AppState {
    pub async fn new(settings: &Settings) -> anyhow::Result<Self> {
        // connect_lazy: сервер стартует даже если БД ещё не готова,
        // а /health/ready честно покажет, что она недоступна.
        let db = PgPoolOptions::new()
            .max_connections(settings.database.max_connections)
            .acquire_timeout(Duration::from_secs(3))
            .connect_lazy(&settings.database.url)
            .context("invalid database url")?;
        Self::with_pool(db, settings).await
    }

    /// Отдельный конструктор нужен тестам: `sqlx::test` сам создаёт пул
    /// к свежей временной базе.
    pub async fn with_pool(db: PgPool, settings: &Settings) -> anyhow::Result<Self> {
        let auth = &settings.auth;
        if let Some(v) = &settings.voice {
            anyhow::ensure!(
                (v.url.starts_with("ws://") || v.url.starts_with("wss://"))
                    && !v.api_key.is_empty()
                    && v.api_secret.len() >= 32
                    && v.api_secret != auth.jwt_secret,
                "voice requires a WebSocket URL, API key and distinct secret of at least 32 bytes"
            );
        }
        if settings.sfu_turn.is_some() {
            anyhow::ensure!(
                settings.sfu_socket.is_some(),
                "sfu_turn requires sfu_socket"
            );
        }
        if let Some(storage) = &settings.storage {
            crate::storage::validate(storage)?;
        }
        for turn in [
            settings.sfu_turn.as_ref(),
            settings.voice.as_ref().and_then(|v| v.turn.as_ref()),
        ]
        .into_iter()
        .flatten()
        {
            anyhow::ensure!(
                !turn.urls.is_empty() && turn.urls.iter().all(|url| valid_turn_url(url)),
                "TURN configuration requires TURN URIs"
            );
            anyhow::ensure!(
                turn.secret.len() >= 32
                    && turn.secret != auth.jwt_secret
                    && settings
                        .voice
                        .as_ref()
                        .is_none_or(|v| v.api_secret != turn.secret),
                "TURN requires a distinct secret of at least 32 bytes"
            );
        }
        let storage = match &settings.storage {
            Some(storage) => Some(Arc::new(
                crate::storage::Store::connect(storage)
                    .await
                    .context("storage")?,
            )),
            None => None,
        };
        Ok(Self {
            db,
            voice: settings.voice.clone().map(Arc::new),
            sfu_turn: settings.sfu_turn.clone().map(Arc::new),
            sfu_socket: settings.sfu_socket.clone(),
            storage,
            jwt: Arc::new(Jwt::new(
                &auth.jwt_secret,
                chrono::Duration::seconds(auth.access_token_ttl_secs),
            )?),
            refresh_ttl: chrono::Duration::days(auth.refresh_token_ttl_days),
            gateway: Hub::connect(
                &settings.redis.url,
                &settings.redis.key_prefix,
                &settings.rate_limit,
            )
            .await
            .context("redis")?,
        })
    }

    pub async fn run_migrations(&self) -> anyhow::Result<()> {
        sqlx::migrate!("../../migrations")
            .run(&self.db)
            .await
            .context("failed to run migrations")?;
        tracing::info!("migrations applied");
        Ok(())
    }
}

// A malformed entry makes RTCPeerConnection reject the whole ICE configuration.
fn valid_turn_url(url: &str) -> bool {
    let Some((scheme @ ("turn" | "turns"), rest)) = url.split_once(':') else {
        return false;
    };
    let authority = match rest.split_once('?') {
        None => rest,
        Some((host, "transport=tcp")) => host,
        Some((host, "transport=udp")) if scheme == "turn" => host,
        _ => return false,
    };
    if authority.contains(['@', '/', '#', '%']) {
        return false;
    }
    let Ok(addr) = authority.parse::<axum::http::uri::Authority>() else {
        return false;
    };
    let host = addr.host();
    !host.is_empty() && (authority == host || addr.port_u16().is_some_and(|port| port > 0))
}

#[test]
fn validate_turn_servers() {
    for valid in [
        "turn:localhost",
        "turn:[::1]:3478?transport=udp",
        "turns:example.org:5349?transport=tcp",
    ] {
        assert!(valid_turn_url(valid), "{valid}");
    }
    for bad in [
        "turn://host",
        "turn:host:70000",
        "turn:host:0",
        "turn:host/path",
        "turn:user@host",
        "turn:host?transport=http",
        "turns:host?transport=udp",
        "turn:?transport=tcp",
    ] {
        assert!(!valid_turn_url(bad), "{bad}");
    }
}
