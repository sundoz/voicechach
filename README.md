# voicechach

Голосовой и текстовый чат: сервер на Rust (axum, tokio, sqlx, Postgres, Redis) и веб-клиент.

- [Тестирование кандидата v0.1.0](docs/RELEASE-0.1.0.md)
- План по этапам: [docs/ROADMAP.md](docs/ROADMAP.md)

## Быстрый старт

```bash
cp .env.example .env
make deps     # Postgres и Redis в docker compose
make run      # http://localhost:8080/health/ready
make web      # клиент, http://localhost:5173
make check    # fmt + clippy + тесты
```

Для запуска API и баз в Docker используйте `docker compose up --build`.

## Файлы

`make deps` поднимает ещё и Garage на порту 9000, бакет `voicechach`.
Чтобы `make run` подписывал ссылки, задайте переменные. Публичный адрес —
тот, который откроет браузер. Для Vite это сам клиент: прокси `/voicechach`
отдаёт объект в Garage, и загрузка остаётся на том же origin.

```bash
export APP__STORAGE__ENDPOINT=http://127.0.0.1:5173
export APP__STORAGE__INTERNAL_ENDPOINT=http://127.0.0.1:9000
export APP__STORAGE__BUCKET=voicechach
export APP__STORAGE__REGION=us-east-1
export APP__STORAGE__ACCESS_KEY=voicechach
export APP__STORAGE__SECRET_KEY=voicechachexample-secret-key-0123456789 # example
```

Без этих переменных чат работает, а `POST /channels/{id}/attachments` и `POST /users/@me/avatar` отвечают 503.
В образ сервера те же значения уже подставлены: публичный URL указывает на Vite,
проверка объекта идёт на `http://garage:9000`. Принимаются png, jpeg, gif, webp,
txt и pdf до 8 МБ, не больше четырёх на сообщение. PUT подписывает тип и длину
и не даёт перезаписать уже загруженный объект. Незавершённых загрузок у одного
участника не больше восьми.

## Наблюдаемость

`GET /metrics` отдаёт Prometheus без авторизации. Трейсы выключены, пока не задан
адрес коллектора. Локально это Tempo из `make observe`: Grafana на
http://localhost:3000 (дашборд voicechach, анонимный просмотр), Prometheus на
http://localhost:9090, Alertmanager на http://localhost:9093. Правила: процесс
недоступен, доля 5xx выше 5%, p95 выше 1 с. Alertmanager их принимает и никуда
не отправляет. Пароль администратора Grafana в стенде — `voicechach`.

```bash
make observe
export APP__TELEMETRY__OTLP_ENDPOINT=http://127.0.0.1:4318
make run
```

В полном Compose тот же адрес уже указывает на `http://tempo:4318`. Prometheus
забирает метрики с порта 8080 на хосте, поэтому одновременно нужен один сервер:
либо `make run`, либо контейнер.

## Деплой

Стенд повторяет то, что поднимается на сервере: Postgres, Redis, Garage, API и
Caddy. Наружу открыты только HTTP и HTTPS Caddy. Клиент — собранный `web/`, не
Vite. API применяет миграции при старте. `/metrics` снаружи нет.

```bash
make deploy          # https://localhost:8443, сертификат Caddy
python3 deploy/smoke.py
make deploy-down     # остановить, тома не удалять
```

Браузер не доверяет внутреннему корню Caddy. Файл лежит в контейнере
`edge` по пути `/data/caddy/pki/authorities/local/root.crt`. Для `curl` укажите
его через `--cacert`. Секреты локального стенда — `deploy/local.env`, его
создаёт `make deploy` и в git он не попадает.

На сервере файл окружения называется `.env` и лежит рядом с `compose.yml`.
Для staging и production его собирает `deploy/init-env.sh`: перед первым
запуском замените домен и почту для Let's Encrypt. API читает готовые
`DATABASE_URL` и `REDIS_URL` из этого файла, а не собирает их сам. Два стенда на одной машине
не делят порты 80 и 443 — у второго поменяйте `HTTP_PORT`, `HTTPS_PORT` и
`SITE_ADDRESS`.

```bash
OWNER=sundoz ./deploy/init-env.sh /opt/voicechach/.env production
# SITE_ADDRESS, PUBLIC_URL, ACME_EMAIL
docker compose --env-file .env -f compose.yml up -d
```

