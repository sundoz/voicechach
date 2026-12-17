//! Правила текстового чата. Хендлеры сюда только передают уже прочитанный ввод.

use anyhow::anyhow;
use rand::Rng;
use sqlx::PgPool;
use uuid::Uuid;

use super::{
    Access, Attachment, Channel, DirectChannel, DirectUser, EVERYONE_PERMISSIONS, EVERYONE_ROLE,
    Guild, KNOWN_PERMISSIONS, MANAGE_CHANNELS, MANAGE_MESSAGES, MANAGE_ROLES, MENTION_EVERYONE,
    Message, MessagePage, Role, SEND_MESSAGES, Unread, VIEW_CHANNEL, repo,
};
use crate::{
    error::{AppError, AppResult},
    storage::Store,
};

const INVITE_ATTEMPTS: usize = 5;
const DEFAULT_LIMIT: i64 = 50;
const MAX_LIMIT: i64 = 100;
const MAX_ATTACHMENTS: usize = 4;
const MAX_ATTACHMENT_BYTES: i64 = 8 * 1024 * 1024;
/// Незавершённые загрузки без сообщения. Вместе с подписанной длиной
/// это потолок того, сколько байт один участник может положить в бакет.
const MAX_PENDING_UPLOADS: i64 = 8;
const SEARCH_LIMIT: i64 = 20;
const CONTENT_TYPES: &[&str] = &[
    "image/png",
    "image/jpeg",
    "image/gif",
    "image/webp",
    "text/plain",
    "application/pdf",
];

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
    let mut tx = db.begin().await?;
    repo::lock_roles(&mut tx, guild_id).await?;
    let access = require_member_on(&mut tx, guild_id, user_id).await?;
    require(&access, MANAGE_ROLES)?;
    let permissions = accepted_bits(&access, permissions)?;
    let name = clean_name(name, "name")?;
    if name == EVERYONE_ROLE {
        return Err(AppError::BadRequest("role name is reserved".into()));
    }
    let position = repo::next_role_position(&mut *tx, guild_id).await?;
    let role = repo::insert_role(
        &mut *tx,
        Uuid::now_v7(),
        guild_id,
        &name,
        permissions,
        position,
    )
    .await
    .map_err(map_role_name)?;
    tx.commit().await?;
    Ok(role)
}

pub async fn update_role(
    db: &PgPool,
    voice: Option<&crate::config::VoiceSettings>,
    user_id: Uuid,
    guild_id: Uuid,
    role_id: Uuid,
    permissions: i64,
) -> AppResult<Role> {
    let mut tx = db.begin().await?;
    repo::lock_roles(&mut tx, guild_id).await?;
    let access = require_member_on(&mut tx, guild_id, user_id).await?;
    require(&access, MANAGE_ROLES)?;
    let permissions = accepted_bits(&access, permissions)?;
    let role = repo::find_role(&mut *tx, guild_id, role_id)
        .await?
        .ok_or(AppError::NotFound)?;
    // Новая маска уже не шире прав актёра. Без этой проверки он мог бы
    // обнулить более сильную роль и снять биты, которых у него самого нет.
    if role_is_stronger(&access, role.permissions) {
        return Err(AppError::Forbidden);
    }
    let removed = role.permissions & !permissions & (VIEW_CHANNEL | SEND_MESSAGES);
    if removed != 0 {
        match super::livekit::revoke(&mut tx, voice, guild_id, role_id, removed).await {
            Err(err @ AppError::Unavailable(_)) => {
                // Only room cleanup can have changed. Never commit a role
                // downgrade until every affected room has been retired.
                tx.commit().await?;
                return Err(err);
            }
            result => result?,
        }
    }
    let updated = repo::update_role_permissions(&mut *tx, guild_id, role_id, permissions)
        .await?
        .ok_or(AppError::NotFound)?;
    tx.commit().await?;
    Ok(updated)
}

pub async fn assign_role(
    db: &PgPool,
    actor_id: Uuid,
    guild_id: Uuid,
    user_id: Uuid,
    role_id: Uuid,
) -> AppResult<()> {
    let mut tx = db.begin().await?;
    repo::lock_roles(&mut tx, guild_id).await?;
    let access = require_member_on(&mut tx, guild_id, actor_id).await?;
    require(&access, MANAGE_ROLES)?;
    let role = repo::find_role(&mut *tx, guild_id, role_id)
        .await?
        .ok_or(AppError::NotFound)?;
    if role_is_stronger(&access, role.permissions) {
        return Err(AppError::Forbidden);
    }
    require_member_on(&mut tx, guild_id, user_id).await?;
    repo::assign_role(&mut *tx, guild_id, user_id, role.id).await?;
    tx.commit().await?;
    Ok(())
}

