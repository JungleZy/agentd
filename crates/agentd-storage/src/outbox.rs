use super::*;

impl Database {
    /// Persist an effect independently of a domain mutation.
    ///
    /// Domain transactions use [`enqueue_outbox_effect_tx`] so the state
    /// change and effect are committed atomically. This method is useful for
    /// callers that need to enqueue an effect on its own.
    pub fn enqueue_outbox_effect<T: Serialize>(
        &self,
        kind: impl Into<String>,
        entity_kind: impl Into<String>,
        entity_id: impl ToString,
        payload: T,
    ) -> Result<OutboxEffect, StorageError> {
        let mut connection = self.lock();
        let transaction = connection.transaction()?;
        let effect = enqueue_outbox_effect_tx(
            &transaction,
            kind.into(),
            entity_kind.into(),
            entity_id.to_string(),
            payload,
        )?;
        transaction.commit()?;
        Ok(effect)
    }

    /// Atomically claim pending effects for one effect worker.
    pub fn claim_pending_outbox_effects(
        &self,
        limit: usize,
    ) -> Result<Vec<OutboxEffect>, StorageError> {
        let mut connection = self.lock();
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut statement = transaction.prepare(
            "SELECT id FROM outbox_effects WHERE status = 'pending' ORDER BY created_at ASC, id ASC LIMIT ?1",
        )?;
        let ids = statement
            .query_map([limit as i64], |row| row.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        drop(statement);
        let now = Utc::now().to_rfc3339();
        for id in &ids {
            transaction.execute(
                "UPDATE outbox_effects SET status = 'processing', attempts = attempts + 1, updated_at = ?1 WHERE id = ?2 AND status = 'pending'",
                params![&now, id],
            )?;
        }
        let mut effects = Vec::with_capacity(ids.len());
        for id in &ids {
            if let Some(effect) = transaction
                .query_row(
                    "SELECT id, kind, entity_kind, entity_id, payload_json, status, attempts, last_error, created_at, updated_at FROM outbox_effects WHERE id = ?1",
                    [id],
                    map_outbox_effect,
                )
                .optional()?
            {
                if effect.status == OutboxStatus::Processing {
                    effects.push(effect);
                }
            }
        }
        transaction.commit()?;
        Ok(effects)
    }

    pub fn complete_outbox_effect(&self, effect_id: Uuid) -> Result<OutboxEffect, StorageError> {
        self.update_outbox_effect(effect_id, OutboxStatus::Completed, None)
    }

    pub fn fail_outbox_effect(
        &self,
        effect_id: Uuid,
        error: impl Into<String>,
    ) -> Result<OutboxEffect, StorageError> {
        self.update_outbox_effect(effect_id, OutboxStatus::Failed, Some(error.into()))
    }

    pub fn list_outbox_effects(
        &self,
        status_filter: Option<OutboxStatus>,
        limit: usize,
    ) -> Result<Vec<OutboxEffect>, StorageError> {
        let connection = self.lock();
        if let Some(status) = status_filter {
            let mut statement = connection.prepare(
                "SELECT id, kind, entity_kind, entity_id, payload_json, status, attempts, last_error, created_at, updated_at FROM outbox_effects WHERE status = ?1 ORDER BY created_at ASC, id ASC LIMIT ?2",
            )?;
            let rows = statement.query_map(
                params![encode_outbox_status(status), limit as i64],
                map_outbox_effect,
            )?;
            rows.collect::<Result<Vec<_>, _>>()
                .map_err(StorageError::from)
        } else {
            let mut statement = connection.prepare(
                "SELECT id, kind, entity_kind, entity_id, payload_json, status, attempts, last_error, created_at, updated_at FROM outbox_effects ORDER BY created_at ASC, id ASC LIMIT ?1",
            )?;
            let rows = statement.query_map([limit as i64], map_outbox_effect)?;
            rows.collect::<Result<Vec<_>, _>>()
                .map_err(StorageError::from)
        }
    }

    pub(crate) fn recover_unsettled_outbox_effects_tx(
        transaction: &Transaction<'_>,
    ) -> Result<usize, StorageError> {
        let now = Utc::now().to_rfc3339();
        Ok(transaction.execute(
            "UPDATE outbox_effects SET status = 'pending', updated_at = ?1 WHERE status = 'processing'",
            [&now],
        )?)
    }

    fn update_outbox_effect(
        &self,
        effect_id: Uuid,
        status: OutboxStatus,
        last_error: Option<String>,
    ) -> Result<OutboxEffect, StorageError> {
        let mut connection = self.lock();
        let transaction = connection.transaction()?;
        let now = Utc::now().to_rfc3339();
        let changed = transaction.execute(
            "UPDATE outbox_effects SET status = ?1, last_error = ?2, updated_at = ?3 WHERE id = ?4 AND status IN ('pending', 'processing')",
            params![
                encode_outbox_status(status),
                last_error,
                &now,
                effect_id.to_string(),
            ],
        )?;
        let effect = transaction
            .query_row(
                "SELECT id, kind, entity_kind, entity_id, payload_json, status, attempts, last_error, created_at, updated_at FROM outbox_effects WHERE id = ?1",
                [effect_id.to_string()],
                map_outbox_effect,
            )
            .optional()?
            .ok_or_else(|| StorageError::NotFound {
                kind: "outbox_effect",
                id: effect_id.to_string(),
            })?;
        if changed == 0 && effect.status != status {
            return Err(StorageError::InvalidIdentifier(
                "outbox effect is not pending or processing".to_string(),
            ));
        }
        transaction.commit()?;
        Ok(effect)
    }
}

pub(crate) fn enqueue_outbox_effect_tx<T: Serialize>(
    transaction: &Transaction<'_>,
    kind: String,
    entity_kind: String,
    entity_id: String,
    payload: T,
) -> Result<OutboxEffect, StorageError> {
    let payload_value = serde_json::to_value(payload)?;
    let payload_json = match payload_value {
        // Callers sometimes already hold a JSON document as a string. Keep it
        // as a document rather than introducing an extra JSON string layer.
        Value::String(value) => value,
        value => serde_json::to_string(&value)?,
    };
    let now = Utc::now();
    let effect = OutboxEffect {
        id: Uuid::new_v4(),
        kind,
        entity_kind,
        entity_id,
        payload_json,
        status: OutboxStatus::Pending,
        attempts: 0,
        last_error: None,
        created_at: now,
        updated_at: now,
    };
    transaction.execute(
        "INSERT INTO outbox_effects (id, kind, entity_kind, entity_id, payload_json, status, attempts, last_error, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        params![
            effect.id.to_string(),
            &effect.kind,
            &effect.entity_kind,
            &effect.entity_id,
            &effect.payload_json,
            encode_outbox_status(effect.status),
            effect.attempts,
            effect.last_error.as_deref(),
            effect.created_at.to_rfc3339(),
            effect.updated_at.to_rfc3339(),
        ],
    )?;
    Ok(effect)
}
