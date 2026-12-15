# Roadmap: voicechach

Бэкенд голосового и текстового чата на Rust. Каждый этап — законченный, рабочий
и задеплоенный кусок. Каждый этап учит конкретным вещам в Rust и в бэкенде.

## Целевая архитектура

```
             ┌──────────── клиент (web / mobile) ────────────┐
             │  REST (HTTPS)     WebSocket (WSS)    WebRTC   │
             └──────┬───────────────┬──────────────────┬─────┘
                    │               │                  │ UDP (SRTP)
              ┌─────▼───────────────▼─────┐      ┌─────▼──────┐
              │   api-сервер (axum)       │◄────►│ voice SFU  │
              │  auth, чаты, сообщения,   │ RPC  │ (str0m)    │
              │  WS-шлюз, сигналинг       │      └────────────┘
              └──┬──────────┬──────────┬──┘
                 │          │          │
            ┌────▼───┐ ┌────▼────┐ ┌───▼──────────┐
            │Postgres│ │  Redis  │ │ S3 (вложения)│
            │ данные │ │pub/sub, │ │   MinIO      │
            └────────┘ │presence,│ └──────────────┘
                       │rate-lim │
                       └─────────┘
  Наблюдаемость: tracing → OpenTelemetry → Grafana (Tempo/Loki/Prometheus)
```

Стек: `tokio`, `axum`, `sqlx` (Postgres), `redis`, `jsonwebtoken` + `argon2`,
`tracing` + OpenTelemetry, `str0m` (WebRTC), Docker, GitHub Actions.

## Схема данных

| Данные | Где |
|---|---|
| пользователи, серверы, каналы, сообщения, роли | Postgres |
| presence, кто в голосовом канале, «печатает…» | Redis (эфемерное) |
| файлы, аватары | S3/MinIO (в БД только метаданные) |

```
users ─┬─ sessions (refresh-токены: хэш, family_id для ротации)
       ├─ guild_members ── guilds ── roles (permissions: bigint-маска)
       │        └─ member_roles
       ├─ channel_recipients ── channels (guild_id NULL = ЛС; kind: text|voice|dm)
       └─ messages (channel_id, author_id, reply_to, edited_at, deleted_at)
              ├─ attachments
              ├─ reactions
              └─ read_states (user, channel, last_read_message_id)
```

- id — UUIDv7 (сортируются по времени): быстрые вставки, курсорная пагинация
  `WHERE channel_id = $1 AND id < $cursor ORDER BY id DESC`
- сообщения удаляются мягко (`deleted_at`)
- таблицы добавляются миграциями по этапам: 1 — users, sessions;
  2 — guilds…messages; 6 — attachments, reactions, read_states

## Этапы

### Этап 0 — Каркас ✅
- Cargo workspace, crate `server`
- Конфиг из файлов + переменных окружения (`APP__...`)
- Логирование `tracing` (pretty локально, JSON в проде)
- Единый тип ошибок → HTTP-ответы
- `/health/live`, `/health/ready` (проверка Postgres)
- Graceful shutdown, request-id, таймауты, CORS
- Пул Postgres + миграции `sqlx`
- Dockerfile (multi-stage, cargo-chef), docker-compose (Postgres, Redis)
- CI: fmt, clippy, тесты, сборка образа

**Учим:** модули, `Result`/`?`, `thiserror`, `async`/`tokio`, axum-экстракторы, `Arc`-состояние.

### Этап 1 — Пользователи и аутентификация ✅
- Регистрация / логин, пароли через `argon2`
- Access-JWT (короткий) + refresh-токены в БД с ротацией
- Экстрактор `AuthUser`, middleware
- Валидация входных данных (`validator`)
- Интеграционные тесты с реальным Postgres (`sqlx::test`)

**Учим:** трейты, `FromRequestParts`, работа с БД, тестирование.

### Этап 2 — Текстовый чат (REST) ✅
- Серверы/«гильдии» → каналы (текстовые и голосовые) → сообщения
- Участники и роли, проверка прав
- История сообщений с курсорной пагинацией
- Редактирование / удаление, OpenAPI-документация (`utoipa`, `GET /openapi.json`)

