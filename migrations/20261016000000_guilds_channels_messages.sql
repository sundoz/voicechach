-- Этап 2: гильдии, роли, каналы и сообщения.
-- id везде UUIDv7, его генерирует приложение. ЛС (kind = dm, guild_id NULL)
-- и получатели канала заведены заранее, API для них появится позже.

CREATE TABLE guilds (
    id          UUID PRIMARY KEY,
    name        TEXT NOT NULL,
    owner_id    UUID NOT NULL REFERENCES users (id),
    invite_code TEXT NOT NULL,
    created_at  TIMESTAMPTZ NOT NULL DEFAULT now(),
    CONSTRAINT guilds_invite_code_key UNIQUE (invite_code)
);

CREATE TABLE roles (
    id          UUID PRIMARY KEY,
    guild_id    UUID NOT NULL REFERENCES guilds (id) ON DELETE CASCADE,
    name        TEXT NOT NULL,
    permissions BIGINT NOT NULL,
    position    INT NOT NULL,
    -- (id, guild_id) нужен внешнему ключу member_roles, чтобы роль
    -- нельзя было назначить участнику чужой гильдии.
    UNIQUE (id, guild_id),
    CONSTRAINT roles_guild_name_key UNIQUE (guild_id, name)
);

CREATE TABLE guild_members (
    guild_id  UUID NOT NULL REFERENCES guilds (id) ON DELETE CASCADE,
    user_id   UUID NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    joined_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (guild_id, user_id)
);

-- Список гильдий пользователя не покрывается первичным ключом (guild_id, user_id).
CREATE INDEX guild_members_user_id_idx ON guild_members (user_id);

CREATE TABLE member_roles (
    guild_id UUID NOT NULL,
    user_id  UUID NOT NULL,
    role_id  UUID NOT NULL,
    PRIMARY KEY (guild_id, user_id, role_id),
    FOREIGN KEY (guild_id, user_id)
        REFERENCES guild_members (guild_id, user_id) ON DELETE CASCADE,
    FOREIGN KEY (role_id, guild_id)
        REFERENCES roles (id, guild_id) ON DELETE CASCADE
);

CREATE TABLE channels (
    id         UUID PRIMARY KEY,
    guild_id   UUID REFERENCES guilds (id) ON DELETE CASCADE,
    kind       TEXT NOT NULL,
    name       TEXT NOT NULL,
    position   INT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    CONSTRAINT channels_kind_chk CHECK (
        (kind = 'dm' AND guild_id IS NULL)
        OR (kind IN ('text', 'voice') AND guild_id IS NOT NULL)
    )
);

CREATE INDEX channels_guild_id_idx ON channels (guild_id);

CREATE TABLE channel_recipients (
    channel_id UUID NOT NULL REFERENCES channels (id) ON DELETE CASCADE,
    user_id    UUID NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    PRIMARY KEY (channel_id, user_id)
);

CREATE TABLE messages (
    id         UUID PRIMARY KEY,
    channel_id UUID NOT NULL REFERENCES channels (id) ON DELETE CASCADE,
    author_id  UUID NOT NULL REFERENCES users (id),
    content    TEXT NOT NULL,
    reply_to   UUID REFERENCES messages (id) ON DELETE SET NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    edited_at  TIMESTAMPTZ,
    deleted_at TIMESTAMPTZ
);

-- Курсорная пагинация: WHERE channel_id = $1 AND id < $cursor ORDER BY id DESC.
CREATE INDEX messages_channel_id_id_idx ON messages (channel_id, id DESC);
