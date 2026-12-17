//! HTTP текстового чата. Проверка прав и SQL живут в service и repo.

use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::StatusCode,
    routing::{get, post},
};
use serde::{Deserialize, Serialize};
use utoipa::{OpenApi, ToSchema};
use uuid::Uuid;
use validator::Validate;

use super::{Channel, DirectChannel, Guild, Message, MessagePage, Role, Unread, service};
use crate::{
    auth::AuthUser,
    error::AppResult,
    extract::ValidJson,
    gateway::{DirectOpened, Dispatch},
    state::AppState,
};

pub(crate) fn guild_router() -> Router<AppState> {
    Router::new()
        .route("/", get(list_guilds).post(create_guild))
        .route("/join", post(join_guild))
        .route("/{guild_id}", get(get_guild))
        .route(
            "/{guild_id}/channels",
            get(list_channels).post(create_channel),
        )
        .route("/{guild_id}/roles", get(list_roles).post(create_role))
        .route(
            "/{guild_id}/roles/{role_id}",
            axum::routing::patch(update_role),
        )
        .route("/{guild_id}/members/{user_id}/roles", post(assign_role))
        .route("/{guild_id}/unreads", get(list_unreads))
        .route("/{guild_id}/search", get(search_messages))
}

pub(crate) fn direct_router() -> Router<AppState> {
    Router::new().route("/", get(list_directs).post(open_direct))
}

pub(crate) fn channel_router() -> Router<AppState> {
    Router::new()
        .route("/{channel_id}/voice/ice", post(sfu_ice))
        .route("/{channel_id}/voice", post(join_voice))
        .route(
            "/{channel_id}/messages",
            get(list_messages).post(create_message),
        )
        .route(
            "/{channel_id}/messages/{message_id}",
            axum::routing::patch(update_message).delete(delete_message),
        )
        .route("/{channel_id}/attachments", post(prepare_attachment))
        .route("/{channel_id}/read", post(mark_read))
        .route(
            "/{channel_id}/messages/{message_id}/reactions",
            post(add_reaction),
        )
        .route(
            "/{channel_id}/messages/{message_id}/reactions/{emoji}",
            axum::routing::delete(remove_reaction),
        )
}

#[derive(Deserialize, Validate, ToSchema)]
struct CreateGuild {
    #[validate(length(min = 1, max = 80))]
    name: String,
}

#[derive(Deserialize, Validate, ToSchema)]
struct JoinGuild {
    #[validate(length(min = 1, max = 32))]
    invite_code: String,
}

#[derive(Deserialize, Validate, ToSchema)]
struct OpenDirect {
    #[validate(length(min = 3, max = 32))]
    username: String,
}

#[derive(Deserialize, Validate, ToSchema)]
struct CreateChannel {
    #[validate(length(min = 1, max = 80))]
    name: String,
    /// `text` или `voice`. В голосовом канале сообщений пока нет.
    #[validate(length(min = 1, max = 16))]
    kind: String,
}

#[derive(Deserialize, Validate, ToSchema)]
struct CreateRole {
    #[validate(length(min = 1, max = 80))]
    name: String,
    /// Битовая маска. Неизвестные биты отклоняются.
    permissions: i64,
}

#[derive(Deserialize, Validate, ToSchema)]
struct UpdateRole {
    permissions: i64,
}

#[derive(Deserialize, Validate, ToSchema)]
struct AssignRole {
    role_id: Uuid,
}

#[derive(Deserialize, Validate, ToSchema)]
struct CreateMessage {
    /// Пустой текст допустим, только если есть уже загруженное вложение.
    #[validate(length(max = 2000))]
    content: String,
    reply_to: Option<Uuid>,
    #[serde(default)]
    #[validate(length(max = 4))]
    attachment_ids: Vec<Uuid>,
}

#[derive(Deserialize, Validate, ToSchema)]
struct UpdateMessage {
    #[validate(length(max = 2000))]
    content: String,
}

#[derive(Deserialize, Validate, ToSchema)]
struct PrepareAttachment {
    #[validate(length(min = 1, max = 80))]
    filename: String,
    #[validate(length(min = 1, max = 80))]
    content_type: String,
    size_bytes: i64,
}