pub struct Compose<'a> {
    pub content: &'a str,
    pub reply_to: Option<Uuid>,
    pub attachment_ids: &'a [Uuid],
}

pub async fn list_messages(
    db: &PgPool,
    store: Option<&Store>,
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
    hydrate(db, store, &mut messages).await?;
    Ok(MessagePage {
        messages,
        next_before,
    })
}

pub async fn create_message(
    db: &PgPool,
    store: Option<&Store>,
    user_id: Uuid,
    channel_id: Uuid,
    compose: Compose<'_>,
) -> AppResult<Message> {
    let (channel, access) = readable_channel(db, user_id, channel_id).await?;
    text_only(&channel)?;
    require(&access, SEND_MESSAGES)?;
    let attachment_ids = compose.attachment_ids;
    if attachment_ids.len() > MAX_ATTACHMENTS {
        return Err(AppError::BadRequest("too many attachments".into()));
    }
    if attachment_ids.len() != unique_count(attachment_ids) {
        return Err(AppError::BadRequest("duplicate attachment".into()));
    }
    let content = clean_content(compose.content, !attachment_ids.is_empty())?;
    if let Some(reply_to) = compose.reply_to
        && repo::find_message(db, channel_id, reply_to)
            .await?
            .is_none()
    {
        return Err(AppError::BadRequest("reply_to does not exist".into()));
    }
    if !attachment_ids.is_empty() {
        confirm_uploads(db, store, channel_id, user_id, attachment_ids).await?;
    }
    let mentioned = mentioned_users(db, &channel, &content).await?;
    let everyone = everyone_ping(&channel, &access, &content);
    let id = Uuid::now_v7();
    let mut tx = db.begin().await?;
    repo::insert_message(
        &mut *tx,
        id,
        channel_id,
        user_id,
        &content,
        compose.reply_to,
        everyone,
    )
    .await?;
    if !attachment_ids.is_empty() {
        let claimed =
            repo::claim_attachments(&mut *tx, id, channel_id, user_id, attachment_ids).await?;
        if claimed != attachment_ids.len() as u64 {
            return Err(AppError::BadRequest("attachment is already used".into()));
        }
    }
    repo::replace_mentions(&mut tx, id, &mentioned).await?;
    tx.commit().await?;
    load_message(db, store, channel_id, id).await
}

pub async fn update_message(
    db: &PgPool,
    store: Option<&Store>,
    user_id: Uuid,
    channel_id: Uuid,
    message_id: Uuid,
    content: &str,
) -> AppResult<Message> {
    let (channel, access) = readable_channel(db, user_id, channel_id).await?;
    let message = repo::find_message(db, channel_id, message_id)
        .await?
        .ok_or(AppError::NotFound)?;
    if message.author_id != user_id {
        return Err(AppError::Forbidden);
    }
    let has_file = repo::message_has_attachment(db, message_id).await?;
    let content = clean_content(content, has_file)?;
    let mentioned = mentioned_users(db, &channel, &content).await?;
    let everyone = everyone_ping(&channel, &access, &content);
    let mut tx = db.begin().await?;
    repo::update_message(&mut *tx, message_id, &content, everyone).await?;
    repo::replace_mentions(&mut tx, message_id, &mentioned).await?;
    tx.commit().await?;
    load_message(db, store, channel_id, message_id).await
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
    if channel.kind == "dm" {
        if !repo::is_recipient(db, channel.id, user_id).await? {
            return Err(AppError::NotFound);
        }
        return Ok((
            channel,
            Access {
                is_owner: false,
                permissions: VIEW_CHANNEL | SEND_MESSAGES,
            },
        ));
    }
    let Some(guild_id) = channel.guild_id else {
        return Err(AppError::NotFound);
    };
    let access = require_member(db, guild_id, user_id).await?;
    require(&access, VIEW_CHANNEL)?;
    Ok((channel, access))
}

fn text_only(channel: &Channel) -> AppResult<()> {
    if channel.kind == "text" || channel.kind == "dm" {
        Ok(())
    } else {
        Err(AppError::BadRequest(
            "this channel does not accept messages".into(),
        ))
    }
}

async fn require_member(db: &PgPool, guild_id: Uuid, user_id: Uuid) -> AppResult<Access> {
    let mut conn = db.acquire().await?;
    require_member_on(&mut conn, guild_id, user_id).await
}

