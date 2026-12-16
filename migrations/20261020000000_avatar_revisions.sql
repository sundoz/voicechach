-- Пол не даёт позднему complete вернуть уже снятую картинку.
-- Незавершённые загрузки считаются, как у вложений.
-- Снятый объект живёт, пока не истечёт подписанная ссылка.
ALTER TABLE users
    ADD COLUMN avatar_floor UUID;

CREATE TABLE avatar_uploads (
    id           UUID PRIMARY KEY,
    user_id      UUID NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    content_type TEXT NOT NULL,
    size_bytes   BIGINT NOT NULL,
    created_at   TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX avatar_uploads_user_id_idx ON avatar_uploads (user_id);

CREATE TABLE retired_avatars (
    object_key   TEXT PRIMARY KEY,
    delete_after TIMESTAMPTZ NOT NULL
);