#[derive(Deserialize, Validate, ToSchema)]
struct React {
    #[validate(length(min = 1, max = 32))]
    emoji: String,
}

#[derive(Deserialize, Validate, ToSchema)]
struct MarkRead {
    message_id: Uuid,
}

#[derive(Deserialize, ToSchema)]
struct SearchQuery {
    q: String,
}

#[derive(Serialize, ToSchema)]
struct UploadTicket {
    id: Uuid,
    upload_url: String,
}

#[derive(Deserialize, ToSchema)]
struct ListMessagesQuery {
    /// Вернуть сообщения старше этого id.
    before: Option<Uuid>,
    /// Размер страницы, 1..=100. По умолчанию 50.
    limit: Option<i64>,
}

#[utoipa::path(
    get,
    path = "/guilds",
    tag = "guilds",
    security(("bearer" = [])),
    responses(
        (status = 200, description = "Guilds the user belongs to", body = Vec<Guild>),
        (status = 401, description = "Missing or invalid token")
    )
)]
async fn list_guilds(State(state): State<AppState>, user: AuthUser) -> AppResult<Json<Vec<Guild>>> {
    Ok(Json(service::list_guilds(&state.db, user.id).await?))
}

#[utoipa::path(
    get,
    path = "/dms",
    tag = "direct",
    security(("bearer" = [])),
    responses(
        (status = 200, description = "Direct conversations, newest activity first", body = Vec<DirectChannel>),
        (status = 401, description = "Missing or invalid token")
    )
)]
async fn list_directs(
    State(state): State<AppState>,
    user: AuthUser,
) -> AppResult<Json<Vec<DirectChannel>>> {
    Ok(Json(
        service::list_directs(&state.db, state.storage.as_deref(), user.id).await?,
    ))
}

#[utoipa::path(
    post,
    path = "/dms",
    tag = "direct",
    security(("bearer" = [])),
    request_body = OpenDirect,
    responses(
        (status = 200, description = "Existing or newly opened conversation", body = DirectChannel),
        (status = 400, description = "Cannot message yourself"),
        (status = 401, description = "Missing or invalid token"),
        (status = 404, description = "No user with that username"),
        (status = 422, description = "Validation failed"),
        (status = 429, description = "Too many messages")
    )
)]
async fn open_direct(
    State(state): State<AppState>,
    user: AuthUser,
    ValidJson(body): ValidJson<OpenDirect>,
) -> AppResult<Json<DirectChannel>> {
    state.gateway.allow_messages(user.id).await?;
    let opened =
        service::open_direct(&state.db, state.storage.as_deref(), user.id, &body.username).await?;
    if opened.created {
        state
            .gateway
            .publish(Dispatch::DirectOpen(DirectOpened {
                channel_id: opened.channel.id,
                users: opened.users,
            }))
            .await;
    }
    Ok(Json(opened.channel))
}

#[utoipa::path(
    post,
    path = "/guilds",
    tag = "guilds",
    security(("bearer" = [])),
    request_body = CreateGuild,
    responses(
        (status = 201, description = "Guild created, caller is the owner", body = Guild),
        (status = 401, description = "Missing or invalid token"),
        (status = 422, description = "Validation failed")
    )
)]
async fn create_guild(
    State(state): State<AppState>,
    user: AuthUser,
    ValidJson(body): ValidJson<CreateGuild>,
) -> AppResult<(StatusCode, Json<Guild>)> {
    let guild = service::create_guild(&state.db, user.id, &body.name).await?;
    Ok((StatusCode::CREATED, Json(guild)))
}

#[utoipa::path(
    post,
    path = "/guilds/join",
    tag = "guilds",
    security(("bearer" = [])),
    request_body = JoinGuild,
    responses(
        (status = 200, description = "Joined, or already a member", body = Guild),
        (status = 401, description = "Missing or invalid token"),
        (status = 404, description = "Unknown invite code")
    )
)]
async fn join_guild(
    State(state): State<AppState>,
    user: AuthUser,
    ValidJson(body): ValidJson<JoinGuild>,
) -> AppResult<Json<Guild>> {
    Ok(Json(
        service::join(&state.db, user.id, &body.invite_code).await?,
    ))
}

