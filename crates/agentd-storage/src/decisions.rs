use super::*;
fn safe(s: &str, max: usize) -> Result<(), StorageError> {
    if s.len() > max || s.chars().any(|c| c.is_control()) {
        Err(StorageError::InvalidOperationIntent)
    } else {
        Ok(())
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HumanDecisionStatus {
    Pending,
    Answered,
    Expired,
    Cancelled,
}
impl HumanDecisionStatus {
    fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Answered => "answered",
            Self::Expired => "expired",
            Self::Cancelled => "cancelled",
        }
    }
}
#[derive(Debug, Clone)]
pub struct HumanDecision {
    pub id: Uuid,
    pub project_id: ProjectId,
    pub question: String,
    pub options: Vec<String>,
    pub default_option: Option<String>,
    pub status: HumanDecisionStatus,
    pub answer: Option<String>,
    pub version: i64,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}
impl Database {
    pub fn get_human_decision(&self, id: Uuid) -> Result<HumanDecision, StorageError> {
        let c = self.lock();
        c.query_row("SELECT id,project_id,question,options,default_option,status,answer,version,created_at,updated_at FROM human_decisions WHERE id=?1", [id.to_string()], |r| {
            let status: String = r.get(5)?;
            let status = match status.as_str() { "pending" => HumanDecisionStatus::Pending, "answered" => HumanDecisionStatus::Answered, "expired" => HumanDecisionStatus::Expired, "cancelled" => HumanDecisionStatus::Cancelled, _ => return Err(rusqlite::Error::InvalidQuery) };
            Ok(HumanDecision { id: parse_uuid(r.get(0)?)?, project_id: parse_uuid(r.get(1)?)?, question: r.get(2)?, options: serde_json::from_str(&r.get::<_, String>(3)?).unwrap_or_default(), default_option: r.get(4)?, status, answer: r.get(6)?, version: r.get(7)?, created_at: parse_time(r.get(8)?)?, updated_at: parse_time(r.get(9)?)? })
        }).optional()?.ok_or(StorageError::NotFound { kind: "human_decision", id: id.to_string() })
    }
    pub fn create_human_decision(
        &self,
        project_id: ProjectId,
        question: &str,
        options: &[String],
        default_option: Option<&str>,
    ) -> Result<Uuid, StorageError> {
        if question.is_empty()
            || question.len() > 4096
            || options.is_empty()
            || options.len() > 32
            || question.chars().any(|c| c.is_control())
            || options
                .iter()
                .any(|x| x.len() > 256 || x.chars().any(|c| c.is_control()))
        {
            return Err(StorageError::InvalidOperationIntent);
        }
        let id = Uuid::new_v4();
        let now = Utc::now();
        let c = self.lock();
        c.execute("INSERT INTO human_decisions(id,project_id,question,options,default_option,created_at,updated_at) VALUES(?1,?2,?3,?4,?5,?6,?6)",params![id.to_string(),project_id.to_string(),question,serde_json::to_string(options)?,default_option,now.to_rfc3339()])?;
        let decision = self.get_human_decision(id)?;
        let _ = decision.status.as_str();
        Ok(id)
    }
    pub fn answer_human_decision(
        &self,
        id: Uuid,
        answer: &str,
        expected_version: i64,
    ) -> Result<(), StorageError> {
        safe(answer, 256)?;
        let d = self.get_human_decision(id)?;
        if !d.options.iter().any(|option| option == answer) {
            return Err(StorageError::InvalidOperationIntent);
        }
        let c = self.lock();
        let n=c.execute("UPDATE human_decisions SET status='answered',answer=?1,version=version+1,updated_at=?2 WHERE id=?3 AND version=?4 AND status='pending'",params![answer,Utc::now().to_rfc3339(),id.to_string(),expected_version])?;
        if n == 0 {
            return Err(StorageError::VersionConflict {
                kind: "human_decision",
                id: id.to_string(),
                expected: expected_version,
                actual: self
                    .get_human_decision(id)
                    .map(|d| d.version)
                    .unwrap_or(expected_version + 1),
            });
        }
        Ok(())
    }

    pub fn cancel_human_decision(
        &self,
        id: Uuid,
        expected_version: i64,
    ) -> Result<(), StorageError> {
        self.transition_human_decision(id, expected_version, HumanDecisionStatus::Cancelled)
    }

    pub fn expire_human_decision(
        &self,
        id: Uuid,
        expected_version: i64,
    ) -> Result<(), StorageError> {
        self.transition_human_decision(id, expected_version, HumanDecisionStatus::Expired)
    }

    fn transition_human_decision(
        &self,
        id: Uuid,
        expected_version: i64,
        status: HumanDecisionStatus,
    ) -> Result<(), StorageError> {
        let c = self.lock();
        let n = c.execute("UPDATE human_decisions SET status=?1,version=version+1,updated_at=?2 WHERE id=?3 AND version=?4 AND status='pending'", params![status.as_str(), Utc::now().to_rfc3339(), id.to_string(), expected_version])?;
        if n == 0 {
            return Err(StorageError::VersionConflict {
                kind: "human_decision",
                id: id.to_string(),
                expected: expected_version,
                actual: expected_version + 1,
            });
        }
        Ok(())
    }
}
