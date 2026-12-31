use super::*;
fn safe(s: &str, max: usize) -> Result<(), StorageError> {
    if s.len() > max || s.chars().any(|c| c.is_control()) {
        Err(StorageError::InvalidOperationIntent)
    } else {
        Ok(())
    }
}
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HumanDecisionStatus {
    Pending,
    Answered,
    Expired,
    Cancelled,
}
#[allow(dead_code)]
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
#[allow(dead_code)]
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
        Ok(id)
    }
    pub fn answer_human_decision(
        &self,
        id: Uuid,
        answer: &str,
        expected_version: i64,
    ) -> Result<(), StorageError> {
        safe(answer, 256)?;
        let c = self.lock();
        let n=c.execute("UPDATE human_decisions SET status='answered',answer=?1,version=version+1,updated_at=?2 WHERE id=?3 AND version=?4 AND status='pending'",params![answer,Utc::now().to_rfc3339(),id.to_string(),expected_version])?;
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