#[utoipa::path(
    get,
    path = "/guilds/{guild_id}",
    tag = "guilds",
    params(("guild_id" = Uuid, Path, description = "Guild id")),
    security(("bearer" = [])),
    responses(
        (status = 200, description = "Guild", body = Guild),
        (status = 401, description = "Missing or invalid token"),
        (status = 404, description = "Not a member")
    )
)]
async fn get_guild(
    State(state): State<AppState>,
    user: AuthUser,
    Path(guild_id): Path<Uuid>,
) -> AppResult<Json<Guild>> {
    Ok(Json(
        service::get_guild(&state.db, user.id, guild_id).await?,
    ))
}

#[utoipa::path(
    get,
    path = "/guilds/{guild_id}/channels",
    tag = "channels",
    params(("guild_id" = Uuid, Path, description = "Guild id")),
    security(("bearer" = [])),
    responses(
        (status = 200, description = "Channels ordered by position", body = Vec<Channel>),
        (status = 401, description = "Missing or invalid token"),
        (status = 403, description = "Missing VIEW_CHANNEL"),
        (status = 404, description = "Not a member")
    )
)]
async fn list_channels(
    State(state): State<AppState>,
    user: AuthUser,
    Path(guild_id): Path<Uuid>,
) -> AppResult<Json<Vec<Channel>>> {
    Ok(Json(
        service::list_channels(&state.db, user.id, guild_id).await?,
    ))
}

#[utoipa::path(
    post,
    path = "/guilds/{guild_id}/channels",
    tag = "channels",
    params(("guild_id" = Uuid, Path, description = "Guild id")),
    security(("bearer" = [])),
    request_body = CreateChannel,
    responses(
        (status = 201, description = "Channel created", body = Channel),
        (status = 401, description = "Missing or invalid token"),
        (status = 403, description = "Missing MANAGE_CHANNELS"),
        (status = 404, description = "Not a member")
    )
)]
async fn create_channel(
    State(state): State<AppState>,
    user: AuthUser,
    Path(guild_id): Path<Uuid>,
    ValidJson(body): ValidJson<CreateChannel>,
) -> AppResult<(StatusCode, Json<Channel>)> {
    let channel =
        service::create_channel(&state.db, user.id, guild_id, &body.name, &body.kind).await?;
    Ok((StatusCode::CREATED, Json(channel)))
}

#[utoipa::path(
    get,
    path = "/guilds/{guild_id}/roles",
    tag = "guilds",
    params(("guild_id" = Uuid, Path, description = "Guild id")),
    security(("bearer" = [])),
    responses(
        (status = 200, description = "Roles ordered by position", body = Vec<Role>),
        (status = 401, description = "Missing or invalid token"),
        (status = 404, description = "Not a member")
    )
)]
async fn list_roles(
    State(state): State<AppState>,
    user: AuthUser,
    Path(guild_id): Path<Uuid>,
) -> AppResult<Json<Vec<Role>>> {
    Ok(Json(
        service::list_roles(&state.db, user.id, guild_id).await?,
    ))
}

#[utoipa::path(
    post,
    path = "/guilds/{guild_id}/roles",
    tag = "guilds",
    params(("guild_id" = Uuid, Path, description = "Guild id")),
    security(("bearer" = [])),
    request_body = CreateRole,
    responses(
        (status = 201, description = "Role created", body = Role),
        (status = 401, description = "Missing or invalid token"),
        (status = 403, description = "Missing MANAGE_ROLES or a bit the actor does not hold"),
        (status = 404, description = "Not a member"),
        (status = 409, description = "Role name is taken")
    )
)]
async fn create_role(
    State(state): State<AppState>,
    user: AuthUser,
    Path(guild_id): Path<Uuid>,
    ValidJson(body): ValidJson<CreateRole>,
) -> AppResult<(StatusCode, Json<Role>)> {
    let role =
        service::create_role(&state.db, user.id, guild_id, &body.name, body.permissions).await?;
    Ok((StatusCode::CREATED, Json(role)))
}

