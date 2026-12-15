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
        Ok(Self {
            db,
            voice: settings.voice.clone().map(Arc::new),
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
