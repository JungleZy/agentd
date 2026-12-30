use super::*;

impl Database {
    pub fn create_artifact(&self, input: ArtifactInput) -> Result<Artifact, StorageError> {
        let now = Utc::now();
        let artifact = Artifact {
            id: ArtifactId::new_v4(),
            project_id: input.project_id,
            task_id: input.task_id,
            kind: input.kind,
            path: input.path,
            sha256: input.sha256,
            mime_type: input.mime_type,
            size_bytes: input.size_bytes,
            created_at: now,
        };
        let mut connection = self.lock();
        let transaction = connection.transaction()?;
        if let Some(task_id) = input.task_id {
            let task_project: Option<String> = transaction
                .query_row(
                    "SELECT project_id FROM tasks WHERE id = ?1",
                    [task_id.to_string()],
                    |row| row.get(0),
                )
                .optional()?;
            if task_project.as_deref() != Some(&input.project_id.to_string()) {
                return Err(StorageError::InvalidIdentifier(
                    "task does not belong to project".to_string(),
                ));
            }
        }
        transaction.execute(
            "INSERT INTO artifacts (id, project_id, task_id, kind, path, sha256, mime_type, size_bytes, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![artifact.id.to_string(), input.project_id.to_string(), input.task_id.map(|id| id.to_string()), &artifact.kind, &artifact.path, artifact.sha256.as_deref(), artifact.mime_type.as_deref(), artifact.size_bytes, now.to_rfc3339()],
        )?;
        append_event_tx(
            &transaction,
            "artifact.created",
            "artifact",
            artifact.id.to_string(),
            serde_json::json!({
                "project_id": input.project_id,
                "task_id": input.task_id,
                "kind": artifact.kind,
                "sha256": artifact.sha256,
                "mime_type": artifact.mime_type,
                "size_bytes": artifact.size_bytes,
            }),
            now,
        )?;
        transaction.commit()?;
        drop(connection);
        self.notify_events();
        Ok(artifact)
    }

    pub fn get_artifact(&self, artifact_id: ArtifactId) -> Result<Artifact, StorageError> {
        let connection = self.lock();
        connection
            .query_row(
                "SELECT id, project_id, task_id, kind, path, sha256, mime_type, size_bytes, created_at FROM artifacts WHERE id = ?1",
                [artifact_id.to_string()],
                map_artifact,
            )
            .optional()?
            .ok_or_else(|| StorageError::NotFound {
                kind: "artifact",
                id: artifact_id.to_string(),
            })
    }

    pub fn delete_artifact(&self, artifact_id: ArtifactId) -> Result<Artifact, StorageError> {
        let now = Utc::now();
        let mut connection = self.lock();
        let transaction = connection.transaction()?;
        let artifact = transaction
            .query_row(
                "SELECT id, project_id, task_id, kind, path, sha256, mime_type, size_bytes, created_at FROM artifacts WHERE id = ?1",
                [artifact_id.to_string()],
                map_artifact,
            )
            .optional()?
            .ok_or_else(|| StorageError::NotFound {
                kind: "artifact",
                id: artifact_id.to_string(),
            })?;
        transaction.execute(
            "DELETE FROM artifacts WHERE id = ?1",
            [artifact_id.to_string()],
        )?;
        append_event_tx(
            &transaction,
            "artifact.deleted",
            "artifact",
            artifact_id.to_string(),
            serde_json::json!({
                "project_id": artifact.project_id,
                "task_id": artifact.task_id,
            }),
            now,
        )?;
        transaction.commit()?;
        drop(connection);
        self.notify_events();
        Ok(artifact)
    }

