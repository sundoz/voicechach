//! Правила текстового чата. Хендлеры сюда только передают уже прочитанный ввод.

use anyhow::anyhow;
use rand::Rng;
use sqlx::PgPool;
use uuid::Uuid;

use super::{
    Access, Channel, EVERYONE_PERMISSIONS, EVERYONE_ROLE, Guild, KNOWN_PERMISSIONS,
    MANAGE_CHANNELS, MANAGE_MESSAGES, MANAGE_ROLES, Message, MessagePage, Role, SEND_MESSAGES,
    VIEW_CHANNEL, repo,
};
use crate::error::{AppError, AppResult};

const INVITE_ATTEMPTS: usize = 5;
const DEFAULT_LIMIT: i64 = 50;
const MAX_LIMIT: i64 = 100;

pub async fn create_guild(db: &PgPool, owner_id: Uuid, name: &str) -> AppResult<Guild> {
    let name = clean_name(name, "name")?;
    for attempt in 0..INVITE_ATTEMPTS {
        let mut tx = db.begin().await?;
        let guild_id = Uuid::now_v7();
        match repo::insert_guild(&mut *tx, guild_id, owner_id, &name, &invite_code()).await {
            Err(err) if is_invite_conflict(&err) => {
                if attempt + 1 == INVITE_ATTEMPTS {
                    return Err(AppError::Internal(anyhow!("invite code collision")));
                }
            }
            Err(err) => return Err(err.into()),
            Ok(guild) => {
                let role_id = Uuid::now_v7();
                repo::insert_role(
                    &mut *tx,
                    role_id,
                    guild_id,
                    EVERYONE_ROLE,
                    EVERYONE_PERMISSIONS,
                    0,
                )
                .await?;
                repo::insert_member(&mut *tx, guild_id, owner_id).await?;
                repo::assign_role(&mut *tx, guild_id, owner_id, role_id).await?;
                repo::insert_guild_channel(&mut *tx, Uuid::now_v7(), guild_id, "text", "общий")
                    .await?;
                tx.commit().await?;
                tracing::info!(%guild_id, "guild created");
                return Ok(guild);
            }
        }
    }
    Err(AppError::Internal(anyhow!("invite code collision")))
}

pub async fn list_guilds(db: &PgPool, user_id: Uuid) -> AppResult<Vec<Guild>> {
    Ok(repo::list_guilds(db, user_id).await?)
}

pub async fn join(db: &PgPool, user_id: Uuid, invite_code: &str) -> AppResult<Guild> {
    let invite_code = invite_code.trim();
    if invite_code.is_empty() {
        return Err(AppError::BadRequest("invite code is empty".into()));
    }
    let guild = repo::find_by_invite(db, invite_code)
        .await?
        .ok_or(AppError::NotFound)?;
    let mut tx = db.begin().await?;
    repo::insert_member(&mut *tx, guild.id, user_id).await?;
    let everyone = repo::find_everyone(&mut *tx, guild.id)
        .await?
        .ok_or_else(|| AppError::Internal(anyhow!("guild is missing the @everyone role")))?;
    repo::assign_role(&mut *tx, guild.id, user_id, everyone.id).await?;
    tx.commit().await?;
    Ok(guild)
}

pub async fn get_guild(db: &PgPool, user_id: Uuid, guild_id: Uuid) -> AppResult<Guild> {
    require_member(db, guild_id, user_id).await?;
    repo::find_guild(db, guild_id)
        .await?
        .ok_or(AppError::NotFound)
}

pub async fn list_channels(db: &PgPool, user_id: Uuid, guild_id: Uuid) -> AppResult<Vec<Channel>> {
    let access = require_member(db, guild_id, user_id).await?;
    require(&access, VIEW_CHANNEL)?;
    Ok(repo::list_channels(db, guild_id).await?)
}

pub async fn create_channel(
    db: &PgPool,
    user_id: Uuid,
    guild_id: Uuid,
    name: &str,
    kind: &str,
) -> AppResult<Channel> {
    let access = require_member(db, guild_id, user_id).await?;
    require(&access, MANAGE_CHANNELS)?;
    let name = clean_name(name, "name")?;
    let kind = kind.trim().to_ascii_lowercase();
    if kind != "text" && kind != "voice" {
        return Err(AppError::BadRequest("kind must be text or voice".into()));
    }
    let channel = repo::insert_guild_channel(db, Uuid::now_v7(), guild_id, &kind, &name).await?;
    tracing::info!(%guild_id, channel_id = %channel.id, %kind, "channel created");
    Ok(channel)
}

