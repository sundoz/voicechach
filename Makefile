.PHONY: deps down run web test lint fmt check docker migrate migration prepare observe

deps:            ## Поднять Postgres, Redis и Garage
	docker compose up -d postgres redis garage

down:            ## Остановить окружение
	docker compose down

run:             ## Запустить сервер локально
	cargo run --bin server

web:             ## Клиент на http://localhost:5173
	npm --prefix web run dev

test:            ## Тесты (DATABASE_URL включает тесты с БД)
	cargo test --all

lint:            ## Проверки как в CI
	cargo fmt --all -- --check
	cargo clippy --all-targets -- -D warnings

fmt:
	cargo fmt --all

check: lint test

docker:          ## Собрать образ
	docker build -t voicechach-server .

observe:         ## Prometheus, Tempo, Grafana и Alertmanager
	docker compose -f docker-compose.yml -f compose.observe.yml up -d prometheus tempo grafana alertmanager

migrate:         ## Применить миграции (нужен sqlx-cli)
	sqlx migrate run

migration:       ## Новая миграция: make migration name=add_guilds
	sqlx migrate add $(name)

prepare:         ## Обновить .sqlx/ после изменения SQL-запросов
	cargo sqlx prepare --workspace -- --all-targets