async fn require_member_on(
    conn: &mut sqlx::PgConnection,
    guild_id: Uuid,
    user_id: Uuid,
) -> AppResult<Access> {
    repo::member_access(conn, guild_id, user_id)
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

fn clean_content(content: &str, allow_empty: bool) -> AppResult<String> {
    let content = content.trim();
    let len = content.chars().count();
    if len > 2000 || (len == 0 && !allow_empty) {
        return Err(AppError::BadRequest(
            "content must be 1..=2000 characters".into(),
        ));
    }
    Ok(content.to_owned())
}

pub async fn prepare_attachment(
    db: &PgPool,
    store: Option<&Store>,
    user_id: Uuid,
    channel_id: Uuid,
    filename: &str,
    content_type: &str,
    size_bytes: i64,
) -> AppResult<(Uuid, String)> {
    let store = store.ok_or_else(|| AppError::Unavailable("file storage is disabled".into()))?;
    let (channel, access) = readable_channel(db, user_id, channel_id).await?;
    text_only(&channel)?;
    require(&access, SEND_MESSAGES)?;
    let filename = clean_filename(filename)?;
    let content_type = content_type.trim().to_ascii_lowercase();
    if !CONTENT_TYPES.contains(&content_type.as_str()) {
        return Err(AppError::BadRequest("unsupported content type".into()));
    }
    if !(1..=MAX_ATTACHMENT_BYTES).contains(&size_bytes) {
        return Err(AppError::BadRequest("file is too large".into()));
    }
    if repo::count_pending_uploads(db, user_id).await? >= MAX_PENDING_UPLOADS {
        return Err(AppError::BadRequest("too many unfinished uploads".into()));
    }
    let id = Uuid::now_v7();
    // Клиент пишет во временный ключ. В сообщение попадает копия,
    // на которую у него нет PUT.
    let object_key = format!("attachments/{id}");
    let staging_key = format!("staging/{id}");
    repo::insert_attachment(
        db,
        repo::NewAttachment {
            id,
            channel_id,
            uploader_id: user_id,
            filename: &filename,
            content_type: &content_type,
            size_bytes,
            object_key: &object_key,
        },
    )
    .await?;
    Ok((
        id,
        store.upload_url(&staging_key, &content_type, size_bytes as u64),
    ))
}

pub async fn add_reaction(
    db: &PgPool,
    store: Option<&Store>,
    user_id: Uuid,
    channel_id: Uuid,
    message_id: Uuid,
    emoji: &str,
) -> AppResult<Message> {
    let (channel, access) = readable_channel(db, user_id, channel_id).await?;
    text_only(&channel)?;
    require(&access, SEND_MESSAGES)?;
    let emoji = clean_emoji(emoji)?;
    if repo::find_message(db, channel_id, message_id)
        .await?
        .is_none()
    {
        return Err(AppError::NotFound);
    }
    repo::add_reaction(db, message_id, user_id, &emoji).await?;
    load_message(db, store, channel_id, message_id).await
}

pub async fn remove_reaction(
    db: &PgPool,
    store: Option<&Store>,
    user_id: Uuid,
    channel_id: Uuid,
    message_id: Uuid,
    emoji: &str,
) -> AppResult<Message> {
    let (channel, access) = readable_channel(db, user_id, channel_id).await?;
    text_only(&channel)?;
    require(&access, SEND_MESSAGES)?;
    let emoji = clean_emoji(emoji)?;
    if repo::find_message(db, channel_id, message_id)
        .await?
        .is_none()
    {
        return Err(AppError::NotFound);
    }
    repo::remove_reaction(db, message_id, user_id, &emoji).await?;
    load_message(db, store, channel_id, message_id).await
}

pub struct OpenedDirect {
    pub channel: DirectChannel,
    pub users: Vec<DirectUser>,
    pub created: bool,
}

pub async fn list_directs(
    db: &PgPool,
    store: Option<&Store>,
    user_id: Uuid,
) -> AppResult<Vec<DirectChannel>> {
    let mut channels = repo::list_directs(db, user_id).await?;
    for channel in &mut channels {
        sign_direct(&mut channel.peer, store);
    }
    Ok(channels)
}

pub async fn open_direct(
    db: &PgPool,
    store: Option<&Store>,
    user_id: Uuid,
    username: &str,
) -> AppResult<OpenedDirect> {
    let mut me = repo::find_named_user(db, user_id)
        .await?
        .ok_or(AppError::NotFound)?;
    let mut peer = repo::find_named_user_by_username(db, username)
        .await?
        .ok_or(AppError::NotFound)?;
    sign_direct(&mut me, store);
    sign_direct(&mut peer, store);
    if peer.id == me.id {
        return Err(AppError::BadRequest("cannot message yourself".into()));
    }
    let (channel_id, created) = repo::open_direct_channel(db, me.id, peer.id).await?;
    let mut channel = repo::list_directs(db, me.id)
        .await?
        .into_iter()
        .find(|item| item.id == channel_id)
        .ok_or(AppError::NotFound)?;
    sign_direct(&mut channel.peer, store);
    Ok(OpenedDirect {
        channel,
        users: vec![me, peer],
        created,
    })
}

fn sign_direct(user: &mut DirectUser, store: Option<&Store>) {
    user.avatar_url = crate::users::avatar_url(
        store,
        user.avatar_key.as_deref(),
        user.avatar_type.as_deref(),
    );
}

pub async fn list_unreads(db: &PgPool, user_id: Uuid, guild_id: Uuid) -> AppResult<Vec<Unread>> {
    let access = require_member(db, guild_id, user_id).await?;
    require(&access, VIEW_CHANNEL)?;
    Ok(repo::list_unreads(db, guild_id, user_id).await?)
}

pub async fn mark_read(
    db: &PgPool,
    user_id: Uuid,
    channel_id: Uuid,
    message_id: Uuid,
) -> AppResult<()> {
    let (channel, _) = readable_channel(db, user_id, channel_id).await?;
    text_only(&channel)?;
    if repo::find_message(db, channel_id, message_id)
        .await?
        .is_none()
    {
        return Err(AppError::BadRequest("message does not exist".into()));
    }
    repo::advance_read(db, user_id, channel_id, message_id).await?;
    Ok(())
}

pub async fn search(
    db: &PgPool,
    store: Option<&Store>,
    user_id: Uuid,
    guild_id: Uuid,
    query: &str,
) -> AppResult<Vec<Message>> {
    let access = require_member(db, guild_id, user_id).await?;
    require(&access, VIEW_CHANNEL)?;
    let query = query.trim();
    let len = query.chars().count();
    if !(2..=80).contains(&len) {
        return Err(AppError::BadRequest(
            "query must be 2..=80 characters".into(),
        ));
    }
    let mut messages =
        repo::search_messages(db, guild_id, &like_pattern(query), SEARCH_LIMIT).await?;
    hydrate(db, store, &mut messages).await?;
    Ok(messages)
}

async fn confirm_uploads(
    db: &PgPool,
    store: Option<&Store>,
    channel_id: Uuid,
    user_id: Uuid,
    ids: &[Uuid],
) -> AppResult<()> {
    let store = store.ok_or_else(|| AppError::Unavailable("file storage is disabled".into()))?;
    let pending = repo::pending_attachments(db, channel_id, user_id, ids).await?;
    if pending.len() != ids.len() {
        return Err(AppError::BadRequest("unknown attachment".into()));
    }
    for file in &pending {
        let Some(id) = file.object_key.strip_prefix("attachments/") else {
            return Err(AppError::BadRequest("attachment was not uploaded".into()));
        };
        let committed = store
            .commit_upload(
                &format!("staging/{id}"),
                &file.object_key,
                &file.content_type,
                file.size_bytes as u64,
            )
            .await?;
        if !committed {
            return Err(AppError::BadRequest("attachment was not uploaded".into()));
        }
    }
    Ok(())
}

async fn load_message(
    db: &PgPool,
    store: Option<&Store>,
    channel_id: Uuid,
    message_id: Uuid,
) -> AppResult<Message> {
    let mut message = repo::find_message(db, channel_id, message_id)
        .await?
        .ok_or(AppError::NotFound)?;
    hydrate(db, store, std::slice::from_mut(&mut message)).await?;
    Ok(message)
}

async fn hydrate(db: &PgPool, store: Option<&Store>, messages: &mut [Message]) -> AppResult<()> {
    if messages.is_empty() {
        return Ok(());
    }
    let ids: Vec<Uuid> = messages.iter().map(|message| message.id).collect();
    let files = repo::list_attachments(db, &ids).await?;
    let reactions = repo::list_reactions(db, &ids).await?;
    let mentions = repo::list_mentions(db, &ids).await?;
    for message in messages {
        message.attachments = files
            .iter()
            .filter(|file| file.message_id == message.id)
            .map(|file| Attachment {
                id: file.id,
                filename: file.filename.clone(),
                content_type: file.content_type.clone(),
                size_bytes: file.size_bytes,
                url: store
                    .map(|store| {
                        store.download_url(&file.object_key, &file.content_type, &file.filename)
                    })
                    .unwrap_or_default(),
            })
            .collect();
        message.reactions = reactions
            .iter()
            .filter(|(id, _)| *id == message.id)
            .map(|(_, reaction)| reaction.clone())
            .collect();
        message.mentions = mentions
            .iter()
            .filter(|(id, _)| *id == message.id)
            .map(|(_, mention)| mention.clone())
            .collect();
        message.author_avatar_url = crate::users::avatar_url(
            store,
            message.author_avatar_key.as_deref(),
            message.author_avatar_type.as_deref(),
        );
    }
    Ok(())
}

async fn mentioned_users(db: &PgPool, channel: &Channel, content: &str) -> AppResult<Vec<Uuid>> {
    let names = mention_names(content);
    if names.is_empty() {
        return Ok(Vec::new());
    }
    let ids = if let Some(guild_id) = channel.guild_id {
        repo::mention_members(db, guild_id, &names).await?
    } else {
        repo::mention_recipients(db, channel.id, &names).await?
    };
    Ok(ids)
}

fn everyone_ping(channel: &Channel, access: &Access, content: &str) -> bool {
    channel.guild_id.is_some()
        && access.allows(MENTION_EVERYONE)
        && mention_names(content).iter().any(|name| name == "everyone")
}

fn mention_names(content: &str) -> Vec<String> {
    let bytes = content.as_bytes();
    let mut names = Vec::new();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'@' {
            let boundary = index == 0 || !is_name_byte(bytes[index - 1]);
            if boundary {
                let start = index + 1;
                let mut end = start;
                while end < bytes.len() && is_name_byte(bytes[end]) && end - start < 32 {
                    end += 1;
                }
                let len = end - start;
                if (3..=32).contains(&len) && (end == bytes.len() || !is_name_byte(bytes[end])) {
                    let name = content[start..end].to_ascii_lowercase();
                    if !names.contains(&name) {
                        names.push(name);
                    }
                }
                index = end;
                continue;
            }
        }
        index += 1;
    }
    names
}

