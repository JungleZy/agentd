use super::*;
use chrono::Duration;
use std::collections::HashSet;

/// Maximum number of claims a single call may make.  A caller supplied limit
/// is clamped to this value so one worker cannot monopolise the outbox.
pub const OUTBOX_MAX_CLAIM_BATCH: usize = 100;
/// Maximum number of attempts, including the current processing claim.
pub const OUTBOX_MAX_ATTEMPTS: i64 = 5;
/// Duration for which a claim is owned by its worker.
pub const OUTBOX_LEASE_SECONDS: i64 = 60;
/// Upper bound for retry delay after a failed attempt.
pub const OUTBOX_MAX_BACKOFF_SECONDS: i64 = 300;
const OUTBOX_BASE_BACKOFF_SECONDS: i64 = 1;
const OUTBOX_ERROR_FAILED: &str = "effect_failed";
const OUTBOX_ERROR_LEASE_EXPIRED: &str = "lease_expired";
const OUTBOX_ERROR_MAX_ATTEMPTS: &str = "max_attempts";
const OUTBOX_ERROR_NEEDS_RECONCILE: &str = "needs_reconcile";

/// Persisted states used by the outbox storage.  The domain crate predates the
/// recovery states, so the existing `OutboxEffect` view maps `dead` and
/// `needs_reconcile` to `OutboxStatus::Failed` for source compatibility.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutboxEffectState {
    Pending,
    Processing,
    Completed,
    Failed,
    Dead,
    NeedsReconcile,
}

impl OutboxEffectState {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Processing => "processing",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Dead => "dead",
            Self::NeedsReconcile => "needs_reconcile",
        }
    }
}

/// A claim returned to a worker.  The lease ID must be supplied when settling
/// the effect so a worker whose lease expired cannot settle a later attempt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutboxEffectLease {
    pub effect: OutboxEffect,
    pub lease_id: Uuid,
    pub lease_expires_at: DateTime<Utc>,
}