#[utoipa::path(
    patch,
    path = "/guilds/{guild_id}/roles/{role_id}",
    tag = "guilds",
    params(
        ("guild_id" = Uuid, Path, description = "Guild id"),
        ("role_id" = Uuid, Path, description = "Role id")
    ),
    security(("bearer" = [])),
    request_body = UpdateRole,
    responses(
        (status = 200, description = "Role updated", body = Role),
        (status = 401, description = "Missing or invalid token"),
        (status = 403, description = "Missing MANAGE_ROLES, a bit the actor does not hold, or the role is already stronger"),
        (status = 503, description = "LiveKit room closure failed, role unchanged"),
        (status = 404, description = "Role not found, or not a member")
    )
)]
async fn update_role(
    State(state): State<AppState>,
    user: AuthUser,
    Path((guild_id, role_id)): Path<(Uuid, Uuid)>,
    ValidJson(body): ValidJson<UpdateRole>,
) -> AppResult<Json<Role>> {
    Ok(Json(
        service::update_role(
            &state.db,
            state.voice.as_deref(),
            user.id,
            guild_id,
            role_id,
            body.permissions,
        )
        .await?,
    ))
}

#[utoipa::path(
    post,
    path = "/guilds/{guild_id}/members/{user_id}/roles",
    tag = "guilds",
    params(
        ("guild_id" = Uuid, Path, description = "Guild id"),
        ("user_id" = Uuid, Path, description = "Member id")
    ),
    security(("bearer" = [])),
    request_body = AssignRole,
    responses(
        (status = 204, description = "Role assigned, or already assigned"),
        (status = 401, description = "Missing or invalid token"),
        (status = 403, description = "Missing MANAGE_ROLES, or the role is stronger than the actor"),
        (status = 404, description = "Role or member not found")
    )
)]
async fn assign_role(
    State(state): State<AppState>,
    user: AuthUser,
    Path((guild_id, user_id)): Path<(Uuid, Uuid)>,
    ValidJson(body): ValidJson<AssignRole>,
) -> AppResult<StatusCode> {
    service::assign_role(&state.db, user.id, guild_id, user_id, body.role_id).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(
    get,
    path = "/channels/{channel_id}/messages",
    tag = "messages",
    params(
        ("channel_id" = Uuid, Path, description = "Channel id"),
        ("before" = Option<Uuid>, Query, description = "Return messages older than this id"),
        ("limit" = Option<i64>, Query, description = "Page size, 1..=100, default 50")
    ),
    security(("bearer" = [])),
    responses(
        (status = 200, description = "Newest messages first", body = MessagePage),
        (status = 400, description = "Voice channel, or limit out of range"),
        (status = 401, description = "Missing or invalid token"),
        (status = 403, description = "Missing VIEW_CHANNEL"),
        (status = 404, description = "Channel not found, or not a member")
    )
)]
async fn list_messages(
    State(state): State<AppState>,
    user: AuthUser,
    Path(channel_id): Path<Uuid>,
    Query(query): Query<ListMessagesQuery>,
) -> AppResult<Json<MessagePage>> {
    Ok(Json(
        service::list_messages(
            &state.db,
            state.storage.as_deref(),
            user.id,
            channel_id,
            query.before,
            query.limit,
        )
        .await?,
    ))
}

#[utoipa::path(
    post,
    path = "/channels/{channel_id}/messages",
    tag = "messages",
    params(("channel_id" = Uuid, Path, description = "Channel id")),
    security(("bearer" = [])),
    request_body = CreateMessage,
    responses(
        (status = 201, description = "Message created", body = Message),
        (status = 400, description = "Voice channel, empty content, or unknown reply_to"),
        (status = 401, description = "Missing or invalid token"),
        (status = 403, description = "Missing SEND_MESSAGES"),
        (status = 404, description = "Channel not found, or not a member"),
        (status = 429, description = "Too many messages")
    )
)]
async fn create_message(
    State(state): State<AppState>,
    user: AuthUser,
    Path(channel_id): Path<Uuid>,
    ValidJson(body): ValidJson<CreateMessage>,
) -> AppResult<(StatusCode, Json<Message>)> {
    state.gateway.allow_messages(user.id).await?;
    let message = service::create_message(
        &state.db,
        state.storage.as_deref(),
        user.id,
        channel_id,
        service::Compose {
            content: &body.content,
            reply_to: body.reply_to,
            attachment_ids: &body.attachment_ids,
        },
    )
    .await?;
    state
        .gateway
        .publish(Dispatch::MessageCreate(message.clone()))
        .await;
    Ok((StatusCode::CREATED, Json(message)))
}