Garage записывает ключ S3 при первом старте. Позже смена
`GARAGE_ACCESS_KEY` в env не меняет ключ в бакете. Резервное копирование и восстановление:

    ./deploy/backup.sh
    # Используйте абсолютный путь к каталогу, напечатанный backup.sh:
    RESTORE_CONFIRM=yes ./deploy/restore.sh /absolute/path/to/backup-directory

Обычный бэкап останавливает API и Garage на время копирования, затем снова их запускает.
Каталог содержит дамп Postgres, холодную копию тома одноузлового Garage (вложения и аватары,
включая метаданные) и контрольные суммы. Храните копию вне сервера; архив и резервную копию
исходного файла окружения храните защищённо и раздельно. Восстанавливайте только доверенные
архивы со своей версии Garage и той же конфигурацией хранения.

Для полного восстановления нужен новый Compose-стек с пустыми томами, прежними ключом,
секретом и именем бакета Garage в файле окружения. Запустите только Postgres
(`docker compose up -d --wait postgres` из каталога стека с правильным env-файлом), затем
вызовите `restore.sh`. Он проверит контрольные суммы и пустые хранилища, восстановит Garage и
Postgres, затем запустит API и веб-вход. При ошибке восстановления не публикуйте неполный
стек: проверьте причину и повторите с новыми пустыми томами. Не удаляйте тома рабочего стека.

Для отдельного дампа Postgres используйте `./deploy/backup.sh --sql-only`. Старый файл
`.sql` по-прежнему можно передать в `restore.sh` с `RESTORE_CONFIRM=yes`, но Garage при этом
не восстанавливается. Проверка полного восстановления на новых временных томах:
`python3 deploy/smoke.py --fresh-restore` (Docker Compose обязателен).

CI на `main` публикует `ghcr.io/<owner>/voicechach-server` и
`ghcr.io/<owner>/voicechach-edge` с тегами `main` и SHA коммита. Пакет GHCR
по умолчанию закрытый: на сервере один раз выполните `docker login ghcr.io`
или откройте пакет. Workflow Deploy в GitHub Actions копирует файлы стенда и
запускает выбранный тег. В окружениях `staging` и `production` нужны секреты
`DEPLOY_HOST`, `DEPLOY_USER`, `DEPLOY_SSH_KEY`, `DEPLOY_KNOWN_HOSTS`.
`DEPLOY_PATH` необязателен, по умолчанию `/opt/voicechach`. Файл `.env` на
сервер кладёте вы, не workflow.

Голос в этот Compose не входит.

## Голосовые каналы на локальном компьютере

Для звонков запустите API с дополнительным файлом Compose и отдельно веб-клиент.

```bash
docker compose -f docker-compose.yml -f compose.voice.yml up -d --build
npm --prefix web ci
make web
```

Откройте http://localhost:5173 в двух профилях браузера. Войдите под разными
аккаунтами, добавьте второго участника по коду приглашения и выберите один
голосовой канал. Нажмите «Войти в голосовой канал». Микрофон по умолчанию
выключен. Для проверки включите его у одного участника и разрешите доступ
в браузере. У второго участника должны появиться звук и индикатор речи.
При смене канала звонок завершится.

Если запускаете API через `make run`, поднимите только `postgres redis livekit`
той же командой Compose. Из раздела `server.environment` файла [compose.voice.yml](compose.voice.yml)
экспортируйте `APP__VOICE__URL`, `APP__VOICE__API_KEY` и `APP__VOICE__API_SECRET`.
Без них текстовый чат работает, а запрос голосового токена возвращает 503.

- `APP__VOICE__URL` задаёт адрес LiveKit для браузера.
- `APP__VOICE__CONTROL_URL` задаёт HTTP(S)-адрес RoomService для API. В Compose это `http://livekit:7880`. При запуске на хосте оставьте его незаданным, чтобы использовать адрес браузера с заменой WS(S) на HTTP(S).
- `APP__VOICE__API_KEY` и `APP__VOICE__API_SECRET` должны совпадать с учётными данными LiveKit. Для секрета нужно минимум 32 байта. Ключ подписи JWT приложения должен отличаться.