Личные сообщения в схеме есть (`channels.guild_id` пустой, `channel_recipients`), API для них ещё нет. Голосовой канал можно создать, писать в него нельзя: голос — этап 5.

**Учим:** моделирование домена, транзакции, слои (handler → service → repo).

### Этап 3 — Realtime через WebSocket ✅
- WS-шлюз `GET /ws`: аутентификация первым кадром `identify` (не query-токен), heartbeat, подписка на один текстовый канал
- События `MESSAGE_CREATE`, `MESSAGE_UPDATE`, `MESSAGE_DELETE`, `TYPING`, `PRESENCE_UPDATE`
- Fan-out через Redis pub/sub, локальный `broadcast` только доносит кадр сокетам процесса. Медленный сокет получает `lagged` и не рвёт соединение
- Presence онлайн/оффлайн в Redis

**Учим:** каналы tokio, `select!`, конкурентность, backpressure.

### Этап 4 — Горизонтальное масштабирование ✅
- Redis pub/sub: `PUBLISH` на `{prefix}:events`, каждый процесс подписан и кладёт кадр в локальный `broadcast`. Протокол сокета тот же
- Presence в Redis: счётчик соединений и имя. Второе соединение того же пользователя не повторяет online и не снимает его, пока жив хотя бы один сокет
- Token bucket на регистрацию, вход и отправку сообщений (`429`, `rate_limited`)
- Нагрузка: `k6 run load/messages.js`

Упавший процесс не вызывает `leave`, счётчик может зависнуть до следующего входа и выхода. Отдельной уборки по таймауту нет.

**Учим:** распределённые системы, идемпотентность.

### Этап 5 — Голос (в работе)

Работает [локальный вариант с LiveKit](../README.md#голосовые-каналы-на-локальном-компьютере).
API проверяет членство и права, выдаёт токен для одной комнаты. Сигналинг и
передача звука идут напрямую между клиентом и LiveKit. В клиенте есть вход,
выход, управление микрофоном и воспроизведением, список участников и индикатор речи.

Осталось для собственного SFU

- Сигналинг WebRTC через WS (offer/answer/ICE)
- Отдельный сервис `voice` — SFU на `str0m` (пересылка Opus-пакетов)
- TURN (coturn) и проверка связи через NAT

**Учим:** UDP, WebRTC, работа с бинарными протоколами, sans-IO.

### Этап 6 — Вложения и прочее
- Загрузка файлов через presigned URL в S3/MinIO
- Реакции, упоминания, непрочитанные, поиск

### Этап 7 — Наблюдаемость
- OpenTelemetry трейсы, Prometheus-метрики (`/metrics`)
- Grafana-дашборды, алерты

### Этап 8 — Деплой
- Образы в GHCR, staging + prod
- Вариант A: VPS + docker compose + Caddy (TLS)
- Вариант B: Kubernetes (Helm), managed Postgres
- Миграции при деплое, секреты, бэкапы, CD из GitHub Actions

## Клиент

Веб-клиент живёт в `web/` на React и Vite и подключается к тому API, который уже есть. Отдельного UI-kit нет: экраны на своих компонентах. Экран появляется вместе с этапом бэкенда, а не раньше.

| Этап сервера | Что появляется в клиенте |
|---|---|
| 1 | Вход, регистрация, refresh-сессия, `/users/@me`. |
| 2 | Список гильдий и каналов, история сообщений, отправка, правка и удаление своих. Контракт — `GET /openapi.json`. |
| 3 | Одно WebSocket-соединение на открытый текстовый канал: новые сообщения, «печатает…», presence. |
| 4 | При обрыве тот же сокет поднимается снова и подписывается на открытый канал. Лимит запросов показывается как «слишком часто». |
| 5, сейчас | WebRTC через LiveKit, управление звуком и индикатор речи. |
| 6 | Вложения, реакции, непрочитанные. |

Текстовый канал и сокет уже есть. CORS разрешает `http://localhost:5173`, Vite проксирует `/auth`, `/users`, `/health`, `/guilds`, `/channels`, `/openapi.json` и `/ws` на порт 8080.