#[derive(Debug, Clone)]
struct CurrentOutboxState {
    state: OutboxEffectState,
    attempts: i64,
    lease_id: Option<String>,
    lease_expires_at: Option<String>,
}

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

    /// Claim pending or retryable effects with a stable worker identity.
    ///
    /// A repeated call by the same worker while its lease is valid returns the
    /// same claims without incrementing attempts.  A different worker can only
    /// claim an effect after the previous lease expires.  The claim batch is
    /// clamped to [`OUTBOX_MAX_CLAIM_BATCH`].
    pub fn claim_pending_outbox_effects_with_lease(
        &self,
        worker_id: Uuid,
        limit: usize,
    ) -> Result<Vec<OutboxEffectLease>, StorageError> {
        let limit = limit.min(OUTBOX_MAX_CLAIM_BATCH);
        if limit == 0 {
            return Ok(Vec::new());
        }

        let mut connection = self.lock();
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let now = Utc::now();
        let now_text = now.to_rfc3339();
        let worker_text = worker_id.to_string();
        let mut changed = false;

        // Expired leases are returned to the retry queue.  Reaching the
        // attempt bound while a worker is lost requires reconciliation rather
        // than another unbounded automatic side effect.
        let expired = transaction
            .prepare(
                "SELECT id, attempts FROM outbox_effects
                 WHERE status = 'processing'
                   AND (lease_expires_at IS NULL OR lease_expires_at <= ?1)
                 ORDER BY created_at ASC, id ASC",
            )?
            .query_map([&now_text], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        for (id, attempts) in expired {
            let (status, next_attempt_at, error_code) = if attempts >= OUTBOX_MAX_ATTEMPTS {
                (
                    OutboxEffectState::NeedsReconcile,
                    None,
                    OUTBOX_ERROR_NEEDS_RECONCILE,
                )
            } else {
                (
                    OutboxEffectState::Pending,
                    Some(now_text.as_str()),
                    OUTBOX_ERROR_LEASE_EXPIRED,
                )
            };
            let updated = transaction.execute(
                "UPDATE outbox_effects
                 SET status = ?1, lease_id = NULL, lease_owner = NULL,
                     lease_expires_at = NULL, next_attempt_at = ?2,
                     last_error = ?3, updated_at = ?4
                 WHERE id = ?5 AND status = 'processing'
                   AND (lease_expires_at IS NULL OR lease_expires_at <= ?4)",
                params![status.as_str(), next_attempt_at, error_code, &now_text, &id,],
            )?;
            if updated == 1 {
                append_outbox_event(
                    &transaction,
                    "outbox_effect.lease_expired",
                    &id,
                    status,
                    attempts,
                    Some(error_code),
                    now,
                )?;
                changed = true;
            }
        }

        // Old databases can contain a retryable row at the attempt bound.  Do
        // not let such a row bypass the explicit dead state.
        let exhausted = transaction
            .prepare(
                "SELECT id, attempts FROM outbox_effects
                 WHERE status = 'failed' AND attempts >= ?1
                 ORDER BY created_at ASC, id ASC",
            )?
            .query_map([OUTBOX_MAX_ATTEMPTS], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        for (id, attempts) in exhausted {
            let updated = transaction.execute(
                "UPDATE outbox_effects
                 SET status = 'dead', lease_id = NULL, lease_owner = NULL,
                     lease_expires_at = NULL, next_attempt_at = NULL,
                     last_error = ?1, updated_at = ?2
                 WHERE id = ?3 AND status = 'failed' AND attempts >= ?4",
                params![
                    OUTBOX_ERROR_MAX_ATTEMPTS,
                    &now_text,
                    &id,
                    OUTBOX_MAX_ATTEMPTS
                ],
            )?;
            if updated == 1 {
                append_outbox_event(
                    &transaction,
                    "outbox_effect.dead",
                    &id,
                    OutboxEffectState::Dead,
                    attempts,
                    Some(OUTBOX_ERROR_MAX_ATTEMPTS),
                    now,
                )?;
                changed = true;
            }
        }

        let mut claims = Vec::with_capacity(limit);
        let owned = transaction
            .prepare(
                "SELECT id, lease_id, lease_expires_at FROM outbox_effects
                 WHERE status = 'processing' AND lease_owner = ?1
                   AND lease_expires_at > ?2
                 ORDER BY created_at ASC, id ASC LIMIT ?3",
            )?
            .query_map(params![&worker_text, &now_text, limit as i64], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?;

        let mut selected_ids = HashSet::new();
        for (id, lease_text, expires_text) in owned {
            let lease_id = Uuid::parse_str(&lease_text)
                .map_err(|_| StorageError::InvalidIdentifier("outbox lease is invalid".into()))?;
            let lease_expires_at = parse_time(expires_text).map_err(StorageError::from)?;
            claims.push(OutboxEffectLease {
                effect: fetch_outbox_effect_tx(&transaction, &id)?,
                lease_id,
                lease_expires_at,
            });
            selected_ids.insert(id);
        }

        let remaining = limit.saturating_sub(claims.len());
        if remaining > 0 {
            let available = transaction
                .prepare(
                    "SELECT id FROM outbox_effects
                     WHERE status IN ('pending', 'failed')
                       AND attempts < ?1
                       AND (next_attempt_at IS NULL OR next_attempt_at <= ?2)
                     ORDER BY created_at ASC, id ASC LIMIT ?3",
                )?
                .query_map(
                    params![OUTBOX_MAX_ATTEMPTS, &now_text, remaining as i64],
                    |row| row.get::<_, String>(0),
                )?
                .collect::<Result<Vec<_>, _>>()?;
            let lease_expires_at = now + Duration::seconds(OUTBOX_LEASE_SECONDS);
            let lease_expires_text = lease_expires_at.to_rfc3339();
            for id in available {
                if selected_ids.contains(&id) {
                    continue;
                }
                let lease_id = Uuid::new_v4();
                let changed_row = transaction.execute(
                    "UPDATE outbox_effects
                     SET status = 'processing', attempts = attempts + 1,
                         lease_id = ?1, lease_owner = ?2, lease_expires_at = ?3,
                         next_attempt_at = NULL, last_error = NULL, updated_at = ?4
                     WHERE id = ?5 AND status IN ('pending', 'failed')
                       AND attempts < ?6
                       AND (next_attempt_at IS NULL OR next_attempt_at <= ?4)",
                    params![
                        lease_id.to_string(),
                        &worker_text,
                        &lease_expires_text,
                        &now_text,
                        &id,
                        OUTBOX_MAX_ATTEMPTS,
                    ],
                )?;
                if changed_row == 1 {
                    append_outbox_event(
                        &transaction,
                        "outbox_effect.claimed",
                        &id,
                        OutboxEffectState::Processing,
                        attempts_after_claim(&transaction, &id)?,
                        None,
                        now,
                    )?;
                    claims.push(OutboxEffectLease {
                        effect: fetch_outbox_effect_tx(&transaction, &id)?,
                        lease_id,
                        lease_expires_at,
                    });
                    selected_ids.insert(id);
                    changed = true;
                }
            }
        }

        transaction.commit()?;
        drop(connection);
        if changed {
            self.notify_events();
        }
        Ok(claims)
    }

    /// Alias that makes the worker ownership requirement explicit at call
    /// sites while retaining the same idempotent implementation.
    pub fn claim_pending_outbox_effects_for_worker(
        &self,
        worker_id: Uuid,
        limit: usize,
    ) -> Result<Vec<OutboxEffectLease>, StorageError> {
        self.claim_pending_outbox_effects_with_lease(worker_id, limit)
    }

    /// Compatibility wrapper for callers that predate explicit worker leases.
    /// New workers should use [`Database::claim_pending_outbox_effects_with_lease`].
    pub fn claim_pending_outbox_effects(
        &self,
        limit: usize,
    ) -> Result<Vec<OutboxEffect>, StorageError> {
        let worker_id = Uuid::new_v4();
        Ok(self
            .claim_pending_outbox_effects_with_lease(worker_id, limit)?
            .into_iter()
            .map(|claim| claim.effect)
            .collect())
    }

    /// Complete an effect held by a specific lease.
    pub fn complete_outbox_effect_with_lease(
        &self,
        effect_id: Uuid,
        lease_id: Uuid,
    ) -> Result<OutboxEffect, StorageError> {
        let mut connection = self.lock();
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let now = Utc::now();
        let current = current_outbox_state_tx(&transaction, effect_id)?;
        let Some(CurrentOutboxState {
            state,
            attempts,
            lease_id: current_lease,
            lease_expires_at,
        }) = current
        else {
            return Err(StorageError::NotFound {
                kind: "outbox_effect",
                id: effect_id.to_string(),
            });
        };
        if state != OutboxEffectState::Processing {
            let effect = fetch_outbox_effect_tx(&transaction, &effect_id.to_string())?;
            if matches!(
                state,
                OutboxEffectState::Completed
                    | OutboxEffectState::Failed
                    | OutboxEffectState::Dead
                    | OutboxEffectState::NeedsReconcile
            ) {
                transaction.commit()?;
                return Ok(effect);
            }
            return Err(StorageError::InvalidIdentifier(
                "outbox effect lease is invalid".into(),
            ));
        }
        if current_lease.as_deref() != Some(lease_id.to_string().as_str())
            || !lease_is_valid(lease_expires_at.as_deref(), now)
        {
            return Err(StorageError::InvalidIdentifier(
                "outbox effect lease is invalid".into(),
            ));
        }
        let now_text = now.to_rfc3339();
        let changed = transaction.execute(
            "UPDATE outbox_effects
             SET status = 'completed', last_error = NULL, lease_id = NULL,
                 lease_owner = NULL, lease_expires_at = NULL, next_attempt_at = NULL,
                 updated_at = ?1
             WHERE id = ?2 AND status = 'processing' AND lease_id = ?3
               AND lease_expires_at > ?1",
            params![&now_text, effect_id.to_string(), lease_id.to_string()],
        )?;
        if changed != 1 {
            return Err(StorageError::InvalidIdentifier(
                "outbox effect lease is invalid".into(),
            ));
        }
        append_outbox_event(
            &transaction,
            "outbox_effect.completed",
            &effect_id.to_string(),
            OutboxEffectState::Completed,
            attempts,
            None,
            now,
        )?;
        let effect = fetch_outbox_effect_tx(&transaction, &effect_id.to_string())?;
        transaction.commit()?;
        drop(connection);
        self.notify_events();
        Ok(effect)
    }

    /// Complete an effect through the source-compatible API.  The transition
    /// is idempotent for every terminal state and refuses an expired lease.
    pub fn complete_outbox_effect(&self, effect_id: Uuid) -> Result<OutboxEffect, StorageError> {
        self.settle_outbox_effect_legacy(effect_id, true, None)
    }

    /// Fail an effect through the source-compatible API.  The input is reduced
    /// to a fixed error code before persistence, and retryable failures receive
    /// a bounded exponential delay.
    pub fn fail_outbox_effect(
        &self,
        effect_id: Uuid,
        error: impl Into<String>,
    ) -> Result<OutboxEffect, StorageError> {
        self.settle_outbox_effect_legacy(effect_id, false, Some(error.into()))
    }

    /// Fail an effect held by a specific lease.  The effect enters `failed`
    /// until the attempt bound is reached, then enters explicit `dead` state.
    pub fn fail_outbox_effect_with_lease(
        &self,
        effect_id: Uuid,
        lease_id: Uuid,
        error: impl Into<String>,
    ) -> Result<OutboxEffect, StorageError> {
        self.fail_outbox_effect_with_lease_inner(effect_id, Some(lease_id), error.into())
    }

    /// Explicitly move a leased effect to reconciliation-required state.
    pub fn needs_reconcile_outbox_effect_with_lease(
        &self,
        effect_id: Uuid,
        lease_id: Uuid,
        error: impl Into<String>,
    ) -> Result<OutboxEffect, StorageError> {
        self.explicit_terminal_with_lease(
            effect_id,
            lease_id,
            OutboxEffectState::NeedsReconcile,
            error.into(),
        )
    }

    /// Alias for callers that use imperative naming for the reconciliation
    /// transition.
    pub fn mark_outbox_effect_needs_reconcile_with_lease(
        &self,
        effect_id: Uuid,
        lease_id: Uuid,
        error: impl Into<String>,
    ) -> Result<OutboxEffect, StorageError> {
        self.needs_reconcile_outbox_effect_with_lease(effect_id, lease_id, error)
    }

    /// Explicitly move a leased effect to the dead terminal state.  Automatic
    /// retries use the same transition when the attempt bound is reached.
    pub fn dead_outbox_effect_with_lease(
        &self,
        effect_id: Uuid,
        lease_id: Uuid,
        error: impl Into<String>,
    ) -> Result<OutboxEffect, StorageError> {
        self.explicit_terminal_with_lease(
            effect_id,
            lease_id,
            OutboxEffectState::Dead,
            error.into(),
        )
    }

    /// Alias for the explicit dead transition.
    pub fn mark_outbox_effect_dead_with_lease(
        &self,
        effect_id: Uuid,
        lease_id: Uuid,
        error: impl Into<String>,
    ) -> Result<OutboxEffect, StorageError> {
        self.dead_outbox_effect_with_lease(effect_id, lease_id, error)
    }

    /// Read the persisted state, including recovery states that predate the
    /// public domain enum.
    pub fn outbox_effect_state(&self, effect_id: Uuid) -> Result<OutboxEffectState, StorageError> {
        let connection = self.lock();
        let raw = connection
            .query_row(
                "SELECT status FROM outbox_effects WHERE id = ?1",
                [effect_id.to_string()],
                |row| row.get::<_, String>(0),
            )
            .optional()?;
        raw.map(|value| decode_outbox_effect_state(&value))
            .transpose()?
            .ok_or_else(|| StorageError::NotFound {
                kind: "outbox_effect",
                id: effect_id.to_string(),
            })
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
                map_outbox_effect_compat,
            )?;
            rows.collect::<Result<Vec<_>, _>>()
                .map_err(StorageError::from)
        } else {
            let mut statement = connection.prepare(
                "SELECT id, kind, entity_kind, entity_id, payload_json, status, attempts, last_error, created_at, updated_at FROM outbox_effects ORDER BY created_at ASC, id ASC LIMIT ?1",
            )?;
            let rows = statement.query_map([limit as i64], map_outbox_effect_compat)?;
            rows.collect::<Result<Vec<_>, _>>()
                .map_err(StorageError::from)
        }
    }

    pub(crate) fn recover_unsettled_outbox_effects_tx(
        transaction: &Transaction<'_>,
    ) -> Result<usize, StorageError> {
        let now = Utc::now();
        let now_text = now.to_rfc3339();
        let rows = transaction
            .prepare(
                "SELECT id, attempts FROM outbox_effects
                 WHERE status = 'processing' ORDER BY created_at ASC, id ASC",
            )?
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        let mut recovered = 0;
        for (id, attempts) in rows {
            let (status, next_attempt_at, code) = if attempts >= OUTBOX_MAX_ATTEMPTS {
                (
                    OutboxEffectState::NeedsReconcile,
                    None,
                    OUTBOX_ERROR_NEEDS_RECONCILE,
                )
            } else {
                (
                    OutboxEffectState::Pending,
                    Some(now_text.clone()),
                    OUTBOX_ERROR_LEASE_EXPIRED,
                )
            };
            let changed = transaction.execute(
                "UPDATE outbox_effects
                 SET status = ?1, lease_id = NULL, lease_owner = NULL,
                     lease_expires_at = NULL, next_attempt_at = ?2,
                     last_error = ?3, updated_at = ?4
                 WHERE id = ?5 AND status = 'processing'",
                params![status.as_str(), next_attempt_at, code, &now_text, &id],
            )?;
            if changed == 1 {
                append_outbox_event(
                    transaction,
                    "outbox_effect.recovered",
                    &id,
                    status,
                    attempts,
                    Some(code),
                    now,
                )?;
                recovered += 1;
            }
        }
        Ok(recovered)
    }

    fn settle_outbox_effect_legacy(
        &self,
        effect_id: Uuid,
        complete: bool,
        error: Option<String>,
    ) -> Result<OutboxEffect, StorageError> {
        let mut connection = self.lock();
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let now = Utc::now();
        let Some(CurrentOutboxState {
            state,
            attempts,
            lease_expires_at,
            ..
        }) = current_outbox_state_tx(&transaction, effect_id)?
        else {
            return Err(StorageError::NotFound {
                kind: "outbox_effect",
                id: effect_id.to_string(),
            });
        };
        let current_effect = fetch_outbox_effect_tx(&transaction, &effect_id.to_string())?;

        if matches!(
            state,
            OutboxEffectState::Completed
                | OutboxEffectState::Dead
                | OutboxEffectState::NeedsReconcile
                | OutboxEffectState::Failed
        ) {
            transaction.commit()?;
            return Ok(current_effect);
        }
        if state == OutboxEffectState::Processing
            && !lease_is_valid(lease_expires_at.as_deref(), now)
        {
            return Err(StorageError::InvalidIdentifier(
                "outbox effect lease is invalid".into(),
            ));
        }

        let now_text = now.to_rfc3339();
        let (target_state, next_attempt_at, code) = if complete {
            (OutboxEffectState::Completed, None, None)
        } else if attempts >= OUTBOX_MAX_ATTEMPTS {
            (
                OutboxEffectState::Dead,
                None,
                Some(OUTBOX_ERROR_MAX_ATTEMPTS),
            )
        } else {
            (
                OutboxEffectState::Failed,
                Some((now + Duration::seconds(backoff_seconds(attempts))).to_rfc3339()),
                Some(normalize_outbox_error_code(
                    error.as_deref().unwrap_or_default(),
                )),
            )
        };
        let changed = transaction.execute(
            "UPDATE outbox_effects
             SET status = ?1, last_error = ?2, lease_id = NULL, lease_owner = NULL,
                 lease_expires_at = NULL, next_attempt_at = ?3, updated_at = ?4
             WHERE id = ?5 AND status IN ('pending', 'processing')",
            params![
                target_state.as_str(),
                code,
                next_attempt_at,
                &now_text,
                effect_id.to_string(),
            ],
        )?;
        if changed != 1 {
            let effect = fetch_outbox_effect_tx(&transaction, &effect_id.to_string())?;
            transaction.commit()?;
            return Ok(effect);
        }
        append_outbox_event(
            &transaction,
            if complete {
                "outbox_effect.completed"
            } else if target_state == OutboxEffectState::Dead {
                "outbox_effect.dead"
            } else {
                "outbox_effect.failed"
            },
            &effect_id.to_string(),
            target_state,
            attempts,
            code,
            now,
        )?;
        let effect = fetch_outbox_effect_tx(&transaction, &effect_id.to_string())?;
        transaction.commit()?;
        drop(connection);
        self.notify_events();
        Ok(effect)
    }

    fn fail_outbox_effect_with_lease_inner(
        &self,
        effect_id: Uuid,
        lease_id: Option<Uuid>,
        error: String,
    ) -> Result<OutboxEffect, StorageError> {
        let mut connection = self.lock();
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let now = Utc::now();
        let Some(CurrentOutboxState {
            state,
            attempts,
            lease_id: current_lease,
            lease_expires_at,
        }) = current_outbox_state_tx(&transaction, effect_id)?
        else {
            return Err(StorageError::NotFound {
                kind: "outbox_effect",
                id: effect_id.to_string(),
            });
        };
        let current_effect = fetch_outbox_effect_tx(&transaction, &effect_id.to_string())?;
        if matches!(
            state,
            OutboxEffectState::Completed
                | OutboxEffectState::Failed
                | OutboxEffectState::Dead
                | OutboxEffectState::NeedsReconcile
        ) {
            transaction.commit()?;
            return Ok(current_effect);
        }
        if let Some(lease_id) = lease_id {
            if state != OutboxEffectState::Processing
                || current_lease.as_deref() != Some(lease_id.to_string().as_str())
                || !lease_is_valid(lease_expires_at.as_deref(), now)
            {
                return Err(StorageError::InvalidIdentifier(
                    "outbox effect lease is invalid".into(),
                ));
            }
        } else if state == OutboxEffectState::Processing
            && !lease_is_valid(lease_expires_at.as_deref(), now)
        {
            return Err(StorageError::InvalidIdentifier(
                "outbox effect lease is invalid".into(),
            ));
        }

        let (target_state, next_attempt_at, code) = if attempts >= OUTBOX_MAX_ATTEMPTS {
            (OutboxEffectState::Dead, None, OUTBOX_ERROR_MAX_ATTEMPTS)
        } else {
            (
                OutboxEffectState::Failed,
                Some((now + Duration::seconds(backoff_seconds(attempts))).to_rfc3339()),
                normalize_outbox_error_code(&error),
            )
        };
        let now_text = now.to_rfc3339();
        let changed = if let Some(lease_id) = lease_id {
            transaction.execute(
                "UPDATE outbox_effects
                 SET status = ?1, last_error = ?2, lease_id = NULL, lease_owner = NULL,
                     lease_expires_at = NULL, next_attempt_at = ?3, updated_at = ?4
                 WHERE id = ?5 AND status = 'processing' AND lease_id = ?6
                   AND lease_expires_at > ?4",
                params![
                    target_state.as_str(),
                    code,
                    next_attempt_at,
                    &now_text,
                    effect_id.to_string(),
                    lease_id.to_string(),
                ],
            )?
        } else {
            transaction.execute(
                "UPDATE outbox_effects
                 SET status = ?1, last_error = ?2, lease_id = NULL, lease_owner = NULL,
                     lease_expires_at = NULL, next_attempt_at = ?3, updated_at = ?4
                 WHERE id = ?5 AND status IN ('pending', 'processing')",
                params![
                    target_state.as_str(),
                    code,
                    next_attempt_at,
                    &now_text,
                    effect_id.to_string(),
                ],
            )?
        };
        if changed != 1 {
            return Err(StorageError::InvalidIdentifier(
                "outbox effect lease is invalid".into(),
            ));
        }
        append_outbox_event(
            &transaction,
            if target_state == OutboxEffectState::Dead {
                "outbox_effect.dead"
            } else {
                "outbox_effect.failed"
            },
            &effect_id.to_string(),
            target_state,
            attempts,
            Some(code),
            now,
        )?;
        let effect = fetch_outbox_effect_tx(&transaction, &effect_id.to_string())?;
        transaction.commit()?;
        drop(connection);
        self.notify_events();
        Ok(effect)
    }

    fn explicit_terminal_with_lease(
        &self,
        effect_id: Uuid,
        lease_id: Uuid,
        target_state: OutboxEffectState,
        error: String,
    ) -> Result<OutboxEffect, StorageError> {
        let mut connection = self.lock();
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let now = Utc::now();
        let Some(CurrentOutboxState {
            state,
            attempts,
            lease_id: current_lease,
            lease_expires_at,
        }) = current_outbox_state_tx(&transaction, effect_id)?
        else {
            return Err(StorageError::NotFound {
                kind: "outbox_effect",
                id: effect_id.to_string(),
            });
        };
        let current_effect = fetch_outbox_effect_tx(&transaction, &effect_id.to_string())?;
        if state != OutboxEffectState::Processing {
            transaction.commit()?;
            return Ok(current_effect);
        }
        if current_lease.as_deref() != Some(lease_id.to_string().as_str())
            || !lease_is_valid(lease_expires_at.as_deref(), now)
        {
            return Err(StorageError::InvalidIdentifier(
                "outbox effect lease is invalid".into(),
            ));
        }
        let code = if target_state == OutboxEffectState::NeedsReconcile {
            OUTBOX_ERROR_NEEDS_RECONCILE
        } else {
            normalize_outbox_error_code(&error)
        };
        let now_text = now.to_rfc3339();
        let changed = transaction.execute(
            "UPDATE outbox_effects
             SET status = ?1, last_error = ?2, lease_id = NULL, lease_owner = NULL,
                 lease_expires_at = NULL, next_attempt_at = NULL, updated_at = ?3
             WHERE id = ?4 AND status = 'processing' AND lease_id = ?5
               AND lease_expires_at > ?3",
            params![
                target_state.as_str(),
                code,
                &now_text,
                effect_id.to_string(),
                lease_id.to_string(),
            ],
        )?;
        if changed != 1 {
            return Err(StorageError::InvalidIdentifier(
                "outbox effect lease is invalid".into(),
            ));
        }
        append_outbox_event(
            &transaction,
            if target_state == OutboxEffectState::NeedsReconcile {
                "outbox_effect.needs_reconcile"
            } else {
                "outbox_effect.dead"
            },
            &effect_id.to_string(),
            target_state,
            attempts,
            Some(code),
            now,
        )?;
        let effect = fetch_outbox_effect_tx(&transaction, &effect_id.to_string())?;
        transaction.commit()?;
        drop(connection);
        self.notify_events();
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
        "INSERT INTO outbox_effects (id, kind, entity_kind, entity_id, payload_json, status, attempts, last_error, created_at, updated_at, lease_id, lease_owner, lease_expires_at, next_attempt_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, NULL, NULL, NULL, NULL)",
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

fn fetch_outbox_effect_tx(
    transaction: &Transaction<'_>,
    effect_id: &str,
) -> Result<OutboxEffect, StorageError> {
    transaction
        .query_row(
            "SELECT id, kind, entity_kind, entity_id, payload_json, status, attempts, last_error, created_at, updated_at FROM outbox_effects WHERE id = ?1",
            [effect_id],
            map_outbox_effect_compat,
        )
        .optional()?
        .ok_or_else(|| StorageError::NotFound {
            kind: "outbox_effect",
            id: effect_id.to_string(),
        })
}

fn current_outbox_state_tx(
    transaction: &Transaction<'_>,
    effect_id: Uuid,
) -> Result<Option<CurrentOutboxState>, StorageError> {
    let row = transaction
        .query_row(
            "SELECT status, attempts, lease_id, lease_expires_at FROM outbox_effects WHERE id = ?1",
            [effect_id.to_string()],
            |row| {
                let status: String = row.get(0)?;
                Ok((
                    status,
                    row.get::<_, i64>(1)?,
                    row.get::<_, Option<String>>(2)?,
                    row.get::<_, Option<String>>(3)?,
                ))
            },
        )
        .optional()?;
    row.map(|(status, attempts, lease_id, lease_expires_at)| {
        decode_outbox_effect_state(&status).map(|state| CurrentOutboxState {
            state,
            attempts,
            lease_id,
            lease_expires_at,
        })
    })
    .transpose()
}

fn attempts_after_claim(
    transaction: &Transaction<'_>,
    effect_id: &str,
) -> Result<i64, StorageError> {
    transaction
        .query_row(
            "SELECT attempts FROM outbox_effects WHERE id = ?1",
            [effect_id],
            |row| row.get(0),
        )
        .map_err(StorageError::from)
}

fn append_outbox_event(
    transaction: &Transaction<'_>,
    name: &str,
    effect_id: &str,
    status: OutboxEffectState,
    attempts: i64,
    code: Option<&str>,
    occurred_at: DateTime<Utc>,
) -> Result<(), StorageError> {
    let mut payload = serde_json::json!({
        "effect_id": effect_id,
        "status": status.as_str(),
        "attempts": attempts,
        "occurred_at": occurred_at.to_rfc3339(),
    });
    if let Some(code) = code {
        payload["code"] = serde_json::Value::String(code.to_string());
    }
    append_event_tx(
        transaction,
        name,
        "outbox_effect",
        effect_id.to_string(),
        payload,
        occurred_at,
    )
}

fn map_outbox_effect_compat(row: &rusqlite::Row<'_>) -> rusqlite::Result<OutboxEffect> {
    let raw_status: String = row.get(5)?;
    if matches!(
        raw_status.as_str(),
        "pending" | "processing" | "completed" | "failed"
    ) {
        return map_outbox_effect(row);
    }
    let status = match decode_outbox_effect_state(&raw_status) {
        Ok(OutboxEffectState::Pending) => OutboxStatus::Pending,
        Ok(OutboxEffectState::Processing) => OutboxStatus::Processing,
        Ok(OutboxEffectState::Completed) => OutboxStatus::Completed,
        Ok(OutboxEffectState::Failed)
        | Ok(OutboxEffectState::Dead)
        | Ok(OutboxEffectState::NeedsReconcile) => OutboxStatus::Failed,
        Err(_) => {
            return Err(rusqlite::Error::FromSqlConversionFailure(
                raw_status.len(),
                rusqlite::types::Type::Text,
                "unknown outbox status".into(),
            ))
        }
    };
    Ok(OutboxEffect {
        id: parse_uuid(row.get::<_, String>(0)?)?,
        kind: row.get(1)?,
        entity_kind: row.get(2)?,
        entity_id: row.get(3)?,
        payload_json: row.get(4)?,
        status,
        attempts: row.get(6)?,
        last_error: row.get(7)?,
        created_at: parse_time(row.get::<_, String>(8)?)?,
        updated_at: parse_time(row.get::<_, String>(9)?)?,
    })
}

fn decode_outbox_effect_state(value: &str) -> Result<OutboxEffectState, StorageError> {
    match value {
        "pending" => Ok(OutboxEffectState::Pending),
        "processing" => Ok(OutboxEffectState::Processing),
        "completed" => Ok(OutboxEffectState::Completed),
        "failed" => Ok(OutboxEffectState::Failed),
        "dead" => Ok(OutboxEffectState::Dead),
        "needs_reconcile" => Ok(OutboxEffectState::NeedsReconcile),
        _ => Err(StorageError::InvalidIdentifier(
            "outbox effect status is invalid".into(),
        )),
    }
}

fn lease_is_valid(expires_at: Option<&str>, now: DateTime<Utc>) -> bool {
    expires_at
        .and_then(|value| parse_time(value.to_string()).ok())
        .map(|expires_at| expires_at > now)
        .unwrap_or(false)
}

fn backoff_seconds(attempts: i64) -> i64 {
    if attempts <= 0 {
        return OUTBOX_BASE_BACKOFF_SECONDS;
    }
    let shift = attempts.saturating_sub(1).min(30) as u32;
    OUTBOX_BASE_BACKOFF_SECONDS
        .checked_shl(shift)
        .unwrap_or(OUTBOX_MAX_BACKOFF_SECONDS)
        .min(OUTBOX_MAX_BACKOFF_SECONDS)
}

fn normalize_outbox_error_code(error: &str) -> &'static str {
    match error.trim() {
        "timeout" => "timeout",
        "lease_expired" => OUTBOX_ERROR_LEASE_EXPIRED,
        "temporary_failure" | "temporary failure" | "retryable" => "temporary_failure",
        "permanent_failure" | "permanent failure" => "permanent_failure",
        "needs_reconcile" => OUTBOX_ERROR_NEEDS_RECONCILE,
        _ => OUTBOX_ERROR_FAILED,
    }
}
