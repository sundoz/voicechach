//! Рассылка и presence через Redis. Несколько процессов подписываются на один
//! канал, локальный `broadcast` только раздаёт кадры сокетам этого процесса.
//!
//! Упавший процесс не вызывает `leave`. Лишняя единица в счётчике
//! сохраняется и после повторного входа. Уборки по таймауту нет.

use std::{
    collections::HashMap,
    sync::{Arc, LazyLock},
    time::Duration,
};

use anyhow::Context;
use redis::AsyncCommands;
use tokio::sync::{broadcast, oneshot};
use uuid::Uuid;

use super::{Dispatch, Presence, PresenceStatus};

const CAPACITY: usize = 256;
use crate::{config::RateLimitSettings, error::AppError};

const JOIN_SRC: &str = r#"
local n = redis.call('INCR', KEYS[1])
redis.call('HSET', KEYS[2], ARGV[1], ARGV[2])
return n
"#;

const LEAVE_SRC: &str = r#"
local name = redis.call('HGET', KEYS[2], ARGV[1]) or ''
if redis.call('EXISTS', KEYS[1]) == 0 then
  redis.call('HDEL', KEYS[2], ARGV[1])
  return '0'
end
local n = redis.call('DECR', KEYS[1])
if n <= 0 then
  redis.call('DEL', KEYS[1])
  redis.call('HDEL', KEYS[2], ARGV[1])
  return '1:' .. name
end
return '0'
"#;

// Токены пишем строкой: Redis превратил бы число Lua в целое и съел бы дробный остаток.
const TAKE_SRC: &str = r#"
local capacity = tonumber(ARGV[1])
local per_ms = tonumber(ARGV[2])
local clock = redis.call('TIME')
local now = clock[1] * 1000 + math.floor(clock[2] / 1000)
local cost = 1
local data = redis.call('HMGET', KEYS[1], 'tokens', 'ts')
local tokens = tonumber(data[1])
local ts = tonumber(data[2])
if tokens == nil or ts == nil then
  tokens = capacity
  ts = now
end
now = math.max(now, ts)
local elapsed = now - ts
tokens = math.min(capacity, tokens + elapsed * per_ms)
local ok = 0
if tokens >= cost then
  tokens = tokens - cost
  ok = 1
end
redis.call('HSET', KEYS[1], 'tokens', tostring(tokens), 'ts', tostring(now))
redis.call('PEXPIRE', KEYS[1], math.ceil(capacity / per_ms))
return ok
"#;

static JOIN: LazyLock<redis::Script> = LazyLock::new(|| redis::Script::new(JOIN_SRC));
static LEAVE: LazyLock<redis::Script> = LazyLock::new(|| redis::Script::new(LEAVE_SRC));
static TAKE: LazyLock<redis::Script> = LazyLock::new(|| redis::Script::new(TAKE_SRC));

#[derive(Clone)]
pub struct Hub {
    events: broadcast::Sender<Dispatch>,
    commands: redis::aio::ConnectionManager,
    prefix: String,
    limits: RateLimitSettings,
    // Последняя копия Hub обрывает подписку.
    _listener: Arc<Listener>,
}

struct Listener(tokio::task::JoinHandle<()>);

impl Drop for Listener {
    fn drop(&mut self) {
        self.0.abort();
    }
}

