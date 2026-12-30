use super::*;

impl Database {
    pub fn host(&self) -> Result<Host, StorageError> {
        let connection = self.lock();
        connection
            .query_row(
                "SELECT id, name, platform, hostname, created_at, updated_at, version FROM host_meta LIMIT 1",
                [],
                map_host,
            )
            .map_err(StorageError::from)
    }

    pub fn create_project(&self, name: String, root_path: String) -> Result<Project, StorageError> {
        let now = Utc::now();
        let project = Project {
            id: Uuid::new_v4(),
            name,
            root_path,
            created_at: now,
            updated_at: now,
            version: 1,
        };
        let mut connection = self.lock();
        let transaction = connection.transaction()?;
        transaction.execute(
            "INSERT INTO projects (id, name, root_path, created_at, updated_at, version) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                project.id.to_string(),
                &project.name,
                &project.root_path,
                project.created_at.to_rfc3339(),
                project.updated_at.to_rfc3339(),
                project.version,
            ],
        )?;
        append_event_tx(
            &transaction,
            "project.created",
            "project",
            project.id.to_string(),
            serde_json::to_value(&project)?,
            now,
        )?;
        transaction.commit()?;
        drop(connection);
        self.notify_events();
        Ok(project)
    }

    pub fn list_projects(&self) -> Result<Vec<Project>, StorageError> {
        let connection = self.lock();
        let mut statement = connection.prepare(
            "SELECT id, name, root_path, created_at, updated_at, version FROM projects ORDER BY created_at DESC",
        )?;
        let rows = statement.query_map([], map_project)?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(StorageError::from)
    }

    pub fn get_project(&self, project_id: ProjectId) -> Result<Project, StorageError> {
        let connection = self.lock();
        connection
            .query_row(
                "SELECT id, name, root_path, created_at, updated_at, version FROM projects WHERE id = ?1",
                [project_id.to_string()],
                map_project,
            )
            .optional()?
            .ok_or_else(|| StorageError::NotFound {
                kind: "project",
                id: project_id.to_string(),
            })
    }
}
