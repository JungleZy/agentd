use crate::{Database, StorageError};
use chrono::{DateTime, Utc};
use rusqlite::{params, OptionalExtension};
use sha2::{Digest, Sha256};
use uuid::Uuid;

#[derive(Debug, Clone)]
pub struct PairingGrant {
    pub id: Uuid,
    pub client_name: String,
    pub requested_scopes: Vec<String>,
    pub expires_at: DateTime<Utc>,
}

#[derive(Debug, Clone)]
pub struct AuthClient {
    pub id: Uuid,
    pub host_id: Uuid,
    pub name: String,
    pub granted_scopes: Vec<String>,
    pub revoked: bool,
}

fn hash_token(token: &str) -> String {
    let digest = Sha256::digest(token.as_bytes());
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn parse_uuid(value: String) -> Result<Uuid, StorageError> {
    Uuid::parse_str(&value).map_err(|_| StorageError::InvalidIdentifier(value))
}

fn parse_time(value: String) -> Result<DateTime<Utc>, StorageError> {
    DateTime::parse_from_rfc3339(&value)
        .map(|time| time.with_timezone(&Utc))
        .map_err(|_| StorageError::InvalidIdentifier(value))
}

impl Database {
    pub fn create_pairing_grant(
        &self,
        client_name: String,
        requested_scopes: &[String],
        expires_at: DateTime<Utc>,
    ) -> Result<(PairingGrant, String), StorageError> {
        let token = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
        let grant = PairingGrant {
            id: Uuid::new_v4(),
            client_name,
            requested_scopes: requested_scopes.to_vec(),
            expires_at,
        };
        let connection = self.lock();
        connection.execute(
            "INSERT INTO pairing_grants (id, token_hash, client_name, requested_scopes, expires_at, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![grant.id.to_string(), hash_token(&token), &grant.client_name,
                serde_json::to_string(&grant.requested_scopes)?, grant.expires_at.to_rfc3339(), Utc::now().to_rfc3339()],
        )?;
        Ok((grant, token))
    }

    pub fn authenticate_refresh_token(
        &self,
        token: &str,
    ) -> Result<Option<AuthClient>, StorageError> {
        let connection = self.lock();
        let row: Option<(String, String, String, String, Option<String>)> = connection
            .query_row(
                "SELECT id, host_id, name, granted_scopes, revoked_at FROM remote_clients WHERE refresh_token_hash = ?1",
                [hash_token(token)],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?)),
            )
            .optional()?;
        let Some((id, host_id, name, scopes_json, revoked_at)) = row else {
            return Ok(None);
        };
        Ok(Some(AuthClient {
            id: parse_uuid(id)?,
            host_id: parse_uuid(host_id)?,
            name,
            granted_scopes: serde_json::from_str(&scopes_json)?,
            revoked: revoked_at.is_some(),
        }))
    }

    pub fn revoke_remote_client(&self, client_id: Uuid, host_id: Uuid) -> Result<(), StorageError> {
        let connection = self.lock();
        let changed = connection.execute(
            "UPDATE remote_clients SET revoked_at = COALESCE(revoked_at, ?1), updated_at = ?1, version = version + 1 WHERE id = ?2 AND host_id = ?3",
            params![Utc::now().to_rfc3339(), client_id.to_string(), host_id.to_string()],
        )?;
        if changed == 0 {
            return Err(StorageError::NotFound {
                kind: "remote client",
                id: client_id.to_string(),
            });
        }
        Ok(())
    }

    pub fn exchange_pairing_grant(
        &self,
        token: &str,
        client_name: &str,
        granted_scopes: &[String],
    ) -> Result<(AuthClient, String), StorageError> {
        let now = Utc::now();
        let refresh_token = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
        let host_id = self.host()?.id;
        let mut connection = self.lock();
        let transaction = connection.transaction()?;
        let row: Option<(String, String, String, String, Option<String>)> = transaction
            .query_row(
                "SELECT id, client_name, requested_scopes, expires_at, used_at FROM pairing_grants WHERE token_hash = ?1",
                [hash_token(token)],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?)),
            )
            .optional()?;
        let (grant_id, grant_name, requested_json, expires_text, used_at) =
            row.ok_or_else(|| StorageError::NotFound {
                kind: "pairing grant",
                id: "token".to_string(),
            })?;
        let expires_at = parse_time(expires_text)?;
        if used_at.is_some() || expires_at <= now {
            return Err(StorageError::InvalidIdentifier(
                "pairing grant is expired or used".to_string(),
            ));
        }
        let requested: Vec<String> = serde_json::from_str(&requested_json)?;
        let candidates = if granted_scopes.is_empty() {
            &requested
        } else {
            granted_scopes
        };
        let scopes = candidates
            .iter()
            .filter(|scope| {
                requested
                    .iter()
                    .any(|requested_scope| requested_scope == *scope)
            })
            .cloned()
            .collect::<Vec<_>>();
        let client_id = Uuid::new_v4();
        let name = if client_name.trim().is_empty() {
            grant_name
        } else {
            client_name.to_string()
        };
        transaction.execute(
            "UPDATE pairing_grants SET used_at = ?1 WHERE id = ?2 AND used_at IS NULL",
            params![now.to_rfc3339(), grant_id],
        )?;
        transaction.execute(
            "INSERT INTO remote_clients (id, host_id, name, refresh_token_hash, granted_scopes, created_at, updated_at, version) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                client_id.to_string(), host_id.to_string(), &name, hash_token(&refresh_token),
                serde_json::to_string(&scopes)?, now.to_rfc3339(), now.to_rfc3339(), 1_i64,
            ],
        )?;
        transaction.commit()?;
        Ok((
            AuthClient {
                id: client_id,
                host_id,
                name,
                granted_scopes: scopes,
                revoked: false,
            },
            refresh_token,
        ))
    }
}
