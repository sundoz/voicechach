//! SQL текстового чата. Никакой проверки прав: это делает service.

use chrono::{DateTime, Utc};
use sqlx::{PgExecutor, PgPool};
use uuid::Uuid;

use super::{
    Access, Channel, DirectChannel, DirectUser, Guild, Mention, Message, Reaction, Role, Unread,
};

struct MessageRow {
    id: Uuid,
    channel_id: Uuid,
    author_id: Uuid,
    author_username: String,
    content: String,
    reply_to: Option<Uuid>,
    created_at: DateTime<Utc>,
    edited_at: Option<DateTime<Utc>>,
    author_avatar_key: Option<String>,
    author_avatar_type: Option<String>,
    mentions_everyone: bool,
}

impl From<MessageRow> for Message {
    fn from(row: MessageRow) -> Self {
        Self {
            id: row.id,
            channel_id: row.channel_id,
            author_id: row.author_id,
            author_username: row.author_username,
            content: row.content,
            reply_to: row.reply_to,
            created_at: row.created_at,
            edited_at: row.edited_at,
            attachments: Vec::new(),
            reactions: Vec::new(),
            mentions: Vec::new(),
            author_avatar_url: None,
            author_avatar_key: row.author_avatar_key,
            author_avatar_type: row.author_avatar_type,
            mentions_everyone: row.mentions_everyone,
        }
    }
}

pub(crate) struct AttachmentRow {
    pub id: Uuid,
    pub message_id: Uuid,
    pub filename: String,
    pub content_type: String,
    pub size_bytes: i64,
    pub object_key: String,
}

pub(crate) struct PendingAttachment {
    pub size_bytes: i64,
    pub object_key: String,
    pub content_type: String,
}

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

/// Все изменения ролей гильдии берут одну блокировку до чтения прав.
/// NO KEY UPDATE совместима с проверками внешних ключей при входе в гильдию.
pub async fn lock_roles(db: &mut sqlx::PgConnection, guild_id: Uuid) -> sqlx::Result<()> {
    sqlx::query("SELECT id FROM guilds WHERE id = $1 FOR NO KEY UPDATE")
        .bind(guild_id)
        .fetch_optional(db)
        .await?;
    Ok(())
}

