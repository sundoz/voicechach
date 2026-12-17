//! Рассылка и presence через Redis. Несколько процессов подписываются на один
//! канал, локальный `broadcast` только раздаёт кадры сокетам этого процесса.
//!
//! Каждый сокет продлевает свою запись. Любой процесс может убрать просроченные.

use std::{
    collections::HashMap,
    sync::{Arc, LazyLock},
    time::Duration,
};

use anyhow::Context;
use redis::AsyncCommands;
use tokio::sync::{broadcast, oneshot, watch};
use uuid::Uuid;

use super::{Dispatch, Presence, PresenceStatus};

const CAPACITY: usize = 256;
use crate::{config::RateLimitSettings, error::AppError};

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

static PRESENCE: LazyLock<redis::Script> =
    LazyLock::new(|| redis::Script::new(include_str!("presence.lua")));

#[derive(Clone)]
struct Registry {
    conn: redis::aio::ConnectionManager,
    prefix: String,
}

impl Registry {
    async fn apply(
        &self,
        action: &str,
        user: Uuid,
        socket: Uuid,
        name: &str,
    ) -> redis::RedisResult<usize> {
        PRESENCE
            .key(format!("{}:v2:leases", self.prefix))
            .key(format!("{}:v2:counts", self.prefix))
            .key(format!("{}:v2:names", self.prefix))
            .key(format!("{}:events", self.prefix))
            .arg(action)
            .arg(user.to_string())
            .arg(socket.to_string())
            .arg(name)
            .arg(45)
            .invoke_async(&mut self.conn.clone())
            .await
    }

    async fn sweep(&self) -> redis::RedisResult<()> {
        while self.apply("sweep", Uuid::nil(), Uuid::nil(), "").await? == 256 {
            tokio::task::yield_now().await;
        }
        Ok(())
    }
}

static TAKE: LazyLock<redis::Script> = LazyLock::new(|| redis::Script::new(TAKE_SRC));

#[derive(Clone)]
pub struct Hub {
    subscribed: watch::Receiver<bool>,
    events: broadcast::Sender<Dispatch>,
    commands: redis::aio::ConnectionManager,
    prefix: String,
    limits: RateLimitSettings,
    // Последняя копия Hub обрывает подписку.
    _listener: Arc<Listener>,
    registry: Registry,
    _sweeper: Arc<Listener>,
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
        let (status, subscribed) = watch::channel(false);
        let listener_events = events.clone();
        let channel = format!("{prefix}:events");
        let probe = commands.clone();
        let handle = tokio::spawn(async move {
            listen(client, channel, listener_events, ready_tx, status, probe).await;
        });
        let listener = Arc::new(Listener(handle));
        let registry = Registry {
            conn: commands.clone(),
            prefix: prefix.to_owned(),
        };
        registry.sweep().await?;
        let worker = registry.clone();
        let sweeper = tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(5)).await;
                if let Err(error) = worker.sweep().await {
                    tracing::warn!(%error, "presence sweep failed");
                }
            }
        });
        let sweeper = Arc::new(Listener(sweeper));
        match ready_rx.await {
            Ok(Ok(())) => Ok(Self {
                subscribed,
                events,
                commands,
                prefix: prefix.to_owned(),
                limits: limits.clone(),
                _listener: listener,
                registry,
                _sweeper: sweeper,
            }),
            Ok(Err(error)) => anyhow::bail!("redis subscribe: {error}"),
            Err(_) => anyhow::bail!("redis listener stopped before subscribe"),
        }
    }

    pub fn subscription_status(&self) -> watch::Receiver<bool> {
        let mut status = self.subscribed.clone();
        status.mark_unchanged();
        status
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

    pub async fn renew(&self, user: Uuid, socket: Uuid, name: &str) -> anyhow::Result<()> {
        self.registry.apply("renew", user, socket, name).await?;
        Ok(())
    }

    pub async fn leave(&self, user: Uuid, socket: Uuid) -> anyhow::Result<()> {
        self.registry.apply("leave", user, socket, "").await?;
        Ok(())
    }

    pub async fn online(&self) -> anyhow::Result<Vec<Presence>> {
        let mut conn = self.commands.clone();
        let names: HashMap<String, String> = conn
            .hgetall(format!("{}:v2:names", self.prefix))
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
        anyhow::ensure!(*self.subscribed.borrow(), "redis subscription offline");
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

    fn limit_key(&self, bucket: &str) -> String {
        format!("{}:rl:{bucket}", self.prefix)
    }
}

async fn listen(
    client: redis::Client,
    channel: String,
    events: broadcast::Sender<Dispatch>,
    ready: oneshot::Sender<Result<(), redis::RedisError>>,
    status: watch::Sender<bool>,
    mut probe: redis::aio::ConnectionManager,
) {
    let mut ready = Some(ready);
    loop {
        match subscribe_once(&client, &channel, &events, &mut ready, &status, &mut probe).await {
            Ok(()) => tracing::warn!(channel, "redis subscription ended"),
            Err(error) => {
                if let Some(tx) = ready.take() {
                    let _ = tx.send(Err(error));
                    return;
                }
                tracing::warn!(%error, channel, "redis subscription failed");
            }
        }
        status.send_replace(false);
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

async fn subscribe_once(
    client: &redis::Client,
    channel: &str,
    events: &broadcast::Sender<Dispatch>,
    ready: &mut Option<oneshot::Sender<Result<(), redis::RedisError>>>,
    status: &watch::Sender<bool>,
    probe: &mut redis::aio::ConnectionManager,
) -> redis::RedisResult<()> {
    let mut pubsub = client.get_async_pubsub().await?;
    pubsub.subscribe(channel).await?;
    // Pub/Sub and commands reconnect independently. The first command on a
    // stale connection may fail and trigger ConnectionManager recovery.
    let _: String = redis::cmd("PING").query_async(probe).await?;
    status.send_replace(true);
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

    #[tokio::test]
    async fn expired_socket_does_not_evict_another_instance() {
        let settings = crate::config::Settings::load().unwrap();
        let prefix = Uuid::now_v7().to_string();
        let connect = || Hub::connect(&settings.redis.url, &prefix, &settings.rate_limit);
        let first = connect().await.unwrap();
        let second = connect().await.unwrap();
        let mut events = second.subscribe();
        let user = Uuid::now_v7();
        let a = Uuid::now_v7();
        let b = Uuid::now_v7();
        first.renew(user, a, "alice").await.unwrap();
        second.renew(user, b, "alice").await.unwrap();
        second.renew(user, b, "alice").await.unwrap();
        drop(first);

        // Move Redis deadlines instead of sleeping for a full lease.
        for socket in [a, b] {
            let _: usize = second
                .commands
                .clone()
                .zadd(format!("{prefix}:v2:leases"), format!("{user}:{socket}"), 0)
                .await
                .unwrap();
            second.registry.sweep().await.unwrap();
            second.leave(user, socket).await.unwrap(); // late, duplicate close
            assert_eq!(
                second.online().await.unwrap().len(),
                usize::from(socket == a)
            );
        }
        for online in [true, false] {
            let event = tokio::time::timeout(Duration::from_secs(2), events.recv())
                .await
                .unwrap()
                .unwrap();
            let Dispatch::PresenceUpdate(person) = event else {
                panic!("expected presence")
            };
            assert_eq!(person.user_id, user);
            assert_eq!(matches!(person.status, PresenceStatus::Online), online);
        }
    }
}
