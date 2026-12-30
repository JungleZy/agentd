use super::*;

impl Database {
    pub fn create_bot(
        &self,
        project_id: ProjectId,
        name: String,
        role: String,
        agent_kind: AgentKind,
        system_prompt: String,
    ) -> Result<Bot, StorageError> {
        let now = Utc::now();
        let bot = Bot {
            id: Uuid::new_v4(),
            project_id,
            name,
            role,
            agent_kind,
            system_prompt,
            soul_markdown: String::new(),
            memory_markdown: String::new(),
            created_at: now,
            updated_at: now,
            version: 1,
        };
        let mut connection = self.lock();
        let transaction = connection.transaction()?;
        transaction.execute(
            "INSERT INTO bots (id, project_id, name, role, agent_kind, system_prompt, soul_markdown, memory_markdown, created_at, updated_at, version) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                bot.id.to_string(),
                bot.project_id.to_string(),
                &bot.name,
                &bot.role,
                encode_agent_kind(bot.agent_kind),
                &bot.system_prompt,
                &bot.soul_markdown,
                &bot.memory_markdown,
                bot.created_at.to_rfc3339(),
                bot.updated_at.to_rfc3339(),
                bot.version,
            ],
        )?;
        append_event_tx(
            &transaction,
            "bot.created",
            "bot",
            bot.id.to_string(),
            serde_json::json!({
                "id": bot.id,
                "project_id": bot.project_id,
                "name": bot.name,
                "role": bot.role,
                "agent_kind": encode_agent_kind(bot.agent_kind),
                "created_at": bot.created_at,
                "updated_at": bot.updated_at,
                "version": bot.version,
            }),
            now,
        )?;
        transaction.commit()?;
        drop(connection);
        self.notify_events();
        Ok(bot)
    }

    pub fn list_bots(&self, project_id: ProjectId) -> Result<Vec<Bot>, StorageError> {
        let connection = self.lock();
        let mut statement = connection.prepare(
            "SELECT id, project_id, name, role, agent_kind, system_prompt, soul_markdown, memory_markdown, created_at, updated_at, version FROM bots WHERE project_id = ?1 ORDER BY created_at ASC",
        )?;
        let rows = statement.query_map([project_id.to_string()], map_bot)?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(StorageError::from)
    }

    pub fn get_bot(&self, bot_id: BotId) -> Result<Bot, StorageError> {
        let connection = self.lock();
        find_bot(&connection, bot_id)?.ok_or_else(|| StorageError::NotFound {
            kind: "bot",
            id: bot_id.to_string(),
        })
    }
}
