use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MessageDeliveryStatus {
    Pending,
    Accepted,
    Ignored,
    Running,
    Done,
    Failed,
}
impl MessageDeliveryStatus {
    fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Accepted => "accepted",
            Self::Ignored => "ignored",
            Self::Running => "running",
            Self::Done => "done",
            Self::Failed => "failed",
        }
    }
}
#[derive(Debug, Clone)]
pub struct MessageDelivery {
    pub id: Uuid,
    pub project_id: ProjectId,
    pub message_id: MessageId,
    pub bot_id: Option<BotId>,
    pub task_id: Option<TaskId>,
    pub run_id: Option<RunId>,
    pub status: String,
    pub attempt: i64,
    pub request_id: Uuid,
    pub version: i64,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

fn safe(s: &str, max: usize) -> Result<(), StorageError> {
    if s.len() > max || s.chars().any(|c| c.is_control()) {
        return Err(StorageError::InvalidOperationIntent);
    }
    Ok(())
}
impl Database {
    pub fn create_message_delivery(
        &self,
        project_id: ProjectId,
        message_id: MessageId,
        bot_id: Option<BotId>,
        task_id: Option<TaskId>,
        request_id: Uuid,
    ) -> Result<MessageDelivery, StorageError> {
        safe(&request_id.to_string(), 64)?;
        let mut c = self.lock();
        let exists: i64 = c.query_row(
            "SELECT COUNT(*) FROM projects WHERE id=?1",
            [project_id.to_string()],
            |r| r.get(0),
        )?;
        if exists == 0 {
            return Err(StorageError::NotFound {
                kind: "project",
                id: project_id.to_string(),
            });
        }
        let message_project: String = c
            .query_row(
                "SELECT project_id FROM messages WHERE id=?1",
                [message_id.to_string()],
                |r| r.get(0),
            )
            .map_err(StorageError::from)?;
        if message_project != project_id.to_string() {
            return Err(StorageError::InvalidOperationIntent);
        }
        for (table, id) in [
            ("bots", bot_id.map(|x| x.to_string())),
            ("tasks", task_id.map(|x| x.to_string())),
        ] {
            if let Some(id) = id {
                let owner: String = c
                    .query_row(
                        &format!("SELECT project_id FROM {table} WHERE id=?1"),
                        [id],
                        |r| r.get(0),
                    )
                    .map_err(StorageError::from)?;
                if owner != project_id.to_string() {
                    return Err(StorageError::InvalidOperationIntent);
                }
            }
        }
        let tx = c.transaction()?;
        let now = Utc::now();
        let id = Uuid::new_v4();
        if tx.execute("INSERT OR IGNORE INTO message_deliveries(id,project_id,message_id,bot_id,task_id,status,request_id,created_at,updated_at) VALUES(?1,?2,?3,?4,?5,'pending',?6,?7,?7)",params![id.to_string(),project_id.to_string(),message_id.to_string(),bot_id.map(|x|x.to_string()),task_id.map(|x|x.to_string()),request_id.to_string(),now.to_rfc3339()])? == 0 {
            let existing: String = tx.query_row("SELECT id FROM message_deliveries WHERE request_id=?1", [request_id.to_string()], |r| r.get(0))?;
            tx.commit()?; drop(c); return self.get_message_delivery(parse_uuid(existing)?);
        }
        append_event_tx(
            &tx,
            "message_delivery.created",
            "message_delivery",
            id.to_string(),
            serde_json::json!({"status":"pending","version":1}),
            now,
        )?;
        tx.commit()?;
        drop(c);
        self.notify_events();
        self.get_message_delivery(id)
    }
    pub fn get_message_delivery(&self, id: Uuid) -> Result<MessageDelivery, StorageError> {
        let c = self.lock();
        c.query_row("SELECT id,project_id,message_id,bot_id,task_id,run_id,status,attempt,request_id,version,created_at,updated_at FROM message_deliveries WHERE id=?1",[id.to_string()],|r|Ok(MessageDelivery{id:parse_uuid(r.get(0)?)?,project_id:parse_uuid(r.get(1)?)?,message_id:parse_uuid(r.get(2)?)?,bot_id:r.get::<_,Option<String>>(3)?.map(parse_uuid).transpose()?,task_id:r.get::<_,Option<String>>(4)?.map(parse_uuid).transpose()?,run_id:r.get::<_,Option<String>>(5)?.map(parse_uuid).transpose()?,status:r.get(6)?,attempt:r.get(7)?,request_id:parse_uuid(r.get(8)?)?,version:r.get(9)?,created_at:parse_time(r.get(10)?)?,updated_at:parse_time(r.get(11)?)?})).optional()?.ok_or(StorageError::NotFound{kind:"message_delivery",id:id.to_string()})
    }
    pub fn transition_message_delivery(
        &self,
        id: Uuid,
        status: MessageDeliveryStatus,
        run_id: Option<RunId>,
        expected_version: i64,
    ) -> Result<(), StorageError> {
        let mut c = self.lock();
        let tx = c.transaction()?;
        let (project_id, current): (String, i64) = tx
            .query_row(
                "SELECT project_id,version FROM message_deliveries WHERE id=?1",
                [id.to_string()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .map_err(StorageError::from)?;
        if current != expected_version {
            return Err(StorageError::VersionConflict {
                kind: "message_delivery",
                id: id.to_string(),
                expected: expected_version,
                actual: current,
            });
        }
        let prior: String = tx.query_row(
            "SELECT status FROM message_deliveries WHERE id=?1",
            [id.to_string()],
            |r| r.get(0),
        )?;
        let legal = matches!(
            (prior.as_str(), status.as_str()),
            ("pending", "accepted" | "ignored")
                | ("accepted", "running")
                | ("running", "done" | "failed")
                | ("failed", "running")
        );
        if !legal {
            return Err(StorageError::InvalidOperationIntent);
        }
        if let Some(run_id) = run_id {
            let run_project: String = tx
                .query_row(
                    "SELECT project_id FROM bot_runs WHERE id=?1",
                    [run_id.to_string()],
                    |row| row.get(0),
                )
                .map_err(StorageError::from)?;
            if run_project != project_id {
                return Err(StorageError::InvalidOperationIntent);
            }
        }
        let now = Utc::now();
        tx.execute("UPDATE message_deliveries SET status=?1,run_id=?2,version=version+1,updated_at=?3 WHERE id=?4",params![status.as_str(),run_id.map(|x|x.to_string()),now.to_rfc3339(),id.to_string()])?;
        append_event_tx(
            &tx,
            "message_delivery.updated",
            "message_delivery",
            id.to_string(),
            serde_json::json!({"status":status.as_str(),"version":current+1}),
            now,
        )?;
        tx.commit()?;
        drop(c);
        self.notify_events();
        Ok(())
    }

    pub fn bind_delivery_run(
        &self,
        id: Uuid,
        run_id: RunId,
        expected_version: i64,
    ) -> Result<(), StorageError> {
        self.transition_message_delivery(
            id,
            MessageDeliveryStatus::Running,
            Some(run_id),
            expected_version,
        )
    }
    pub fn list_deliveries_for_message(
        &self,
        message_id: MessageId,
    ) -> Result<Vec<MessageDelivery>, StorageError> {
        self.list_deliveries("message_id", message_id.to_string())
    }
    pub fn list_deliveries_for_task(
        &self,
        task_id: TaskId,
    ) -> Result<Vec<MessageDelivery>, StorageError> {
        self.list_deliveries("task_id", task_id.to_string())
    }
    fn list_deliveries(
        &self,
        column: &str,
        value: String,
    ) -> Result<Vec<MessageDelivery>, StorageError> {
        let c = self.lock();
        let mut s = c.prepare(&format!(
            "SELECT id FROM message_deliveries WHERE {column}=?1 ORDER BY created_at"
        ))?;
        let ids = s
            .query_map([value], |r| r.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        ids.into_iter()
            .map(|x| self.get_message_delivery(parse_uuid(x)?))
            .collect()
    }
    pub fn increment_delivery_attempt(
        &self,
        id: Uuid,
        expected_version: i64,
    ) -> Result<(), StorageError> {
        let mut c = self.lock();
        let tx = c.transaction()?;
        let now = Utc::now();
        let n = tx.execute("UPDATE message_deliveries SET attempt=attempt+1,version=version+1,updated_at=?1 WHERE id=?2 AND version=?3",params![now.to_rfc3339(),id.to_string(),expected_version])?;
        if n == 0 {
            let actual = tx
                .query_row(
                    "SELECT version FROM message_deliveries WHERE id=?1",
                    [id.to_string()],
                    |row| row.get::<_, i64>(0),
                )
                .optional()?
                .unwrap_or(expected_version);
            return Err(StorageError::VersionConflict {
                kind: "message_delivery",
                id: id.to_string(),
                expected: expected_version,
                actual,
            });
        }
        let attempt: i64 = tx.query_row(
            "SELECT attempt FROM message_deliveries WHERE id=?1",
            [id.to_string()],
            |row| row.get(0),
        )?;
        append_event_tx(
            &tx,
            "message_delivery.attempted",
            "message_delivery",
            id.to_string(),
            serde_json::json!({"attempt":attempt, "version":expected_version + 1}),
            now,
        )?;
        tx.commit()?;
        drop(c);
        self.notify_events();
        Ok(())
    }
}