Локальный пример использует открытые тестовые ключи и loopback. Для внешнего
доступа нужны HTTPS, WSS, собственные ключи и доступные клиентам адреса ICE.
Токен для входа действует 120 секунд. Комнаты создаёт API через RoomService.
**Отключите автоматическое создание комнат** в конфигурации LiveKit
(`room.auto_create: false`, в Compose уже задано). Иначе старый билет сможет
заново создать закрытую комнату. При обновлении остановите старые экземпляры
API и завершите прежние звонки, перезапустите локальный LiveKit с новой
настройкой и запустите API с миграциями.

Если изменение роли лишает участника права слушать или говорить, API закрывает
все комнаты LiveKit этой гильдии. Участникам нужно войти заново. Новые комнаты
получают другие идентификаторы. При сбое закрытия API возвращает 503 и
сохраняет прежнюю роль. Уже закрытые звонки не восстанавливаются.
Повторный запрос обрабатывает оставшиеся комнаты.

Для проверки на локальном стенде установите `livekit==1.3.0` в окружении
Python и выполните `python load/livekit_revoke.py`. Тест создаёт пользователей
и гильдию, проверяет отключение и повторный вход со старым билетом.

### Проверка голоса через TURN

Если прямое соединение с LiveKit недоступно, WebRTC может передавать звук
через coturn. Локальный стенд принудительно включает этот режим. Клиенты
подключаются к порту 3478 на loopback, а coturn пересылает медиапакеты
только на адрес LiveKit в сети Docker `172.29.84.0/28`.

```bash
docker compose -f docker-compose.yml -f compose.voice.yml -f compose.turn.yml up -d --build
```

Для ручной проверки запустите веб-клиент как в разделе выше. Для автоматической
проверки используйте Python 3.12 и локальную тестовую базу. Каждый запуск
создаёт двух пользователей, гильдию и голосовой канал. Первый клиент отправляет
тон, второй проверяет полученные аудиокадры. Оба используют только TURN.

```bash
python3 -m venv /tmp/voice-turn
/tmp/voice-turn/bin/pip install livekit==1.3.0
/tmp/voice-turn/bin/python load/voice_turn.py udp
/tmp/voice-turn/bin/python load/voice_turn.py tcp
docker compose -f docker-compose.yml -f compose.voice.yml -f compose.turn.yml logs livekit | grep '"connectionType": "turn"'
```

Для возврата к обычному режиму остановите стенд командой
`docker compose -f docker-compose.yml -f compose.voice.yml -f compose.turn.yml down`
и запустите вариант без `compose.turn.yml`. Том PostgreSQL сохранится.

Настройки TURN опциональны и задаются вместе с настройками LiveKit.

- `APP__VOICE__TURN__URLS` содержит адреса `turn:` или `turns:` через запятую. При наличии списка он заменяет ICE-серверы из ответа LiveKit.
- `APP__VOICE__TURN__SECRET` совпадает с `static-auth-secret` coturn. Используйте отдельный случайный секрет длиной от 32 байт. API выдаёт временные данные на один час после проверки доступа к каналу. Для нового подключения после истечения срока нужно заново войти в звонок.
- `APP__VOICE__TURN__RELAY_ONLY` по умолчанию выключен. Значение `true` исключает прямые ICE-кандидаты клиента.

В примере нет TLS, используются тестовые секреты. Для внешней сети нужны доступные
адреса TURN и SFU, настройка портов, TLS и отдельная проверка за NAT.

### Голос на Rust и str0m

В этом режиме отдельный процесс `voice` пересылает Opus без декодирования.
LiveKit не нужен. Для локального запуска на Linux или macOS из корня проекта
выполните команды в одном терминале. Путь к сокету должен совпадать у обоих процессов.

```bash
make deps
cargo build --workspace
export APP__SFU_SOCKET="$(mktemp -d)/voice.sock"
export VOICE_IP=127.0.0.1
target/debug/voice & voice_pid=$!
target/debug/server & api_pid=$!
VITE_VOICE_BACKEND=str0m npm --prefix web run dev
# После остановки Vite
kill "$api_pid" "$voice_pid"
```