pub async fn list_roles(db: &PgPool, user_id: Uuid, guild_id: Uuid) -> AppResult<Vec<Role>> {
    require_member(db, guild_id, user_id).await?;
    Ok(repo::list_roles(db, guild_id).await?)
}

pub async fn create_role(
    db: &PgPool,
    user_id: Uuid,
    guild_id: Uuid,
    name: &str,
    permissions: i64,
) -> AppResult<Role> {
    let access = require_member(db, guild_id, user_id).await?;
    require(&access, MANAGE_ROLES)?;
    let permissions = accepted_bits(&access, permissions)?;
    let name = clean_name(name, "name")?;
    if name == EVERYONE_ROLE {
        return Err(AppError::BadRequest("role name is reserved".into()));
    }
    let position = repo::next_role_position(db, guild_id).await?;
    repo::insert_role(db, Uuid::now_v7(), guild_id, &name, permissions, position)
        .await
        .map_err(map_role_name)
}

pub async fn update_role(
    db: &PgPool,
    user_id: Uuid,
    guild_id: Uuid,
    role_id: Uuid,
    permissions: i64,
) -> AppResult<Role> {
    let access = require_member(db, guild_id, user_id).await?;
    require(&access, MANAGE_ROLES)?;
    let permissions = accepted_bits(&access, permissions)?;
    let role = repo::find_role(db, guild_id, role_id)
        .await?
        .ok_or(AppError::NotFound)?;
    // Новая маска уже не шире прав актёра. Без этой проверки он мог бы
    // обнулить более сильную роль и снять биты, которых у него самого нет.
    if role_is_stronger(&access, role.permissions) {
        return Err(AppError::Forbidden);
    }
    repo::update_role_permissions(db, guild_id, role_id, permissions)
        .await?
        .ok_or(AppError::NotFound)
}

pub async fn assign_role(
    db: &PgPool,
    actor_id: Uuid,
    guild_id: Uuid,
    user_id: Uuid,
    role_id: Uuid,
) -> AppResult<()> {
    let access = require_member(db, guild_id, actor_id).await?;
    require(&access, MANAGE_ROLES)?;
    let role = repo::find_role(db, guild_id, role_id)
        .await?
        .ok_or(AppError::NotFound)?;
    if role_is_stronger(&access, role.permissions) {
        return Err(AppError::Forbidden);
    }
    require_member(db, guild_id, user_id).await?;
    repo::assign_role(db, guild_id, user_id, role.id).await?;
    Ok(())
}

pub async fn list_messages(
    db: &PgPool,
    user_id: Uuid,
    channel_id: Uuid,
    before: Option<Uuid>,
    limit: Option<i64>,
) -> AppResult<MessagePage> {
    let (channel, _) = readable_channel(db, user_id, channel_id).await?;
    text_only(&channel)?;
    let limit = page_limit(limit)?;
    let mut messages = repo::list_messages(db, channel_id, before, limit + 1).await?;
    let next_before = if messages.len() > limit as usize {
        messages.pop();
        messages.last().map(|message| message.id)
    } else {
        None
    };
    Ok(MessagePage {
        messages,
        next_before,
    })
}

pub async fn create_message(
    db: &PgPool,
    user_id: Uuid,
    channel_id: Uuid,
    content: &str,
    reply_to: Option<Uuid>,
) -> AppResult<Message> {
    let (channel, access) = readable_channel(db, user_id, channel_id).await?;
    text_only(&channel)?;
    require(&access, SEND_MESSAGES)?;
    let content = clean_content(content)?;
    if let Some(reply_to) = reply_to
        && repo::find_message(db, channel_id, reply_to)
            .await?
            .is_none()
    {
        return Err(AppError::BadRequest("reply_to does not exist".into()));
    }
    let id = Uuid::now_v7();
    repo::insert_message(db, id, channel_id, user_id, &content, reply_to).await?;
    repo::find_message(db, channel_id, id)
        .await?
        .ok_or_else(|| AppError::Internal(anyhow!("inserted message disappeared")))
}

pub async fn update_message(
    db: &PgPool,
    user_id: Uuid,
    channel_id: Uuid,
    message_id: Uuid,
    content: &str,
) -> AppResult<Message> {
    readable_channel(db, user_id, channel_id).await?;
    let message = repo::find_message(db, channel_id, message_id)
        .await?
        .ok_or(AppError::NotFound)?;
    if message.author_id != user_id {
        return Err(AppError::Forbidden);
    }
    let content = clean_content(content)?;
    repo::update_message(db, message_id, &content).await?;
    repo::find_message(db, channel_id, message_id)
        .await?
        .ok_or(AppError::NotFound)
}