    pub fn create_artifact_upload(
        &self,
        input: ArtifactUploadInput,
    ) -> Result<ArtifactUpload, StorageError> {
        if input.expected_size_bytes < 0 {
            return Err(StorageError::InvalidIdentifier(
                "upload size must be non-negative".to_string(),
            ));
        }
        let now = Utc::now();
        let upload = ArtifactUpload {
            id: input.id,
            project_id: input.project_id,
            task_id: input.task_id,
            kind: input.kind,
            mime_type: input.mime_type,
            expected_size_bytes: input.expected_size_bytes,
            expected_sha256: input.expected_sha256,
            path: input.path,
            received_bytes: 0,
            created_at: now,
            updated_at: now,
        };
        let mut connection = self.lock();
        let transaction = connection.transaction()?;
        if let Some(task_id) = upload.task_id {
            let task_project: Option<String> = transaction
                .query_row(
                    "SELECT project_id FROM tasks WHERE id = ?1",
                    [task_id.to_string()],
                    |row| row.get(0),
                )
                .optional()?;
            if task_project.as_deref() != Some(&upload.project_id.to_string()) {
                return Err(StorageError::InvalidIdentifier(
                    "task does not belong to project".to_string(),
                ));
            }
        }
        transaction.execute(
            "INSERT INTO artifact_uploads (id, project_id, task_id, kind, mime_type, expected_size_bytes, expected_sha256, path, received_bytes, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 0, ?9, ?9)",
            params![
                upload.id.to_string(),
                upload.project_id.to_string(),
                upload.task_id.map(|id| id.to_string()),
                &upload.kind,
                upload.mime_type.as_deref(),
                upload.expected_size_bytes,
                upload.expected_sha256.as_deref(),
                &upload.path,
                now.to_rfc3339(),
            ],
        )?;
        append_event_tx(
            &transaction,
            "artifact.upload.created",
            "artifact_upload",
            upload.id.to_string(),
            serde_json::json!({
                "project_id": upload.project_id,
                "task_id": upload.task_id,
                "kind": upload.kind,
                "size_bytes": upload.expected_size_bytes,
            }),
            now,
        )?;
        transaction.commit()?;
        drop(connection);
        self.notify_events();
        Ok(upload)
    }

    pub fn get_artifact_upload(
        &self,
        upload_id: ArtifactUploadId,
    ) -> Result<ArtifactUpload, StorageError> {
        let connection = self.lock();
        connection
            .query_row(
                "SELECT id, project_id, task_id, kind, mime_type, expected_size_bytes, expected_sha256, path, received_bytes, created_at, updated_at FROM artifact_uploads WHERE id = ?1",
                [upload_id.to_string()],
                map_artifact_upload,
            )
            .optional()?
            .ok_or_else(|| StorageError::NotFound {
                kind: "artifact_upload",
                id: upload_id.to_string(),
            })
    }

    pub fn update_artifact_upload_received(
        &self,
        upload_id: ArtifactUploadId,
        expected_offset: i64,
        received_bytes: i64,
    ) -> Result<ArtifactUpload, StorageError> {
        let now = Utc::now();
        let connection = self.lock();
        let changed = connection.execute(
            "UPDATE artifact_uploads SET received_bytes = ?1, updated_at = ?2 WHERE id = ?3 AND received_bytes = ?4",
            params![received_bytes, now.to_rfc3339(), upload_id.to_string(), expected_offset],
        )?;
        if changed == 0 {
            drop(connection);
            return Err(StorageError::VersionConflict {
                kind: "artifact_upload",
                id: upload_id.to_string(),
                expected: expected_offset,
                actual: self
                    .get_artifact_upload(upload_id)
                    .map(|upload| upload.received_bytes)
                    .unwrap_or(expected_offset),
            });
        }
        drop(connection);
        self.get_artifact_upload(upload_id)
    }

    pub fn delete_artifact_upload(&self, upload_id: ArtifactUploadId) -> Result<(), StorageError> {
        let now = Utc::now();
        let mut connection = self.lock();
        let transaction = connection.transaction()?;
        let upload = transaction
            .query_row(
                "SELECT project_id FROM artifact_uploads WHERE id = ?1",
                [upload_id.to_string()],
                |row| row.get::<_, String>(0),
            )
            .optional()?;
        if upload.is_none() {
            return Err(StorageError::NotFound {
                kind: "artifact_upload",
                id: upload_id.to_string(),
            });
        }
        transaction.execute(
            "DELETE FROM artifact_uploads WHERE id = ?1",
            [upload_id.to_string()],
        )?;
        append_event_tx(
            &transaction,
            "artifact.upload.aborted",
            "artifact_upload",
            upload_id.to_string(),
            serde_json::json!({ "project_id": upload }),
            now,
        )?;
        transaction.commit()?;
        drop(connection);
        self.notify_events();
        Ok(())
    }