Откройте один голосовой канал под разными аккаунтами. При входе микрофон
выключен. Если клиент работает на другом устройстве, укажите в `VOICE_IP`
конкретный доступный ему IP интерфейса сервера. Для запуска без TURN нужны прямой UDP и защищённый
контекст браузера (localhost или HTTPS). Для проверки на одном компьютере с
несколькими сетевыми интерфейсами можно указать его LAN-адрес вместо loopback.

Для автоматической проверки запустите в другом терминале следующие команды.
Сценарий создаёт в локальной базе три аккаунта и гильдию, проверяет получение
двух аудиодорожек и работу текстового сокета после выхода из звонка.

```bash
python3 -m venv /tmp/voice-sfu
/tmp/voice-sfu/bin/pip install aiortc==1.17.2 websockets==17.4
/tmp/voice-sfu/bin/python load/voice_sfu.py
```

Протокол использует уже авторизованный `/ws`. В `voice_offer` передаются
UUID вызова `id`, `channel_id` и `sdp` с собранными ICE-кандидатами. Первая
аудиолиния отправляет микрофон, ещё три принимают звук остальных участников
(MID 0–3). API проверяет VIEW_CHANNEL и передаёт право SEND_MESSAGES процессу
`voice` через приватный Unix-сокет. Ответ `voice_answer` содержит SDP и
`can_speak`. Сервер игнорирует звук слушателей без права говорить.
`voice_leave` с тем же `id` освобождает место. При потере управляющего соединения
звонок завершается. Для повторного входа нажмите кнопку подключения.

Кадр `voice_members` содержит список подключённых участников этой комнаты.
SFU использует уровень звука из RTP (RFC 6464), порог −45 dBov и задержку
выключения индикатора 400 мс. Клиенты без расширения уровня звука слышны,
но индикатор для них не загорается. Список отправляется только при изменении.

Одна комната поддерживает четыре места и один вход на пользователя.
Для всех экземпляров API одной установки нужен один процесс SFU.
LiveKit остаётся вариантом по умолчанию. Управляющий Unix-сокет доверяет
API, запускайте его в приватном каталоге.

Для str0m API проверяет права после согласования соединения и затем каждые
две секунды. Если участник потерял доступ к каналу или право передавать
звук, API закрывает его соединение с SFU. При ошибке проверки или ожидании
БД дольше секунды звонок также завершается. Если право слушать осталось,
можно войти снова без микрофона. Для получения новых прав нужен повторный вход.

### Проверка str0m за NAT

На Linux с Docker Compose, Python 3.12, Node 24, Chrome или Chromium
и установленным Rust используйте отдельную локальную тестовую базу.
Остановите ранее запущенные API, Vite, SFU и coturn. Тест создаёт аккаунты,
гильдии и каналы. Ему нужны свободные порты 3478, 5173 и 8080.

```bash
make deps
cargo build --workspace
npm --prefix web ci
python3 -m venv /tmp/voice-sfu
/tmp/voice-sfu/bin/pip install -r load/requirements-sfu.txt
PATH="/tmp/voice-sfu/bin:$PATH" bash load/test_sfu.sh
```

Сценарий запускает SFU без публикации его медиапортов и coturn в подсети
Docker `172.29.84.0/28`. Клиенты на хосте получают временные данные через
`POST /channels/{channel_id}/voice/ice`. STUN проверяет изменение адреса
на границе сети. Три клиента обмениваются звуком через TURN по UDP, затем
по TCP. Две сессии Chromium проверяют интерфейс с синтетическими микрофонами.
Стенд проверяет NAT между хостом и контейнерами. Для проверки маршрута через
двух провайдеров понадобятся внешний сервер и клиенты из этих сетей.