#[utoipa::path(
    patch,
    path = "/channels/{channel_id}/messages/{message_id}",
    tag = "messages",
    params(
        ("channel_id" = Uuid, Path, description = "Channel id"),
        ("message_id" = Uuid, Path, description = "Message id")
    ),
    security(("bearer" = [])),
    request_body = UpdateMessage,
    responses(
        (status = 200, description = "Message updated", body = Message),
        (status = 401, description = "Missing or invalid token"),
        (status = 403, description = "Only the author can edit"),
        (status = 404, description = "Message not found")
    )
)]
async fn update_message(
    State(state): State<AppState>,
    user: AuthUser,
    Path((channel_id, message_id)): Path<(Uuid, Uuid)>,
    ValidJson(body): ValidJson<UpdateMessage>,
) -> AppResult<Json<Message>> {
    let message = service::update_message(
        &state.db,
        state.storage.as_deref(),
        user.id,
        channel_id,
        message_id,
        &body.content,
    )
    .await?;
    state
        .gateway
        .publish(Dispatch::MessageUpdate(message.clone()))
        .await;
    Ok(Json(message))
}

#[utoipa::path(
    delete,
    path = "/channels/{channel_id}/messages/{message_id}",
    tag = "messages",
    params(
        ("channel_id" = Uuid, Path, description = "Channel id"),
        ("message_id" = Uuid, Path, description = "Message id")
    ),
    security(("bearer" = [])),
    responses(
        (status = 204, description = "Message soft-deleted"),
        (status = 401, description = "Missing or invalid token"),
        (status = 403, description = "Not the author and missing MANAGE_MESSAGES"),
        (status = 404, description = "Message not found")
    )
)]
async fn delete_message(
    State(state): State<AppState>,
    user: AuthUser,
    Path((channel_id, message_id)): Path<(Uuid, Uuid)>,
) -> AppResult<StatusCode> {
    service::delete_message(&state.db, user.id, channel_id, message_id).await?;
    state
        .gateway
        .publish(Dispatch::MessageDelete {
            id: message_id,
            channel_id,
        })
        .await;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(
    post,
    path = "/channels/{channel_id}/attachments",
    tag = "messages",
    params(("channel_id" = Uuid, Path, description = "Text channel id")),
    security(("bearer" = [])),
    request_body = PrepareAttachment,
    responses(
        (status = 201, description = "Presigned PUT URL", body = UploadTicket),
        (status = 400, description = "Bad filename, type, or size"),
        (status = 401, description = "Missing or invalid token"),
        (status = 403, description = "Missing SEND_MESSAGES"),
        (status = 404, description = "Channel not found, or not a member"),
        (status = 503, description = "File storage is disabled")
    )
)]
async fn prepare_attachment(
    State(state): State<AppState>,
    user: AuthUser,
    Path(channel_id): Path<Uuid>,
    ValidJson(body): ValidJson<PrepareAttachment>,
) -> AppResult<(StatusCode, Json<UploadTicket>)> {
    state.gateway.allow_messages(user.id).await?;
    let (id, upload_url) = service::prepare_attachment(
        &state.db,
        state.storage.as_deref(),
        user.id,
        channel_id,
        &body.filename,
        &body.content_type,
        body.size_bytes,
    )
    .await?;
    Ok((StatusCode::CREATED, Json(UploadTicket { id, upload_url })))
}