fn is_name_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'.'
}

fn unique_count(ids: &[Uuid]) -> usize {
    let mut sorted = ids.to_vec();
    sorted.sort();
    sorted.dedup();
    sorted.len()
}

fn clean_filename(filename: &str) -> AppResult<String> {
    let filename = filename.trim();
    let len = filename.chars().count();
    if !(1..=80).contains(&len)
        || filename.contains(['/', '\\'])
        || filename.chars().any(char::is_control)
    {
        return Err(AppError::BadRequest("filename is invalid".into()));
    }
    Ok(filename.to_owned())
}

fn clean_emoji(emoji: &str) -> AppResult<String> {
    let emoji = emoji.trim();
    let len = emoji.chars().count();
    if !(1..=32).contains(&len)
        || emoji.contains(['/', '\\', '%', '?', '#'])
        || emoji.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Err(AppError::BadRequest("emoji is invalid".into()));
    }
    Ok(emoji.to_owned())
}

fn like_pattern(query: &str) -> String {
    let mut pattern = String::from('%');
    for ch in query.chars() {
        if matches!(ch, '%' | '_' | '\\') {
            pattern.push('\\');
        }
        pattern.push(ch);
    }
    pattern.push('%');
    pattern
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

pub(super) async fn voice_room(
    db: &PgPool,
    voice: &crate::config::VoiceSettings,
    user: Uuid,
    channel: &Channel,
) -> AppResult<(Uuid, bool)> {
    let guild = channel.guild_id.ok_or(AppError::NotFound)?;
    let mut tx = db.begin().await?;
    repo::lock_roles(&mut tx, guild).await?;
    // Re-read after acquiring the lock so a waiting request cannot carry
    // pre-revocation permissions into the next room.
    let access = require_member_on(&mut tx, guild, user).await?;
    require(&access, VIEW_CHANNEL)?;
    let room = super::livekit::provision(&mut tx, voice, channel.id).await?;
    tx.commit().await?;
    Ok((room, access.allows(SEND_MESSAGES)))
}

#[cfg(test)]
mod mention_tests {
    use super::{like_pattern, mention_names};

    #[test]
    fn mentions_are_members_and_like_is_literal() {
        assert_eq!(
            mention_names("привет @Bob, напиши @bob и mail@bob.com, не @no"),
            vec!["bob".to_string()]
        );
        assert!(mention_names("всем @Everyone").contains(&"everyone".to_string()));
        assert_eq!(like_pattern("100%_a\\b"), "%100\\%\\_a\\\\b%");
    }
}