Для своего coturn задайте `APP__SFU_TURN__URLS`, `APP__SFU_TURN__SECRET`
и при необходимости `APP__SFU_TURN__RELAY_ONLY=true` вместе с `APP__SFU_SOCKET`.
Формат адресов и секрета такой же, как в варианте с LiveKit. Адрес из
`VOICE_IP` должен быть доступен с ретранслятора. Разрешите coturn пересылку
только на SFU. Локальный стенд генерирует одноразовый секрет перед запуском.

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
| POST | `/users/@me/avatar` | `{content_type, size_bytes}` → ссылка на загрузку png, jpeg, gif или webp до 2 МБ |
| POST | `/users/@me/avatar/complete` | `{id, content_type, size_bytes}` после PUT → пользователь с `avatar_url` |
| DELETE | `/users/@me/avatar` | убрать картинку профиля. Старый объект удаляется после истечения ссылки, смена приходит событием `AVATAR_UPDATE` |
| POST | `/guilds` | `{name}` → гильдия, создатель становится владельцем |
| GET | `/guilds` | гильдии текущего пользователя |
| GET | `/dms` | личные диалоги: собеседник и число непрочитанных |
| POST | `/dms` | `{username}` → открыть диалог с пользователем или вернуть уже открытый |
| POST | `/guilds/join` | `{invite_code}` → вступить (повторно — тот же ответ) |
| GET | `/guilds/{guild_id}` | одна гильдия, только для участника |
| GET, POST | `/guilds/{guild_id}/channels` | каналы; создать может тот, у кого `MANAGE_CHANNELS` |
| GET, POST | `/guilds/{guild_id}/roles` | роли; маска прав — `permissions` |
| PATCH | `/guilds/{guild_id}/roles/{role_id}` | `{permissions}` |
| POST | `/guilds/{guild_id}/members/{user_id}/roles` | `{role_id}` → 204 |
| GET, POST | `/channels/{channel_id}/messages` | история (`?before&limit`) и новое сообщение |
| PATCH, DELETE | `/channels/{channel_id}/messages/{message_id}` | правка автором, удаление автором или с `MANAGE_MESSAGES` |
| POST | `/channels/{channel_id}/voice` | токен LiveKit для одного канала. Для прослушивания нужен VIEW_CHANNEL, для микрофона также SEND_MESSAGES |
| GET | `/openapi.json` | OpenAPI этой части API |
| GET | `/ws` | WebSocket: первым кадром `identify`, дальше подписка на канал |
| GET | `/health/live`, `/health/ready` | проверки для оркестратора: live — процесс, ready — Postgres и Redis |
| GET | `/metrics` | Prometheus: запросы, задержка, сокеты, пул Postgres |

События и presence идут через Redis (`APP__REDIS__URL`, префикс ключей `APP__REDIS__KEY_PREFIX`). Регистрация, вход и новые сообщения ограничены token bucket: ответ `429` с кодом `rate_limited`. Короткий прогон: `k6 run load/messages.js`.

Каждый WebSocket продлевает запись в Redis каждые 15 секунд. После аварии API
запись истекает через 45 секунд с последнего продления. Любой работающий
экземпляр убирает просроченные записи раз в пять секунд и при запуске.
Другие вкладки пользователя сохраняют статус онлайн.

После восстановления подписки Redis сервер отправляет открытым сокетам
кадр `resync` со списком присутствующих. Веб-клиент повторно загружает
историю активного канала. Redis Pub/Sub не воспроизводит пропущенные события.

При переходе на эту версию обновите все экземпляры API одновременно.
Новые ключи `<prefix>:v2:leases`, `<prefix>:v2:counts` и `<prefix>:v2:names`
не используют старые счётчики. Старые ключи автоматически не удаляются.

## Структура

```
web/                  клиент (React, Vite): вход, серверы, каналы, личные диалоги, сообщения
crates/server/        HTTP API
  config/             default.toml, production.toml
  src/
    main.rs           точка входа
    app.rs            роутер, middleware, graceful shutdown
    config.rs         загрузка настроек
    error.rs          AppError → JSON-ответ
    state.rs          AppState (пул БД)
    telemetry.rs      логи, /metrics, трейсы OTLP
    extract.rs        ValidJson: JSON + валидация
    auth/             пароли, JWT, refresh-сессии, экстрактор AuthUser
    users/            модель пользователя, репозиторий, /users/@me
    chat/             гильдии, роли, каналы, сообщения
    gateway/          WebSocket и Redis: события, «печатает…», presence, лимиты
    openapi.rs        GET /openapi.json
    routes/           сборка роутера, health
  tests/              интеграционные тесты
load/                 k6: отправка сообщений
deploy/               стенд Caddy, бэкап, Garage, Prometheus, Tempo, Grafana
compose.observe.yml   локальный стек наблюдаемости
migrations/           SQL-миграции sqlx
.sqlx/                офлайн-схема для проверки запросов без БД
```
