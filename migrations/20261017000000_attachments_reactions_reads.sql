-- Этап 6: метаданные вложений, реакции, упоминания и курсор непрочитанного.
-- Сами байты лежат в S3. object_key не содержит имени файла.

CREATE TABLE attachments (
    id           UUID PRIMARY KEY,
    channel_id   UUID NOT NULL REFERENCES channels (id) ON DELETE CASCADE,
    uploader_id  UUID NOT NULL REFERENCES users (id),
    message_id   UUID REFERENCES messages (id) ON DELETE CASCADE,
    filename     TEXT NOT NULL,
    content_type TEXT NOT NULL,
    size_bytes   BIGINT NOT NULL,
    object_key   TEXT NOT NULL,
    created_at   TIMESTAMPTZ NOT NULL DEFAULT now(),
    CONSTRAINT attachments_object_key_key UNIQUE (object_key),
    CONSTRAINT attachments_size_positive CHECK (size_bytes > 0)
);

CREATE INDEX attachments_message_id_idx ON attachments (message_id);

CREATE INDEX attachments_pending_idx
    ON attachments (channel_id, uploader_id)
    WHERE message_id IS NULL;

CREATE TABLE reactions (
    message_id UUID NOT NULL REFERENCES messages (id) ON DELETE CASCADE,
    user_id    UUID NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    emoji      TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (message_id, user_id, emoji)
);

CREATE TABLE message_mentions (
    message_id UUID NOT NULL REFERENCES messages (id) ON DELETE CASCADE,
    user_id    UUID NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    PRIMARY KEY (message_id, user_id)
);

-- Курсор не ссылается на messages: сообщение можно удалить, позиция остаётся.
CREATE TABLE read_states (
    user_id               UUID NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    channel_id            UUID NOT NULL REFERENCES channels (id) ON DELETE CASCADE,
    last_read_message_id  UUID NOT NULL,
    PRIMARY KEY (user_id, channel_id)
);