#[utoipa::path(
    post,
    path = "/channels/{channel_id}/messages/{message_id}/reactions",
    tag = "messages",
    params(
        ("channel_id" = Uuid, Path, description = "Channel id"),
        ("message_id" = Uuid, Path, description = "Message id")
    ),
    security(("bearer" = [])),
    request_body = React,
    responses(
        (status = 200, description = "Reaction added, or already present", body = Message),
        (status = 400, description = "Invalid emoji"),
        (status = 401, description = "Missing or invalid token"),
        (status = 403, description = "Missing SEND_MESSAGES"),
        (status = 404, description = "Message not found")
    )
)]
async fn add_reaction(
    State(state): State<AppState>,
    user: AuthUser,
    Path((channel_id, message_id)): Path<(Uuid, Uuid)>,
    ValidJson(body): ValidJson<React>,
) -> AppResult<Json<Message>> {
    state.gateway.allow_messages(user.id).await?;
    let message = service::add_reaction(
        &state.db,
        state.storage.as_deref(),
        user.id,
        channel_id,
        message_id,
        &body.emoji,
    )
    .await?;
    state
        .gateway
        .publish(Dispatch::MessageUpdate(message.clone()))
        .await;
    Ok(Json(message))
}

#[utoipa::path(
    delete,
    path = "/channels/{channel_id}/messages/{message_id}/reactions/{emoji}",
    tag = "messages",
    params(
        ("channel_id" = Uuid, Path, description = "Channel id"),
        ("message_id" = Uuid, Path, description = "Message id"),
        ("emoji" = String, Path, description = "Percent-encoded emoji")
    ),
    security(("bearer" = [])),
    responses(
        (status = 200, description = "Own reaction removed", body = Message),
        (status = 400, description = "Invalid emoji"),
        (status = 401, description = "Missing or invalid token"),
        (status = 403, description = "Missing SEND_MESSAGES"),
        (status = 404, description = "Message not found")
    )
)]
async fn remove_reaction(
    State(state): State<AppState>,
    user: AuthUser,
    Path((channel_id, message_id, emoji)): Path<(Uuid, Uuid, String)>,
) -> AppResult<Json<Message>> {
    state.gateway.allow_messages(user.id).await?;
    let message = service::remove_reaction(
        &state.db,
        state.storage.as_deref(),
        user.id,
        channel_id,
        message_id,
        &emoji,
    )
    .await?;
    state
        .gateway
        .publish(Dispatch::MessageUpdate(message.clone()))
        .await;
    Ok(Json(message))
}

#[utoipa::path(
    get,
    path = "/guilds/{guild_id}/unreads",
    tag = "channels",
    params(("guild_id" = Uuid, Path, description = "Guild id")),
    security(("bearer" = [])),
    responses(
        (status = 200, description = "Text channels with unread messages from other people", body = Vec<Unread>),
        (status = 401, description = "Missing or invalid token"),
        (status = 403, description = "Missing VIEW_CHANNEL"),
        (status = 404, description = "Not a member")
    )
)]
async fn list_unreads(
    State(state): State<AppState>,
    user: AuthUser,
    Path(guild_id): Path<Uuid>,
) -> AppResult<Json<Vec<Unread>>> {
    Ok(Json(
        service::list_unreads(&state.db, user.id, guild_id).await?,
    ))
}

#[utoipa::path(
    post,
    path = "/channels/{channel_id}/read",
    tag = "messages",
    params(("channel_id" = Uuid, Path, description = "Text channel id")),
    security(("bearer" = [])),
    request_body = MarkRead,
    responses(
        (status = 204, description = "Read cursor moved forward, or already ahead"),
        (status = 400, description = "Message is not in this channel"),
        (status = 401, description = "Missing or invalid token"),
        (status = 403, description = "Missing VIEW_CHANNEL"),
        (status = 404, description = "Channel not found, or not a member")
    )
)]
async fn mark_read(
    State(state): State<AppState>,
    user: AuthUser,
    Path(channel_id): Path<Uuid>,
    ValidJson(body): ValidJson<MarkRead>,
) -> AppResult<StatusCode> {
    service::mark_read(&state.db, user.id, channel_id, body.message_id).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(
    get,
    path = "/guilds/{guild_id}/search",
    tag = "messages",
    params(
        ("guild_id" = Uuid, Path, description = "Guild id"),
        ("q" = String, Query, description = "Substring, 2..=80 characters")
    ),
    security(("bearer" = [])),
    responses(
        (status = 200, description = "Newest matching messages", body = Vec<Message>),
        (status = 400, description = "Query length is out of range"),
        (status = 401, description = "Missing or invalid token"),
        (status = 403, description = "Missing VIEW_CHANNEL"),
        (status = 404, description = "Not a member")
    )
)]
async fn search_messages(
    State(state): State<AppState>,
    user: AuthUser,
    Path(guild_id): Path<Uuid>,
    Query(query): Query<SearchQuery>,
) -> AppResult<Json<Vec<Message>>> {
    state.gateway.allow_search(user.id).await?;
    Ok(Json(
        service::search(
            &state.db,
            state.storage.as_deref(),
            user.id,
            guild_id,
            &query.q,
        )
        .await?,
    ))
}

