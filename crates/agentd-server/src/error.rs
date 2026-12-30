use super::*;

#[derive(Debug, Serialize)]
struct ErrorResponse {
    error: String,
}

#[derive(Debug, Error)]
pub enum ApiError {
    #[error("{0}")]
    Adapter(#[from] AdapterError),
    #[error("{0}")]
    Storage(#[from] StorageError),
    #[error("{0}")]
    Process(#[from] ProcessError),
    #[error("{0}")]
    Worktree(#[from] WorktreeError),
    #[error("{0}")]
    BadRequest(String),
    #[error("unauthorized")]
    Unauthorized,
    #[error("forbidden")]
    Forbidden,
    #[error("conflict: {0}")]
    Conflict(String),
    #[error("not implemented")]
    NotImplemented,
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let status = match &self {
            Self::BadRequest(_) => StatusCode::BAD_REQUEST,
            Self::Unauthorized => StatusCode::UNAUTHORIZED,
            Self::Forbidden => StatusCode::FORBIDDEN,
            Self::Conflict(_) => StatusCode::CONFLICT,
            Self::NotImplemented => StatusCode::NOT_IMPLEMENTED,
            Self::Adapter(_) => StatusCode::BAD_REQUEST,
            Self::Storage(StorageError::InvalidIdentifier(_)) => StatusCode::BAD_REQUEST,
            Self::Storage(StorageError::InvalidBotMemory { .. })
            | Self::Storage(StorageError::BotMemoryTooLarge { .. }) => StatusCode::BAD_REQUEST,
            Self::Storage(StorageError::NotFound { .. })
            | Self::Process(ProcessError::NotFound(_)) => StatusCode::NOT_FOUND,
            Self::Process(ProcessError::PtyUnavailable) => StatusCode::BAD_REQUEST,
            Self::Worktree(WorktreeError::DirtyWorktree(_))
            | Self::Worktree(WorktreeError::MergeConflict(_))
            | Self::Worktree(WorktreeError::PushFailed(_))
            | Self::Worktree(WorktreeError::ProtectedBranch(_)) => StatusCode::CONFLICT,
            Self::Storage(StorageError::VersionConflict { .. })
            | Self::Storage(StorageError::InvalidTaskTransition { .. })
            | Self::Storage(StorageError::InvalidDeliveryTransition { .. })
            | Self::Storage(StorageError::InvalidRunTransition { .. })
            | Self::Storage(StorageError::DependenciesNotComplete)
            | Self::Storage(StorageError::TaskNotReady { .. })
            | Self::Storage(StorageError::TaskHasActiveRun { .. })
            | Self::Storage(StorageError::DependencyCycle) => StatusCode::CONFLICT,
            _ => StatusCode::INTERNAL_SERVER_ERROR,
        };
        (
            status,
            Json(ErrorResponse {
                error: self.to_string(),
            }),
        )
            .into_response()
    }
}
