//! SQL текстового чата. Никакой проверки прав: это делает service.

use sqlx::{PgExecutor, PgPool};
use uuid::Uuid;

use super::{Access, Channel, Guild, Message, Role};

pub async fn insert_guild(
    db: impl PgExecutor<'_>,
    id: Uuid,
    owner_id: Uuid,
    name: &str,
    invite_code: &str,
) -> sqlx::Result<Guild> {
    sqlx::query_as!(
        Guild,
        r#"
        INSERT INTO guilds (id, name, owner_id, invite_code)
        VALUES ($1, $2, $3, $4)
        RETURNING id, name, owner_id, invite_code, created_at
        "#,
        id,
        name,
        owner_id,
        invite_code,
    )
    .fetch_one(db)
    .await
}

pub async fn insert_role(
    db: impl PgExecutor<'_>,
    id: Uuid,
    guild_id: Uuid,
    name: &str,
    permissions: i64,
    position: i32,
) -> sqlx::Result<Role> {
    sqlx::query_as!(
        Role,
        r#"
        INSERT INTO roles (id, guild_id, name, permissions, position)
        VALUES ($1, $2, $3, $4, $5)
        RETURNING id, guild_id, name, permissions, position
        "#,
        id,
        guild_id,
        name,
        permissions,
        position,
    )
    .fetch_one(db)
    .await
}

pub async fn insert_member(
    db: impl PgExecutor<'_>,
    guild_id: Uuid,
    user_id: Uuid,
) -> sqlx::Result<()> {
    sqlx::query!(
        r#"
        INSERT INTO guild_members (guild_id, user_id)
        VALUES ($1, $2)
        ON CONFLICT DO NOTHING
        "#,
        guild_id,
        user_id,
    )
    .execute(db)
    .await?;
    Ok(())
}

pub async fn assign_role(
    db: impl PgExecutor<'_>,
    guild_id: Uuid,
    user_id: Uuid,
    role_id: Uuid,
) -> sqlx::Result<()> {
    sqlx::query!(
        r#"
        INSERT INTO member_roles (guild_id, user_id, role_id)
        VALUES ($1, $2, $3)
        ON CONFLICT DO NOTHING
        "#,
        guild_id,
        user_id,
        role_id,
    )
    .execute(db)
    .await?;
    Ok(())
}

pub async fn insert_guild_channel(
    db: impl PgExecutor<'_>,
    id: Uuid,
    guild_id: Uuid,
    kind: &str,
    name: &str,
) -> sqlx::Result<Channel> {
    sqlx::query_as!(
        Channel,
        r#"
        INSERT INTO channels (id, guild_id, kind, name, position)
        VALUES (
            $1, $2, $3, $4,
            COALESCE((SELECT MAX(position) + 1 FROM channels WHERE guild_id = $2), 0)
        )
        RETURNING id, guild_id, kind, name, position
        "#,
        id,
        guild_id,
        kind,
        name,
    )
    .fetch_one(db)
    .await
}

pub async fn list_guilds(db: impl PgExecutor<'_>, user_id: Uuid) -> sqlx::Result<Vec<Guild>> {
    sqlx::query_as!(
        Guild,
        r#"
        SELECT g.id, g.name, g.owner_id, g.invite_code, g.created_at
        FROM guilds g
        JOIN guild_members m ON m.guild_id = g.id
        WHERE m.user_id = $1
        ORDER BY g.id
        "#,
        user_id,
    )
    .fetch_all(db)
    .await
}

pub async fn find_guild(db: impl PgExecutor<'_>, id: Uuid) -> sqlx::Result<Option<Guild>> {
    sqlx::query_as!(
        Guild,
        "SELECT id, name, owner_id, invite_code, created_at FROM guilds WHERE id = $1",
        id,
    )
    .fetch_optional(db)
    .await
}

pub async fn find_by_invite(
    db: impl PgExecutor<'_>,
    invite_code: &str,
) -> sqlx::Result<Option<Guild>> {
    sqlx::query_as!(
        Guild,
        r#"
        SELECT id, name, owner_id, invite_code, created_at
        FROM guilds
        WHERE invite_code = $1
        "#,
        invite_code,
    )
    .fetch_optional(db)
    .await
}

/// `None`, если пользователь не участник. Иначе владелец он или нет и сумма прав ролей.
pub async fn member_access(
    db: &PgPool,
    guild_id: Uuid,
    user_id: Uuid,
) -> sqlx::Result<Option<Access>> {
    let member = sqlx::query!(
        r#"
        SELECT g.owner_id
        FROM guild_members m
        JOIN guilds g ON g.id = m.guild_id
        WHERE m.guild_id = $1 AND m.user_id = $2
        "#,
        guild_id,
        user_id,
    )
    .fetch_optional(db)
    .await?;
    let Some(member) = member else {
        return Ok(None);
    };

    let roles = sqlx::query!(
        r#"
        SELECT r.permissions
        FROM member_roles mr
        JOIN roles r ON r.id = mr.role_id
        WHERE mr.guild_id = $1 AND mr.user_id = $2
        "#,
        guild_id,
        user_id,
    )
    .fetch_all(db)
    .await?;
    let permissions = roles.iter().fold(0, |acc, role| acc | role.permissions);
    Ok(Some(Access {
        is_owner: member.owner_id == user_id,
        permissions,
    }))
}

pub async fn list_channels(db: impl PgExecutor<'_>, guild_id: Uuid) -> sqlx::Result<Vec<Channel>> {
    sqlx::query_as!(
        Channel,
        r#"
        SELECT id, guild_id, kind, name, position
        FROM channels
        WHERE guild_id = $1
        ORDER BY position, id
        "#,
        guild_id,
    )
    .fetch_all(db)
    .await
}

