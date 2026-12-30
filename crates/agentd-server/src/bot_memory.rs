use super::*;
use agentd_protocol::{
    AppendBotMemoryFactRequestDto, BotMemoryNoteResponseDto, BotMemoryNotesResponseDto,
    BotMemoryResponseDto, BotMemorySearchResponseDto, BotSoulResponseDto,
    DeleteBotMemoryNoteRequestDto, UpdateBotMemoryRequestDto, UpdateBotSoulRequestDto,
    UpsertBotMemoryNoteRequestDto,
};

#[derive(Debug, Deserialize, Default)]
pub(crate) struct BotMemoryNotesQuery {
    pub(crate) q: Option<String>,
    pub(crate) limit: Option<usize>,
}

#[derive(Debug, Deserialize, Default)]
pub(crate) struct DeleteBotMemoryNoteQuery {
    pub(crate) expected_version: Option<i64>,
}

fn check_protocol(protocol: u32) -> Result<(), ApiError> {
    if protocol != PROTOCOL_VERSION {
        return Err(ApiError::BadRequest(format!(
            "unsupported bot memory protocol {protocol}"
        )));
    }
    Ok(())
}

fn soul_response(bot: agentd_domain::Bot) -> Json<BotSoulResponseDto> {
    Json(BotSoulResponseDto {
        protocol: PROTOCOL_VERSION,
        bot_id: bot.id,
        soul_markdown: bot.soul_markdown,
        version: bot.version,
    })
}

fn memory_response(bot: agentd_domain::Bot) -> Json<BotMemoryResponseDto> {
    Json(BotMemoryResponseDto {
        protocol: PROTOCOL_VERSION,
        bot_id: bot.id,
        memory_markdown: bot.memory_markdown,
        version: bot.version,
    })
}

pub(crate) async fn get_bot_soul(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(bot_id): Path<Uuid>,
) -> Result<Json<BotSoulResponseDto>, ApiError> {
    authenticate(&headers, &state, "project:read")?;
    Ok(soul_response(state.database.get_bot(bot_id)?))
}

pub(crate) async fn update_bot_soul(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(bot_id): Path<Uuid>,
    Json(request): Json<UpdateBotSoulRequestDto>,
) -> Result<Json<BotSoulResponseDto>, ApiError> {
    authenticate(&headers, &state, "project:write")?;
    check_protocol(request.protocol)?;
    let bot =
        state
            .database
            .update_bot_soul(bot_id, request.expected_version, request.soul_markdown)?;
    Ok(soul_response(bot))
}

pub(crate) async fn get_bot_memory(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(bot_id): Path<Uuid>,
) -> Result<Json<BotMemoryResponseDto>, ApiError> {
    authenticate(&headers, &state, "project:read")?;
    Ok(memory_response(state.database.get_bot(bot_id)?))
}

pub(crate) async fn update_bot_memory(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(bot_id): Path<Uuid>,
    Json(request): Json<UpdateBotMemoryRequestDto>,
) -> Result<Json<BotMemoryResponseDto>, ApiError> {
    authenticate(&headers, &state, "project:write")?;
    check_protocol(request.protocol)?;
    let bot = state.database.update_bot_memory(
        bot_id,
        request.expected_version,
        request.memory_markdown,
    )?;
    Ok(memory_response(bot))
}

pub(crate) async fn append_bot_memory_fact(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(bot_id): Path<Uuid>,
    Json(request): Json<AppendBotMemoryFactRequestDto>,
) -> Result<Json<BotMemoryResponseDto>, ApiError> {
    authenticate(&headers, &state, "project:write")?;
    check_protocol(request.protocol)?;
    let bot =
        state
            .database
            .append_bot_memory_fact(bot_id, request.expected_version, request.fact)?;
    Ok(memory_response(bot))
}

pub(crate) async fn list_bot_memory_notes(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(bot_id): Path<Uuid>,
    Query(query): Query<BotMemoryNotesQuery>,
) -> Result<Json<serde_json::Value>, ApiError> {
    authenticate(&headers, &state, "project:read")?;
    state.database.get_bot(bot_id)?;
    let Some(search_query) = query.q else {
        return Ok(Json(
            serde_json::to_value(BotMemoryNotesResponseDto {
                protocol: PROTOCOL_VERSION,
                bot_id,
                notes: state.database.list_bot_memory_notes(bot_id)?,
            })
            .expect("bot memory notes response serializes"),
        ));
    };
    if search_query.chars().count() > 256 {
        return Err(ApiError::BadRequest(
            "bot memory search query is too long".to_string(),
        ));
    }
    let limit = query.limit.unwrap_or(50).clamp(1, 50);
    Ok(Json(
        serde_json::to_value(BotMemorySearchResponseDto {
            protocol: PROTOCOL_VERSION,
            bot_id,
            query: search_query.clone(),
            limit,
            hits: state
                .database
                .search_bot_memory(bot_id, search_query, limit)?,
        })
        .expect("bot memory search response serializes"),
    ))
}

pub(crate) async fn get_bot_memory_note(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((bot_id, topic)): Path<(Uuid, String)>,
) -> Result<Json<BotMemoryNoteResponseDto>, ApiError> {
    authenticate(&headers, &state, "project:read")?;
    let note = state.database.get_bot_memory_note(bot_id, topic)?;
    Ok(Json(BotMemoryNoteResponseDto {
        protocol: PROTOCOL_VERSION,
        note,
    }))
}

pub(crate) async fn upsert_bot_memory_note(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((bot_id, topic)): Path<(Uuid, String)>,
    Json(request): Json<UpsertBotMemoryNoteRequestDto>,
) -> Result<Json<BotMemoryNoteResponseDto>, ApiError> {
    authenticate(&headers, &state, "project:write")?;
    check_protocol(request.protocol)?;
    let note = state.database.upsert_bot_memory_note(
        bot_id,
        topic,
        request.content,
        request.expected_version,
    )?;
    Ok(Json(BotMemoryNoteResponseDto {
        protocol: PROTOCOL_VERSION,
        note,
    }))
}

pub(crate) async fn delete_bot_memory_note(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((bot_id, topic)): Path<(Uuid, String)>,
    Query(query): Query<DeleteBotMemoryNoteQuery>,
    body: Option<Json<DeleteBotMemoryNoteRequestDto>>,
) -> Result<StatusCode, ApiError> {
    authenticate(&headers, &state, "project:write")?;
    if let Some(Json(request)) = body.as_ref() {
        check_protocol(request.protocol)?;
    }
    let expected_version = query
        .expected_version
        .or_else(|| {
            body.as_ref()
                .and_then(|Json(request)| request.expected_version)
        })
        .ok_or_else(|| ApiError::BadRequest("expected_version is required".to_string()))?;
    state
        .database
        .delete_bot_memory_note(bot_id, topic, expected_version)?;
    Ok(StatusCode::NO_CONTENT)
}