impl Hub {
    pub async fn connect(
        url: &str,
        prefix: &str,
        limits: &RateLimitSettings,
    ) -> anyhow::Result<Self> {
        let prefix = prefix.trim();
        anyhow::ensure!(!prefix.is_empty(), "redis key prefix is empty");
        let client = redis::Client::open(url).context("invalid redis url")?;
        let commands = client
            .get_connection_manager()
            .await
            .context("redis connection")?;
        let (events, _) = broadcast::channel(CAPACITY);
        let (ready_tx, ready_rx) = oneshot::channel();
        let listener_events = events.clone();
        let channel = format!("{prefix}:events");
        let handle = tokio::spawn(async move {
            listen(client, channel, listener_events, ready_tx).await;
        });
        let listener = Arc::new(Listener(handle));
        match ready_rx.await {
            Ok(Ok(())) => Ok(Self {
                events,
                commands,
                prefix: prefix.to_owned(),
                limits: limits.clone(),
                _listener: listener,
            }),
            Ok(Err(error)) => anyhow::bail!("redis subscribe: {error}"),
            Err(_) => anyhow::bail!("redis listener stopped before subscribe"),
        }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Dispatch> {
        self.events.subscribe()
    }

    pub async fn publish(&self, event: Dispatch) {
        let Ok(payload) = serde_json::to_string(&event) else {
            return;
        };
        let mut conn = self.commands.clone();
        let published: redis::RedisResult<i64> = redis::cmd("PUBLISH")
            .arg(self.events_channel())
            .arg(payload)
            .query_async(&mut conn)
            .await;
        if let Err(error) = published {
            tracing::warn!(%error, "redis publish failed");
        }
    }

    /// `true`, если это первое соединение пользователя среди всех процессов.
    pub async fn join(&self, user_id: Uuid, username: &str) -> anyhow::Result<bool> {
        let count_key = self.count_key(user_id);
        let names_key = self.names_key();
        let mut conn = self.commands.clone();
        let mut call = JOIN.key(&count_key);
        call.key(&names_key).arg(user_id.to_string()).arg(username);
        let n: i64 = call
            .invoke_async(&mut conn)
            .await
            .context("presence join")?;
        Ok(n == 1)
    }

    /// Имя, если это было последнее соединение и пользователя нужно показать оффлайн.
    pub async fn leave(&self, user_id: Uuid) -> anyhow::Result<Option<String>> {
        let count_key = self.count_key(user_id);
        let names_key = self.names_key();
        let mut conn = self.commands.clone();
        let mut call = LEAVE.key(&count_key);
        call.key(&names_key).arg(user_id.to_string());
        let flag: String = call
            .invoke_async(&mut conn)
            .await
            .context("presence leave")?;
        Ok(flag
            .strip_prefix("1:")
            .filter(|name| !name.is_empty())
            .map(str::to_owned))
    }

    pub async fn online(&self) -> anyhow::Result<Vec<Presence>> {
        let mut conn = self.commands.clone();
        let names: HashMap<String, String> = conn
            .hgetall(self.names_key())
            .await
            .context("presence list")?;
        let mut people = Vec::with_capacity(names.len());
        for (id, username) in names {
            let Ok(user_id) = Uuid::parse_str(&id) else {
                continue;
            };
            people.push(Presence {
                user_id,
                username,
                status: PresenceStatus::Online,
            });
        }
        Ok(people)
    }

    pub async fn ping(&self) -> anyhow::Result<()> {
        let mut conn = self.commands.clone();
        let pong: String = redis::cmd("PING")
            .query_async(&mut conn)
            .await
            .context("redis ping")?;
        anyhow::ensure!(pong == "PONG", "redis ping");
        Ok(())
    }

    pub async fn allow_auth(&self, login: &str) -> Result<(), AppError> {
        self.take(
            &format!("auth:{}", login.to_lowercase()),
            self.limits.auth_burst,
            self.limits.auth_per_minute,
        )
        .await
    }

    pub async fn allow_messages(&self, user_id: Uuid) -> Result<(), AppError> {
        self.take(
            &format!("msg:{user_id}"),
            self.limits.messages_burst,
            self.limits.messages_per_minute,
        )
        .await
    }

    pub async fn allow_search(&self, user_id: Uuid) -> Result<(), AppError> {
        self.take(
            &format!("search:{user_id}"),
            self.limits.search_burst,
            self.limits.search_per_minute,
        )
        .await
    }

    async fn take(&self, bucket: &str, capacity: u32, per_minute: u32) -> Result<(), AppError> {
        if capacity == 0 || per_minute == 0 {
            return Ok(());
        }
        let per_ms = format!("{}", per_minute as f64 / 60_000.0);
        let key = self.limit_key(bucket);
        let mut conn = self.commands.clone();
        let mut call = TAKE.key(&key);
        call.arg(capacity.to_string()).arg(&per_ms);
        let ok: i64 = call
            .invoke_async(&mut conn)
            .await
            .map_err(|error| AppError::Unavailable(format!("redis: {error}")))?;
        if ok == 1 {
            Ok(())
        } else {
            Err(AppError::RateLimited)
        }
    }

    fn events_channel(&self) -> String {
        format!("{}:events", self.prefix)
    }

    fn names_key(&self) -> String {
        format!("{}:presence", self.prefix)
    }

    fn count_key(&self, user_id: Uuid) -> String {
        format!("{}:n:{user_id}", self.prefix)
    }

    fn limit_key(&self, bucket: &str) -> String {
        format!("{}:rl:{bucket}", self.prefix)
    }
}

async fn listen(
    client: redis::Client,
    channel: String,
    events: broadcast::Sender<Dispatch>,
    ready: oneshot::Sender<Result<(), redis::RedisError>>,
) {
    let mut ready = Some(ready);
    loop {
        match subscribe_once(&client, &channel, &events, &mut ready).await {
            Ok(()) => tracing::warn!(channel, "redis subscription ended"),
            Err(error) => {
                if let Some(tx) = ready.take() {
                    let _ = tx.send(Err(error));
                    return;
                }
                tracing::warn!(%error, channel, "redis subscription failed");
            }
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

async fn subscribe_once(
    client: &redis::Client,
    channel: &str,
    events: &broadcast::Sender<Dispatch>,
    ready: &mut Option<oneshot::Sender<Result<(), redis::RedisError>>>,
) -> redis::RedisResult<()> {
    let mut pubsub = client.get_async_pubsub().await?;
    pubsub.subscribe(channel).await?;
    if let Some(tx) = ready.take() {
        let _ = tx.send(Ok(()));
    }
    let mut incoming = pubsub.on_message();
    while let Some(message) = futures_util::StreamExt::next(&mut incoming).await {
        let payload: String = match message.get_payload() {
            Ok(payload) => payload,
            Err(error) => {
                tracing::debug!(%error, "skipped redis payload");
                continue;
            }
        };
        match serde_json::from_str::<Dispatch>(&payload) {
            Ok(event) => {
                let _ = events.send(event);
            }
            Err(error) => tracing::debug!(%error, "skipped redis event"),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn slow_bucket_survives_until_refill() {
        let settings = crate::config::Settings::load().unwrap();
        let hub = Hub::connect(
            &settings.redis.url,
            &Uuid::now_v7().to_string(),
            &settings.rate_limit,
        )
        .await
        .unwrap();
        for _ in 0..3 {
            hub.take("slow", 3, 1).await.unwrap();
        }
        assert!(matches!(
            hub.take("slow", 3, 1).await,
            Err(AppError::RateLimited)
        ));
        let ttl: i64 = hub
            .commands
            .clone()
            .pttl(hub.limit_key("slow"))
            .await
            .unwrap();
        assert!((170_000..=180_001).contains(&ttl), "ttl={ttl}");
    }
}