struct SecurityAddon;

impl utoipa::Modify for SecurityAddon {
    fn modify(&self, openapi: &mut utoipa::openapi::OpenApi) {
        if let Some(components) = openapi.components.as_mut() {
            components.add_security_scheme(
                "bearer",
                utoipa::openapi::security::SecurityScheme::Http(
                    utoipa::openapi::security::HttpBuilder::new()
                        .scheme(utoipa::openapi::security::HttpAuthScheme::Bearer)
                        .bearer_format("JWT")
                        .description(Some("Access token from /auth/login or /auth/register"))
                        .build(),
                ),
            );
        }
    }
}

#[derive(OpenApi)]
#[openapi(
    info(
        title = "voicechach",
        version = "0.1.0",
        description = "Text chat: guilds, channels, direct messages. Auth lives at /auth, health at /health."
    ),
    paths(
        list_guilds,
        list_directs,
        open_direct,
        create_guild,
        join_guild,
        get_guild,
        list_channels,
        create_channel,
        list_roles,
        create_role,
        update_role,
        assign_role,
        list_messages,
        create_message,
        prepare_attachment,
        add_reaction,
        remove_reaction,
        list_unreads,
        mark_read,
        search_messages,
        join_voice,
        sfu_ice,
        update_message,
        delete_message
    ),
    tags(
        (name = "direct", description = "One-to-one conversations"),
        (name = "guilds", description = "Servers, members and roles"),
        (name = "channels", description = "Text and voice channels"),
        (name = "messages", description = "Text messages, newest first")
    ),
    modifiers(&SecurityAddon)
)]
pub(crate) struct ApiDoc;

#[derive(serde::Serialize, ToSchema)]
struct VoiceTicket {
    #[serde(skip_serializing_if = "Option::is_none")]
    turn: Option<TurnAccess>,
    can_speak: bool,
    url: String,
    token: String,
}

#[derive(serde::Serialize, ToSchema)]
struct TurnAccess {
    urls: Vec<String>,
    username: String,
    credential: String,
    relay_only: bool,
}

// coturn REST API: Unix expiry + user id, signed with the shared secret.
// Allow ICE restarts beyond the 120-second LiveKit admission window.
fn turn_access(turn: &crate::config::TurnSettings, user: Uuid, now: i64) -> TurnAccess {
    use base64::{Engine, engine::general_purpose::STANDARD};
    use hmac::{Hmac, KeyInit, Mac};

    let username = format!("{}:{user}", now + 3600);
    let mut mac = Hmac::<sha1::Sha1>::new_from_slice(turn.secret.as_bytes())
        .expect("HMAC accepts any key length");
    mac.update(username.as_bytes());
    TurnAccess {
        urls: turn.urls.clone(),
        username,
        credential: STANDARD.encode(mac.finalize().into_bytes()),
        relay_only: turn.relay_only,
    }
}

#[derive(serde::Serialize, ToSchema)]
struct IceConfig {
    #[serde(skip_serializing_if = "Option::is_none")]
    turn: Option<TurnAccess>,
}

