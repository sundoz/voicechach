# voicechach

Голосовой и текстовый чат: сервер на Rust (axum, tokio, sqlx, Postgres, Redis) и веб-клиент.

- План по этапам: [docs/ROADMAP.md](docs/ROADMAP.md)

## Быстрый старт

```bash
cp .env.example .env
make deps     # Postgres и Redis в docker compose
make run      # http://localhost:8080/health/ready
make web      # клиент, http://localhost:5173
make check    # fmt + clippy + тесты
```

Полностью в Docker: `docker compose up --build`.

### Работа с БД

Нужен `sqlx-cli`: `cargo install sqlx-cli --no-default-features --features postgres,rustls`.

```bash
make migration name=add_guilds   # создать файл миграции
make migrate                     # применить
make prepare                     # после изменения SQL — обновить .sqlx/ и закоммитить
```

SQL в `query!`/`query_as!` проверяется при компиляции. Без живой БД
(CI, Docker) используется сохранённая схема из `.sqlx/` (`SQLX_OFFLINE=true`).

## API

| Метод | Путь | Описание |
|---|---|---|
| POST | `/auth/register` | `{username, email, password}` → пользователь + токены |
| POST | `/auth/login` | `{login, password}` (login = username или email) |
| POST | `/auth/refresh` | `{refresh_token}` → новая пара токенов (старый гасится) |
| POST | `/auth/logout` | `{refresh_token}` → отзыв сессии устройства |
| GET | `/users/@me` | текущий пользователь, `Authorization: Bearer <access_token>` |
| POST | `/guilds` | `{name}` → гильдия, создатель становится владельцем |
| GET | `/guilds` | гильдии текущего пользователя |
| POST | `/guilds/join` | `{invite_code}` → вступить (повторно — тот же ответ) |
| GET | `/guilds/{guild_id}` | одна гильдия, только для участника |
| GET, POST | `/guilds/{guild_id}/channels` | каналы; создать может тот, у кого `MANAGE_CHANNELS` |
| GET, POST | `/guilds/{guild_id}/roles` | роли; маска прав — `permissions` |
| PATCH | `/guilds/{guild_id}/roles/{role_id}` | `{permissions}` |
| POST | `/guilds/{guild_id}/members/{user_id}/roles` | `{role_id}` → 204 |
| GET, POST | `/channels/{channel_id}/messages` | история (`?before&limit`) и новое сообщение |
| PATCH, DELETE | `/channels/{channel_id}/messages/{message_id}` | правка автором, удаление автором или с `MANAGE_MESSAGES` |
| GET | `/openapi.json` | OpenAPI этой части API |
| GET | `/ws` | WebSocket: первым кадром `identify`, дальше подписка на канал |
| GET | `/health/live`, `/health/ready` | проверки для оркестратора: live — процесс, ready — Postgres и Redis |

События и presence идут через Redis (`APP__REDIS__URL`, префикс ключей `APP__REDIS__KEY_PREFIX`). Регистрация, вход и новые сообщения ограничены token bucket: ответ `429` с кодом `rate_limited`. Короткий прогон: `k6 run load/messages.js`.

## Структура

```
web/                  клиент (React, Vite): вход, серверы, каналы, сообщения
crates/server/        HTTP API
  config/             default.toml, production.toml
  src/
    main.rs           точка входа
    app.rs            роутер, middleware, graceful shutdown
    config.rs         загрузка настроек
    error.rs          AppError → JSON-ответ
    state.rs          AppState (пул БД)
    telemetry.rs      логирование
    extract.rs        ValidJson: JSON + валидация
    auth/             пароли, JWT, refresh-сессии, экстрактор AuthUser
    users/            модель пользователя, репозиторий, /users/@me
    chat/             гильдии, роли, каналы, сообщения
    gateway/          WebSocket и Redis: события, «печатает…», presence, лимиты
load/                 k6: отправка сообщений
    openapi.rs        GET /openapi.json
    routes/           сборка роутера, health
  tests/              интеграционные тесты
migrations/           SQL-миграции sqlx
.sqlx/                офлайн-схема для проверки запросов без БД
```