    pub fn complete_artifact_upload(
        &self,
        upload_id: ArtifactUploadId,
        artifact_id: ArtifactId,
    ) -> Result<(), StorageError> {
        let now = Utc::now();
        let mut connection = self.lock();
        let transaction = connection.transaction()?;
        let project_id: Option<String> = transaction
            .query_row(
                "SELECT project_id FROM artifact_uploads WHERE id = ?1",
                [upload_id.to_string()],
                |row| row.get(0),
            )
            .optional()?;
        let project_id = project_id.ok_or_else(|| StorageError::NotFound {
            kind: "artifact_upload",
            id: upload_id.to_string(),
        })?;
        transaction.execute(
            "DELETE FROM artifact_uploads WHERE id = ?1",
            [upload_id.to_string()],
        )?;
        append_event_tx(
            &transaction,
            "artifact.upload.completed",
            "artifact_upload",
            upload_id.to_string(),
            serde_json::json!({
                "project_id": project_id,
                "artifact_id": artifact_id,
            }),
            now,
        )?;
        transaction.commit()?;
        drop(connection);
        self.notify_events();
        Ok(())
    }

    pub fn list_artifacts(
        &self,
        project_id: ProjectId,
        task_id: Option<TaskId>,
    ) -> Result<Vec<Artifact>, StorageError> {
        let connection = self.lock();
        let mut statement = connection.prepare(
            "SELECT id, project_id, task_id, kind, path, sha256, mime_type, size_bytes, created_at FROM artifacts WHERE project_id = ?1 AND (?2 IS NULL OR task_id = ?2) ORDER BY created_at ASC",
        )?;
        let rows = statement.query_map(
            params![project_id.to_string(), task_id.map(|id| id.to_string())],
            map_artifact,
        )?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(StorageError::from)
    }

    pub fn list_artifacts_page(
        &self,
        project_id: ProjectId,
        task_id: Option<TaskId>,
        cursor: Option<&str>,
        limit: usize,
    ) -> Result<(Vec<Artifact>, Option<String>), StorageError> {
        let limit = limit.clamp(1, 100);
        let (cursor_time, cursor_id) = match cursor {
            Some(cursor) => {
                let cursor_value = URL_SAFE_NO_PAD
                    .decode(cursor)
                    .ok()
                    .and_then(|value| String::from_utf8(value).ok())
                    .filter(|value| value.contains('|'))
                    .unwrap_or_else(|| cursor.to_string());
                let (time, id) = cursor_value.split_once('|').ok_or_else(|| {
                    StorageError::InvalidIdentifier("artifact cursor is invalid".to_string())
                })?;
                DateTime::parse_from_rfc3339(time).map_err(|_| {
                    StorageError::InvalidIdentifier("artifact cursor time is invalid".to_string())
                })?;
                Uuid::parse_str(id).map_err(|_| {
                    StorageError::InvalidIdentifier("artifact cursor ID is invalid".to_string())
                })?;
                (Some(time.to_string()), Some(id.to_string()))
            }
            None => (None, None),
        };
        let connection = self.lock();
        let mut statement = connection.prepare(
            "SELECT id, project_id, task_id, kind, path, sha256, mime_type, size_bytes, created_at FROM artifacts WHERE project_id = ?1 AND (?2 IS NULL OR task_id = ?2) AND (?3 IS NULL OR created_at > ?3 OR (created_at = ?3 AND id > ?4)) ORDER BY created_at ASC, id ASC LIMIT ?5",
        )?;
        let rows = statement.query_map(
            params![
                project_id.to_string(),
                task_id.map(|id| id.to_string()),
                cursor_time,
                cursor_id,
                (limit + 1) as i64,
            ],
            map_artifact,
        )?;
        let mut artifacts = rows.collect::<Result<Vec<_>, _>>()?;
        let next_cursor = if artifacts.len() > limit {
            artifacts.truncate(limit);
            artifacts.last().map(|artifact| {
                URL_SAFE_NO_PAD.encode(format!(
                    "{}|{}",
                    artifact.created_at.to_rfc3339(),
                    artifact.id
                ))
            })
        } else {
            None
        };
        Ok((artifacts, next_cursor))
    }

    pub fn record_artifact_imported(
        &self,
        artifact_id: ArtifactId,
        project_id: ProjectId,
        relative_path: &str,
    ) -> Result<(), StorageError> {
        let now = Utc::now();
        let mut connection = self.lock();
        let transaction = connection.transaction()?;
        append_event_tx(
            &transaction,
            "artifact.imported",
            "artifact",
            artifact_id.to_string(),
            serde_json::json!({ "project_id": project_id, "path": relative_path }),
            now,
        )?;
        transaction.commit()?;
        drop(connection);
        self.notify_events();
        Ok(())
    }
}