/// `None`, если пользователь не участник. Иначе владелец он или нет и сумма прав ролей.
pub async fn member_access(
    db: &mut sqlx::PgConnection,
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
    .fetch_optional(&mut *db)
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

/// One snapshot per delivery. A subscriber may have lost access since
/// subscribing. Do not cache this decision across messages.
pub(crate) async fn can_receive(db: &PgPool, user: Uuid, channel: Uuid) -> sqlx::Result<bool> {
    sqlx::query_scalar(
        r#"
        SELECT EXISTS (
            SELECT 1 FROM channels c
            JOIN channel_recipients cr ON cr.channel_id = c.id
            WHERE c.id = $1 AND c.kind = 'dm' AND cr.user_id = $2
            UNION ALL
            SELECT 1 FROM channels c
            JOIN guilds g ON g.id = c.guild_id
            JOIN guild_members m ON m.guild_id = g.id AND m.user_id = $2
            WHERE c.id = $1 AND c.kind = 'text' AND (
                g.owner_id = $2 OR EXISTS (
                    SELECT 1 FROM member_roles mr
                    JOIN roles r ON r.id = mr.role_id
                    WHERE mr.guild_id = g.id AND mr.user_id = $2
                      AND (r.permissions & $3) <> 0
                )
            )
        )
        "#,
    )
    .bind(channel)
    .bind(user)
    .bind(super::VIEW_CHANNEL)
    .fetch_one(db)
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
    let rows = if let Some(before) = before {
        sqlx::query_as!(
            MessageRow,
            r#"
            SELECT m.id, m.channel_id, m.author_id, u.username AS author_username,
                   m.content, m.reply_to, m.created_at, m.edited_at,
                   u.avatar_key AS author_avatar_key, u.avatar_type AS author_avatar_type,
                   m.mentions_everyone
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
        .await?
    } else {
        sqlx::query_as!(
            MessageRow,
            r#"
            SELECT m.id, m.channel_id, m.author_id, u.username AS author_username,
                   m.content, m.reply_to, m.created_at, m.edited_at,
                   u.avatar_key AS author_avatar_key, u.avatar_type AS author_avatar_type,
                   m.mentions_everyone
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
        .await?
    };
    Ok(rows.into_iter().map(Message::from).collect())
}

pub async fn find_message(
    db: impl PgExecutor<'_>,
    channel_id: Uuid,
    message_id: Uuid,
) -> sqlx::Result<Option<Message>> {
    Ok(sqlx::query_as!(
        MessageRow,
        r#"
        SELECT m.id, m.channel_id, m.author_id, u.username AS author_username,
               m.content, m.reply_to, m.created_at, m.edited_at,
               u.avatar_key AS author_avatar_key, u.avatar_type AS author_avatar_type,
               m.mentions_everyone
        FROM messages m
        JOIN users u ON u.id = m.author_id
        WHERE m.channel_id = $1 AND m.id = $2 AND m.deleted_at IS NULL
        "#,
        channel_id,
        message_id,
    )
    .fetch_optional(db)
    .await?
    .map(Message::from))
}

pub async fn insert_message(
    db: impl PgExecutor<'_>,
    id: Uuid,
    channel_id: Uuid,
    author_id: Uuid,
    content: &str,
    reply_to: Option<Uuid>,
    mentions_everyone: bool,
) -> sqlx::Result<()> {
    sqlx::query!(
        r#"
        INSERT INTO messages (id, channel_id, author_id, content, reply_to, mentions_everyone)
        VALUES ($1, $2, $3, $4, $5, $6)
        "#,
        id,
        channel_id,
        author_id,
        content,
        reply_to,
        mentions_everyone,
    )
    .execute(db)
    .await?;
    Ok(())
}

pub async fn update_message(
    db: impl PgExecutor<'_>,
    message_id: Uuid,
    content: &str,
    mentions_everyone: bool,
) -> sqlx::Result<()> {
    sqlx::query!(
        r#"
        UPDATE messages
        SET content = $2, edited_at = now(), mentions_everyone = $3
        WHERE id = $1 AND deleted_at IS NULL
        "#,
        message_id,
        content,
        mentions_everyone,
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

pub struct NewAttachment<'a> {
    pub id: Uuid,
    pub channel_id: Uuid,
    pub uploader_id: Uuid,
    pub filename: &'a str,
    pub content_type: &'a str,
    pub size_bytes: i64,
    pub object_key: &'a str,
}

pub async fn insert_attachment(
    db: impl PgExecutor<'_>,
    file: NewAttachment<'_>,
) -> sqlx::Result<()> {
    sqlx::query!(
        r#"
        INSERT INTO attachments (
            id, channel_id, uploader_id, filename, content_type, size_bytes, object_key
        )
        VALUES ($1, $2, $3, $4, $5, $6, $7)
        "#,
        file.id,
        file.channel_id,
        file.uploader_id,
        file.filename,
        file.content_type,
        file.size_bytes,
        file.object_key,
    )
    .execute(db)
    .await?;
    Ok(())
}

pub async fn pending_attachments(
    db: impl PgExecutor<'_>,
    channel_id: Uuid,
    uploader_id: Uuid,
    ids: &[Uuid],
) -> sqlx::Result<Vec<PendingAttachment>> {
    sqlx::query_as!(
        PendingAttachment,
        r#"
        SELECT size_bytes, object_key, content_type
        FROM attachments
        WHERE id = ANY($1)
          AND channel_id = $2
          AND uploader_id = $3
          AND message_id IS NULL
        "#,
        ids,
        channel_id,
        uploader_id,
    )
    .fetch_all(db)
    .await
}

pub async fn count_pending_uploads(
    db: impl PgExecutor<'_>,
    uploader_id: Uuid,
) -> sqlx::Result<i64> {
    let row = sqlx::query!(
        r#"
        SELECT COUNT(*) AS "count!"
        FROM attachments
        WHERE uploader_id = $1 AND message_id IS NULL
        "#,
        uploader_id,
    )
    .fetch_one(db)
    .await?;
    Ok(row.count)
}

pub async fn claim_attachments(
    db: impl PgExecutor<'_>,
    message_id: Uuid,
    channel_id: Uuid,
    uploader_id: Uuid,
    ids: &[Uuid],
) -> sqlx::Result<u64> {
    let result = sqlx::query!(
        r#"
        UPDATE attachments
        SET message_id = $1
        WHERE id = ANY($2)
          AND channel_id = $3
          AND uploader_id = $4
          AND message_id IS NULL
        "#,
        message_id,
        ids,
        channel_id,
        uploader_id,
    )
    .execute(db)
    .await?;
    Ok(result.rows_affected())
}

pub async fn list_attachments(
    db: impl PgExecutor<'_>,
    message_ids: &[Uuid],
) -> sqlx::Result<Vec<AttachmentRow>> {
    sqlx::query_as!(
        AttachmentRow,
        r#"
        SELECT id, message_id AS "message_id!", filename, content_type, size_bytes, object_key
        FROM attachments
        WHERE message_id = ANY($1)
        ORDER BY id
        "#,
        message_ids,
    )
    .fetch_all(db)
    .await
}

pub async fn message_has_attachment(
    db: impl PgExecutor<'_>,
    message_id: Uuid,
) -> sqlx::Result<bool> {
    let row = sqlx::query!(
        "SELECT EXISTS(SELECT 1 FROM attachments WHERE message_id = $1) AS present",
        message_id,
    )
    .fetch_one(db)
    .await?;
    Ok(row.present.unwrap_or(false))
}

pub async fn add_reaction(
    db: impl PgExecutor<'_>,
    message_id: Uuid,
    user_id: Uuid,
    emoji: &str,
) -> sqlx::Result<()> {
    sqlx::query!(
        r#"
        INSERT INTO reactions (message_id, user_id, emoji)
        VALUES ($1, $2, $3)
        ON CONFLICT DO NOTHING
        "#,
        message_id,
        user_id,
        emoji,
    )
    .execute(db)
    .await?;
    Ok(())
}

pub async fn remove_reaction(
    db: impl PgExecutor<'_>,
    message_id: Uuid,
    user_id: Uuid,
    emoji: &str,
) -> sqlx::Result<()> {
    sqlx::query!(
        "DELETE FROM reactions WHERE message_id = $1 AND user_id = $2 AND emoji = $3",
        message_id,
        user_id,
        emoji,
    )
    .execute(db)
    .await?;
    Ok(())
}

struct ReactionRow {
    message_id: Uuid,
    user_id: Uuid,
    emoji: String,
}

pub async fn list_reactions(
    db: impl PgExecutor<'_>,
    message_ids: &[Uuid],
) -> sqlx::Result<Vec<(Uuid, Reaction)>> {
    let rows = sqlx::query_as!(
        ReactionRow,
        r#"
        SELECT message_id, user_id, emoji
        FROM reactions
        WHERE message_id = ANY($1)
        ORDER BY emoji, created_at, user_id
        "#,
        message_ids,
    )
    .fetch_all(db)
    .await?;
    let mut grouped: Vec<(Uuid, Reaction)> = Vec::new();
    for row in rows {
        if let Some((_, reaction)) = grouped
            .iter_mut()
            .rev()
            .find(|(id, reaction)| *id == row.message_id && reaction.emoji == row.emoji)
        {
            reaction.users.push(row.user_id);
        } else {
            grouped.push((
                row.message_id,
                Reaction {
                    emoji: row.emoji,
                    users: vec![row.user_id],
                },
            ));
        }
    }
    Ok(grouped)
}

struct MentionRow {
    message_id: Uuid,
    user_id: Uuid,
    username: String,
}

pub async fn list_mentions(
    db: impl PgExecutor<'_>,
    message_ids: &[Uuid],
) -> sqlx::Result<Vec<(Uuid, Mention)>> {
    let rows = sqlx::query_as!(
        MentionRow,
        r#"
        SELECT mm.message_id, mm.user_id, u.username
        FROM message_mentions mm
        JOIN users u ON u.id = mm.user_id
        WHERE mm.message_id = ANY($1)
        ORDER BY u.username
        "#,
        message_ids,
    )
    .fetch_all(db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| {
            (
                row.message_id,
                Mention {
                    user_id: row.user_id,
                    username: row.username,
                },
            )
        })
        .collect())
}

pub async fn mention_members(
    db: impl PgExecutor<'_>,
    guild_id: Uuid,
    names: &[String],
) -> sqlx::Result<Vec<Uuid>> {
    let rows = sqlx::query!(
        r#"
        SELECT u.id
        FROM users u
        JOIN guild_members m ON m.user_id = u.id
        WHERE m.guild_id = $1 AND lower(u.username) = ANY($2)
        "#,
        guild_id,
        names,
    )
    .fetch_all(db)
    .await?;
    Ok(rows.into_iter().map(|row| row.id).collect())
}

pub async fn replace_mentions(
    db: &mut sqlx::PgConnection,
    message_id: Uuid,
    user_ids: &[Uuid],
) -> sqlx::Result<()> {
    sqlx::query!(
        "DELETE FROM message_mentions WHERE message_id = $1",
        message_id,
    )
    .execute(&mut *db)
    .await?;
    if user_ids.is_empty() {
        return Ok(());
    }
    sqlx::query!(
        r#"
        INSERT INTO message_mentions (message_id, user_id)
        SELECT $1, member_id FROM unnest($2::uuid[]) AS member_id
        "#,
        message_id,
        user_ids,
    )
    .execute(&mut *db)
    .await?;
    Ok(())
}

pub async fn list_unreads(
    db: impl PgExecutor<'_>,
    guild_id: Uuid,
    user_id: Uuid,
) -> sqlx::Result<Vec<Unread>> {
    sqlx::query_as!(
        Unread,
        r#"
        SELECT c.id AS channel_id,
               COUNT(m.id) FILTER (
                   WHERE m.deleted_at IS NULL
                     AND m.author_id <> $2
                     AND (
                         rs.last_read_message_id IS NULL
                         OR m.id > rs.last_read_message_id
                     )
               ) AS "count!"
        FROM channels c
        LEFT JOIN read_states rs ON rs.channel_id = c.id AND rs.user_id = $2
        LEFT JOIN messages m ON m.channel_id = c.id
        WHERE c.guild_id = $1 AND c.kind = 'text'
        GROUP BY c.id
        HAVING COUNT(m.id) FILTER (
            WHERE m.deleted_at IS NULL
              AND m.author_id <> $2
              AND (
                  rs.last_read_message_id IS NULL
                  OR m.id > rs.last_read_message_id
              )
        ) > 0
        ORDER BY c.id
        "#,
        guild_id,
        user_id,
    )
    .fetch_all(db)
    .await
}

/// Сдвигает курсор только вперёд. Повтор более старого id ничего не меняет.
pub async fn advance_read(
    db: impl PgExecutor<'_>,
    user_id: Uuid,
    channel_id: Uuid,
    message_id: Uuid,
) -> sqlx::Result<()> {
    sqlx::query!(
        r#"
        INSERT INTO read_states (user_id, channel_id, last_read_message_id)
        VALUES ($1, $2, $3)
        ON CONFLICT (user_id, channel_id) DO UPDATE
        SET last_read_message_id = EXCLUDED.last_read_message_id
        WHERE read_states.last_read_message_id < EXCLUDED.last_read_message_id
        "#,
        user_id,
        channel_id,
        message_id,
    )
    .execute(db)
    .await?;
    Ok(())
}

struct DirectRow {
    id: Uuid,
    peer_id: Uuid,
    peer_username: String,
    peer_avatar_key: Option<String>,
    peer_avatar_type: Option<String>,
    unread: i64,
}

struct NamedUser {
    id: Uuid,
    username: String,
    avatar_key: Option<String>,
    avatar_type: Option<String>,
}

fn named_user(row: NamedUser) -> DirectUser {
    DirectUser {
        id: row.id,
        username: row.username,
        avatar_url: None,
        avatar_key: row.avatar_key,
        avatar_type: row.avatar_type,
    }
}

pub async fn find_named_user(
    db: impl PgExecutor<'_>,
    id: Uuid,
) -> sqlx::Result<Option<DirectUser>> {
    Ok(sqlx::query_as!(
        NamedUser,
        "SELECT id, username, avatar_key, avatar_type FROM users WHERE id = $1",
        id,
    )
    .fetch_optional(db)
    .await?
    .map(named_user))
}

pub async fn find_named_user_by_username(
    db: impl PgExecutor<'_>,
    username: &str,
) -> sqlx::Result<Option<DirectUser>> {
    Ok(sqlx::query_as!(
        NamedUser,
        r#"
        SELECT id, username, avatar_key, avatar_type
        FROM users WHERE lower(username) = lower($1)
        "#,
        username,
    )
    .fetch_optional(db)
    .await?
    .map(named_user))
}

pub async fn is_recipient(
    db: impl PgExecutor<'_>,
    channel_id: Uuid,
    user_id: Uuid,
) -> sqlx::Result<bool> {
    let row = sqlx::query!(
        r#"
        SELECT EXISTS(
            SELECT 1 FROM channel_recipients
            WHERE channel_id = $1 AND user_id = $2
        ) AS "member!"
        "#,
        channel_id,
        user_id,
    )
    .fetch_one(db)
    .await?;
    Ok(row.member)
}

/// Один и тот же диалог для пары. Транзакция держит блокировку, чтобы два
/// одновременных открытия не создали два канала.
pub async fn open_direct_channel(
    db: &PgPool,
    user_id: Uuid,
    peer_id: Uuid,
) -> sqlx::Result<(Uuid, bool)> {
    let mut tx = db.begin().await?;
    let (first, second) = if user_id < peer_id {
        (user_id, peer_id)
    } else {
        (peer_id, user_id)
    };
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(format!("{first}/{second}"))
        .execute(&mut *tx)
        .await?;
    if let Some(existing) = find_direct(&mut *tx, user_id, peer_id).await? {
        tx.commit().await?;
        return Ok((existing.id, false));
    }
    let id = Uuid::now_v7();
    sqlx::query!(
        r#"
        INSERT INTO channels (id, guild_id, kind, name, position)
        VALUES ($1, $2, 'dm', '', 0)
        "#,
        id,
        None::<Uuid>,
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query!(
        r#"
        INSERT INTO channel_recipients (channel_id, user_id)
        VALUES ($1, $2), ($1, $3)
        "#,
        id,
        user_id,
        peer_id,
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok((id, true))
}

async fn find_direct(
    db: impl PgExecutor<'_>,
    user_id: Uuid,
    peer_id: Uuid,
) -> sqlx::Result<Option<Channel>> {
    sqlx::query_as!(
        Channel,
        r#"
        SELECT c.id, c.guild_id, c.kind, c.name, c.position
        FROM channels c
        JOIN channel_recipients mine ON mine.channel_id = c.id AND mine.user_id = $1
        JOIN channel_recipients theirs ON theirs.channel_id = c.id AND theirs.user_id = $2
        WHERE c.kind = 'dm'
          AND (SELECT COUNT(*) FROM channel_recipients r WHERE r.channel_id = c.id) = 2
        LIMIT 1
        "#,
        user_id,
        peer_id,
    )
    .fetch_optional(db)
    .await
}

pub async fn list_directs(
    db: impl PgExecutor<'_>,
    user_id: Uuid,
) -> sqlx::Result<Vec<DirectChannel>> {
    let rows = sqlx::query_as!(
        DirectRow,
        r#"
        SELECT c.id,
               u.id AS peer_id,
               u.username AS peer_username,
               u.avatar_key AS peer_avatar_key,
               u.avatar_type AS peer_avatar_type,
               (
                   SELECT COUNT(m.id) FILTER (
                       WHERE m.deleted_at IS NULL
                         AND m.author_id <> $1
                         AND (
                             rs.last_read_message_id IS NULL
                             OR m.id > rs.last_read_message_id
                         )
                   )
                   FROM messages m
                   LEFT JOIN read_states rs ON rs.channel_id = c.id AND rs.user_id = $1
                   WHERE m.channel_id = c.id
               ) AS "unread!"
        FROM channels c
        JOIN channel_recipients mine ON mine.channel_id = c.id AND mine.user_id = $1
        JOIN channel_recipients theirs ON theirs.channel_id = c.id AND theirs.user_id <> $1
        JOIN users u ON u.id = theirs.user_id
        WHERE c.kind = 'dm'
        ORDER BY COALESCE(
            (
                SELECT MAX(m.created_at)
                FROM messages m
                WHERE m.channel_id = c.id AND m.deleted_at IS NULL
            ),
            c.created_at
        ) DESC, c.id DESC
        "#,
        user_id,
    )
    .fetch_all(db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| DirectChannel {
            id: row.id,
            peer: DirectUser {
                id: row.peer_id,
                username: row.peer_username,
                avatar_url: None,
                avatar_key: row.peer_avatar_key,
                avatar_type: row.peer_avatar_type,
            },
            unread: row.unread,
        })
        .collect())
}

pub async fn mention_recipients(
    db: impl PgExecutor<'_>,
    channel_id: Uuid,
    names: &[String],
) -> sqlx::Result<Vec<Uuid>> {
    let rows = sqlx::query!(
        r#"
        SELECT u.id
        FROM channel_recipients r
        JOIN users u ON u.id = r.user_id
        WHERE r.channel_id = $1 AND lower(u.username) = ANY($2)
        "#,
        channel_id,
        names,
    )
    .fetch_all(db)
    .await?;
    Ok(rows.into_iter().map(|row| row.id).collect())
}

pub async fn search_messages(
    db: impl PgExecutor<'_>,
    guild_id: Uuid,
    pattern: &str,
    limit: i64,
) -> sqlx::Result<Vec<Message>> {
    let rows = sqlx::query_as!(
        MessageRow,
        r#"
        SELECT m.id, m.channel_id, m.author_id, u.username AS author_username,
               m.content, m.reply_to, m.created_at, m.edited_at,
               u.avatar_key AS author_avatar_key, u.avatar_type AS author_avatar_type,
               m.mentions_everyone
        FROM messages m
        JOIN channels c ON c.id = m.channel_id
        JOIN users u ON u.id = m.author_id
        WHERE c.guild_id = $1
          AND c.kind = 'text'
          AND m.deleted_at IS NULL
          AND m.content ILIKE $2 ESCAPE '\'
        ORDER BY m.id DESC
        LIMIT $3
        "#,
        guild_id,
        pattern,
        limit,
    )
    .fetch_all(db)
    .await?;
    Ok(rows.into_iter().map(Message::from).collect())
}