pub async fn find_channel(db: impl PgExecutor<'_>, id: Uuid) -> sqlx::Result<Option<Channel>> {
    sqlx::query_as!(
        Channel,
        "SELECT id, guild_id, kind, name, position FROM channels WHERE id = $1",
        id,
    )
    .fetch_optional(db)
    .await
}

pub async fn list_roles(db: impl PgExecutor<'_>, guild_id: Uuid) -> sqlx::Result<Vec<Role>> {
    sqlx::query_as!(
        Role,
        r#"
        SELECT id, guild_id, name, permissions, position
        FROM roles
        WHERE guild_id = $1
        ORDER BY position, id
        "#,
        guild_id,
    )
    .fetch_all(db)
    .await
}

pub async fn find_role(
    db: impl PgExecutor<'_>,
    guild_id: Uuid,
    role_id: Uuid,
) -> sqlx::Result<Option<Role>> {
    sqlx::query_as!(
        Role,
        r#"
        SELECT id, guild_id, name, permissions, position
        FROM roles
        WHERE guild_id = $1 AND id = $2
        "#,
        guild_id,
        role_id,
    )
    .fetch_optional(db)
    .await
}

pub async fn find_everyone(db: impl PgExecutor<'_>, guild_id: Uuid) -> sqlx::Result<Option<Role>> {
    sqlx::query_as!(
        Role,
        r#"
        SELECT id, guild_id, name, permissions, position
        FROM roles
        WHERE guild_id = $1 AND name = $2
        "#,
        guild_id,
        super::EVERYONE_ROLE,
    )
    .fetch_optional(db)
    .await
}

pub async fn next_role_position(db: impl PgExecutor<'_>, guild_id: Uuid) -> sqlx::Result<i32> {
    let row = sqlx::query!(
        r#"
        SELECT COALESCE(MAX(position) + 1, 0) AS "position!"
        FROM roles
        WHERE guild_id = $1
        "#,
        guild_id,
    )
    .fetch_one(db)
    .await?;
    Ok(row.position)
}

pub async fn update_role_permissions(
    db: impl PgExecutor<'_>,
    guild_id: Uuid,
    role_id: Uuid,
    permissions: i64,
) -> sqlx::Result<Option<Role>> {
    sqlx::query_as!(
        Role,
        r#"
        UPDATE roles
        SET permissions = $3
        WHERE guild_id = $1 AND id = $2
        RETURNING id, guild_id, name, permissions, position
        "#,
        guild_id,
        role_id,
        permissions,
    )
    .fetch_optional(db)
    .await
}

pub async fn list_messages(
    db: impl PgExecutor<'_>,
    channel_id: Uuid,
    before: Option<Uuid>,
    limit: i64,
) -> sqlx::Result<Vec<Message>> {
    if let Some(before) = before {
        sqlx::query_as!(
            Message,
            r#"
            SELECT m.id, m.channel_id, m.author_id, u.username AS author_username,
                   m.content, m.reply_to, m.created_at, m.edited_at
            FROM messages m
            JOIN users u ON u.id = m.author_id
            WHERE m.channel_id = $1 AND m.deleted_at IS NULL AND m.id < $2
            ORDER BY m.id DESC
            LIMIT $3
            "#,
            channel_id,
            before,
            limit,
        )
        .fetch_all(db)
        .await
    } else {
        sqlx::query_as!(
            Message,
            r#"
            SELECT m.id, m.channel_id, m.author_id, u.username AS author_username,
                   m.content, m.reply_to, m.created_at, m.edited_at
            FROM messages m
            JOIN users u ON u.id = m.author_id
            WHERE m.channel_id = $1 AND m.deleted_at IS NULL
            ORDER BY m.id DESC
            LIMIT $2
            "#,
            channel_id,
            limit,
        )
        .fetch_all(db)
        .await
    }
}

pub async fn find_message(
    db: impl PgExecutor<'_>,
    channel_id: Uuid,
    message_id: Uuid,
) -> sqlx::Result<Option<Message>> {
    sqlx::query_as!(
        Message,
        r#"
        SELECT m.id, m.channel_id, m.author_id, u.username AS author_username,
               m.content, m.reply_to, m.created_at, m.edited_at
        FROM messages m
        JOIN users u ON u.id = m.author_id
        WHERE m.channel_id = $1 AND m.id = $2 AND m.deleted_at IS NULL
        "#,
        channel_id,
        message_id,
    )
    .fetch_optional(db)
    .await
}

pub async fn insert_message(
    db: impl PgExecutor<'_>,
    id: Uuid,
    channel_id: Uuid,
    author_id: Uuid,
    content: &str,
    reply_to: Option<Uuid>,
) -> sqlx::Result<()> {
    sqlx::query!(
        r#"
        INSERT INTO messages (id, channel_id, author_id, content, reply_to)
        VALUES ($1, $2, $3, $4, $5)
        "#,
        id,
        channel_id,
        author_id,
        content,
        reply_to,
    )
    .execute(db)
    .await?;
    Ok(())
}

pub async fn update_message(
    db: impl PgExecutor<'_>,
    message_id: Uuid,
    content: &str,
) -> sqlx::Result<()> {
    sqlx::query!(
        r#"
        UPDATE messages
        SET content = $2, edited_at = now()
        WHERE id = $1 AND deleted_at IS NULL
        "#,
        message_id,
        content,
    )
    .execute(db)
    .await?;
    Ok(())
}

pub async fn soft_delete(db: impl PgExecutor<'_>, message_id: Uuid) -> sqlx::Result<()> {
    sqlx::query!(
        "UPDATE messages SET deleted_at = now() WHERE id = $1 AND deleted_at IS NULL",
        message_id,
    )
    .execute(db)
    .await?;
    Ok(())
}