#[utoipa::path(
    post, path = "/channels/{channel_id}/voice/ice", tag = "channels",
    params(("channel_id" = Uuid, Path, description = "Voice channel id")),
    security(("bearer" = [])),
    responses(
        (status = 200, description = "ICE settings for the native SFU", body = IceConfig),
        (status = 400, description = "Not a voice channel"),
        (status = 401, description = "Missing or invalid token"),
        (status = 403, description = "Missing VIEW_CHANNEL"),
        (status = 404, description = "Unknown channel or not a member"),
        (status = 503, description = "SFU disabled")
    )
)]
async fn sfu_ice(
    State(state): State<AppState>,
    user: AuthUser,
    Path(channel_id): Path<Uuid>,
) -> AppResult<impl axum::response::IntoResponse> {
    use crate::error::AppError;
    let (channel, _) = service::readable_channel(&state.db, user.id, channel_id).await?;
    if channel.kind != "voice" {
        return Err(AppError::BadRequest("voice channel required".into()));
    }
    if state.sfu_socket.is_none() {
        return Err(AppError::Unavailable("SFU disabled".into()));
    }
    let turn = state
        .sfu_turn
        .as_ref()
        .map(|config| turn_access(config, user.id, chrono::Utc::now().timestamp()));
    Ok((
        [(axum::http::header::CACHE_CONTROL, "no-store")],
        Json(IceConfig { turn }),
    ))
}

#[utoipa::path(
    post, path = "/channels/{channel_id}/voice", tag = "channels",
    params(("channel_id" = Uuid, Path, description = "Voice channel id")),
    security(("bearer" = [])),
    responses(
        (status = 200, description = "LiveKit room ticket", body = VoiceTicket),
        (status = 400, description = "Not a voice channel"),
        (status = 401, description = "Missing or invalid token"),
        (status = 403, description = "Missing VIEW_CHANNEL"),
        (status = 404, description = "Unknown channel or not a member"),
        (status = 503, description = "Voice disabled or LiveKit unavailable")
    )
)]
async fn join_voice(
    State(state): State<AppState>,
    user: AuthUser,
    Path(channel_id): Path<Uuid>,
) -> AppResult<impl axum::response::IntoResponse> {
    use crate::error::AppError;
    let (channel, _) = service::readable_channel(&state.db, user.id, channel_id).await?;
    if channel.kind != "voice" {
        return Err(AppError::BadRequest("voice channel required".into()));
    }
    let voice = state
        .voice
        .as_ref()
        .ok_or_else(|| AppError::Unavailable("voice disabled".into()))?;
    let account = crate::users::repo::find_by_id(&state.db, user.id)
        .await?
        .ok_or(AppError::Unauthorized)?;
    let (room, can_speak) = service::voice_room(&state.db, voice, user.id, &channel).await?;
    let now = chrono::Utc::now().timestamp();
    let claims = serde_json::json!({
        "iss": voice.api_key, "sub": user.id, "name": account.username,
        "iat": now, "exp": now + 120,
        "video": {
            "roomJoin": true, "room": room,
            "canPublish": can_speak,
            "canPublishSources": if can_speak { vec!["microphone"] } else { vec![] },
            "canSubscribe": true, "canPublishData": false
        }
    });
    let token = jsonwebtoken::encode(
        &jsonwebtoken::Header::default(),
        &claims,
        &jsonwebtoken::EncodingKey::from_secret(voice.api_secret.as_bytes()),
    )
    .map_err(anyhow::Error::from)?;
    Ok((
        [(axum::http::header::CACHE_CONTROL, "no-store")],
        Json(VoiceTicket {
            turn: voice
                .turn
                .as_ref()
                .map(|turn| turn_access(turn, user.id, now)),
            can_speak,
            url: voice.url.clone(),
            token,
        }),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn turn_rest_credentials_verify_for_the_issued_username() {
        use base64::{Engine, engine::general_purpose::STANDARD};
        use hmac::{Hmac, KeyInit, Mac};

        let turn = crate::config::TurnSettings {
            urls: vec!["turn:localhost:3478".into()],
            secret: "local-turn-only-change-me-0123456789abcdef".into(),
            relay_only: true,
        };
        let access = turn_access(&turn, Uuid::nil(), 1_700_000_000);
        assert_eq!(access.username, format!("1700003600:{}", Uuid::nil()));
        let signature = STANDARD.decode(&access.credential).unwrap();
        let mut verifier = Hmac::<sha1::Sha1>::new_from_slice(turn.secret.as_bytes()).unwrap();
        verifier.update(access.username.as_bytes());
        verifier.verify_slice(&signature).unwrap();
        assert!(access.relay_only);
        assert_eq!(access.urls, turn.urls);
    }
}