pub async fn delete_message(
    db: &PgPool,
    user_id: Uuid,
    channel_id: Uuid,
    message_id: Uuid,
) -> AppResult<()> {
    let (_, access) = readable_channel(db, user_id, channel_id).await?;
    let message = repo::find_message(db, channel_id, message_id)
        .await?
        .ok_or(AppError::NotFound)?;
    if message.author_id != user_id {
        require(&access, MANAGE_MESSAGES)?;
    }
    repo::soft_delete(db, message_id).await?;
    Ok(())
}

/// Текстовый канал, который участнику можно слушать по WebSocket.
pub async fn watch_channel(db: &PgPool, user_id: Uuid, channel_id: Uuid) -> AppResult<Channel> {
    let (channel, _) = readable_channel(db, user_id, channel_id).await?;
    text_only(&channel)?;
    Ok(channel)
}

/// Можно ли слать «печатает…» в этот канал.
pub async fn may_type(db: &PgPool, user_id: Uuid, channel_id: Uuid) -> AppResult<()> {
    let (channel, access) = readable_channel(db, user_id, channel_id).await?;
    text_only(&channel)?;
    require(&access, SEND_MESSAGES)
}

pub(crate) async fn readable_channel(
    db: &PgPool,
    user_id: Uuid,
    channel_id: Uuid,
) -> AppResult<(Channel, Access)> {
    let channel = repo::find_channel(db, channel_id)
        .await?
        .ok_or(AppError::NotFound)?;
    let Some(guild_id) = channel.guild_id else {
        // Личные сообщения ещё без API: чужому каналу не подтверждаем, что он есть.
        return Err(AppError::NotFound);
    };
    let access = require_member(db, guild_id, user_id).await?;
    require(&access, VIEW_CHANNEL)?;
    Ok((channel, access))
}

fn text_only(channel: &Channel) -> AppResult<()> {
    if channel.kind == "text" {
        Ok(())
    } else {
        Err(AppError::BadRequest(
            "this channel does not accept messages".into(),
        ))
    }
}

async fn require_member(db: &PgPool, guild_id: Uuid, user_id: Uuid) -> AppResult<Access> {
    repo::member_access(db, guild_id, user_id)
        .await?
        .ok_or(AppError::NotFound)
}

fn role_is_stronger(access: &Access, permissions: i64) -> bool {
    !access.is_owner && permissions & !access.permissions != 0
}

fn require(access: &Access, bit: i64) -> AppResult<()> {
    if access.allows(bit) {
        Ok(())
    } else {
        Err(AppError::Forbidden)
    }
}

/// Чужие биты нельзя ни выдать, ни записать в роль. Владелец может любой известный набор.
fn accepted_bits(access: &Access, permissions: i64) -> AppResult<i64> {
    if permissions < 0 || permissions & !KNOWN_PERMISSIONS != 0 {
        return Err(AppError::BadRequest("unknown permission bits".into()));
    }
    if !access.is_owner && permissions & !access.permissions != 0 {
        return Err(AppError::Forbidden);
    }
    Ok(permissions)
}

fn page_limit(limit: Option<i64>) -> AppResult<i64> {
    match limit {
        None => Ok(DEFAULT_LIMIT),
        Some(limit) if (1..=MAX_LIMIT).contains(&limit) => Ok(limit),
        Some(_) => Err(AppError::BadRequest("limit must be 1..=100".into())),
    }
}

fn clean_name(name: &str, what: &str) -> AppResult<String> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 80 {
        return Err(AppError::BadRequest(format!(
            "{what} must be 1..=80 characters"
        )));
    }
    Ok(name.to_owned())
}

fn clean_content(content: &str) -> AppResult<String> {
    let content = content.trim();
    if content.is_empty() || content.chars().count() > 2000 {
        return Err(AppError::BadRequest(
            "content must be 1..=2000 characters".into(),
        ));
    }
    Ok(content.to_owned())
}

fn invite_code() -> String {
    const ALPHABET: &[u8] = b"abcdefghijkmnopqrstuvwxyz23456789";
    let mut rng = rand::rng();
    (0..10)
        .map(|_| {
            let index = rng.random_range(0..ALPHABET.len());
            ALPHABET[index] as char
        })
        .collect()
}

fn is_invite_conflict(err: &sqlx::Error) -> bool {
    matches!(
        err,
        sqlx::Error::Database(db)
            if db.is_unique_violation() && db.constraint() == Some("guilds_invite_code_key")
    )
}

fn map_role_name(err: sqlx::Error) -> AppError {
    if let sqlx::Error::Database(db) = &err
        && db.is_unique_violation()
        && db.constraint() == Some("roles_guild_name_key")
    {
        return AppError::Conflict("role name is already taken".into());
    }
    AppError::Database(err)
}
