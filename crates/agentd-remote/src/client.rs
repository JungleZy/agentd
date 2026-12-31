use super::*;
use crate::types::{
    AnswerHumanDecisionRequest, BindMessageDeliveryRunRequest, CommandResponseDto,
    CreateHumanDecisionRequest, CreateMessageDeliveryRequest, EventEnvelopeDto,
    HumanDecisionResponseDto, HumanDecisionsResponseDto, IncrementMessageDeliveryAttemptRequest,
    MemoryProposalCreateRequest, MemoryProposalDto, MemoryProposalListResponseDto,
    MemoryProposalResponseDto, MemoryProposalTransitionRequest, MessageDeliveriesResponseDto,
    MessageDeliveryResponseDto, TransitionHumanDecisionRequest, TransitionMessageDeliveryRequest,
};
use http::Request;
use reqwest::StatusCode;
use serde::{de::DeserializeOwned, Serialize};
use serde_json::{json, Value};
use std::{collections::HashSet, time::Duration};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncSeek, AsyncSeekExt, SeekFrom};
use tokio_tungstenite::connect_async;

impl RemoteClient {
    pub async fn pair(invitation: &str, client_name: &str) -> Result<Self, RemoteError> {
        Self::pair_with_scopes(invitation, client_name, &[]).await
    }

    pub async fn pair_with_scopes(
        invitation: &str,
        client_name: &str,
        requested_scopes: &[String],
    ) -> Result<Self, RemoteError> {
        if client_name.trim().is_empty() {
            return Err(RemoteError::EmptyClientName);
        }
        let (base_url, bootstrap_token) = parse_invitation(invitation)?;
        let client = build_http_client()?;
        let response = client
            .post(api_url(&base_url, "/pair/exchange")?)
            .json(&PairRequest {
                protocol: PROTOCOL_VERSION,
                bootstrap_token: &bootstrap_token,
                client_name,
                requested_scopes,
            })
            .send()
            .await
            .map_err(|_| RemoteError::Transport)?;
        let response = checked_response(response)?;
        let pair: PairResponse = response
            .json()
            .await
            .map_err(|_| RemoteError::InvalidResponse)?;
        if pair.protocol != PROTOCOL_VERSION || pair.refresh_token.is_empty() {
            return Err(RemoteError::ProtocolMismatch);
        }
        let _ = pair.granted_scopes;
        Ok(Self {
            base_url,
            client,
            client_id: pair.client_id,
            host_id: pair.host_id,
            refresh_token: pair.refresh_token,
        })
    }

    pub fn from_metadata(
        metadata: RemoteClientMetadata,
        refresh_token: impl Into<String>,
    ) -> Result<Self, RemoteError> {
        if metadata.protocol != PROTOCOL_VERSION {
            return Err(RemoteError::ProtocolMismatch);
        }
        let refresh_token = refresh_token.into();
        if refresh_token.is_empty() {
            return Err(RemoteError::InvalidResponse);
        }
        let base_url = Url::parse(&metadata.base_url).map_err(|_| RemoteError::UnsafeUrl)?;
        if base_url.fragment().is_some() {
            return Err(RemoteError::UnsafeUrl);
        }
        validate_base_url(&base_url)?;
        Ok(Self {
            base_url,
            client: build_http_client()?,
            client_id: metadata.client_id,
            host_id: metadata.host_id,
            refresh_token,
        })
    }

    pub fn metadata(&self) -> RemoteClientMetadata {
        RemoteClientMetadata {
            protocol: PROTOCOL_VERSION,
            base_url: self.base_url.to_string(),
            client_id: self.client_id,
            host_id: self.host_id,
        }
    }

    pub fn base_url(&self) -> &Url {
        &self.base_url
    }

    pub fn client_id(&self) -> Uuid {
        self.client_id
    }

    pub fn host_id(&self) -> Uuid {
        self.host_id
    }

    pub async fn connect(&self, after: i64) -> Result<Value, RemoteError> {
        validate_after(after)?;
        let response = self
            .authorized(self.client.post(api_url(&self.base_url, "/connect")?))
            .json(&ConnectRequest {
                protocol: PROTOCOL_VERSION,
                client_id: self.client_id,
                last_event_seq: after,
                requested_scopes: &[],
            })
            .send()
            .await
            .map_err(|_| RemoteError::Transport)?;
        let response = checked_response(response)?;
        let value = response
            .json::<Value>()
            .await
            .map_err(|_| RemoteError::InvalidResponse)?;
        if value.get("protocol").and_then(Value::as_u64) != Some(PROTOCOL_VERSION as u64) {
            return Err(RemoteError::ProtocolMismatch);
        }
        Ok(value)
    }

    pub async fn connect_typed(&self, after: i64) -> Result<ConnectResponseDto, RemoteError> {
        let value = self.connect(after).await?;
        let typed: ConnectResponseDto =
            serde_json::from_value(value).map_err(|_| RemoteError::InvalidResponse)?;
        if typed.protocol != PROTOCOL_VERSION
            || typed.last_event_seq < 0
            || typed.oldest_event_seq.is_some_and(|v| v < 0)
            || typed.event_floor.is_some_and(|v| v < 0)
        {
            return Err(RemoteError::InvalidResponse);
        }
        if let (Some(floor), Some(oldest)) = (typed.event_floor, typed.oldest_event_seq) {
            if floor > oldest {
                return Err(RemoteError::InvalidResponse);
            }
        }
        Ok(typed)
    }

    pub async fn run_mcp_config(&self, run_id: Uuid) -> Result<Value, RemoteError> {
        let response = self
            .authorized(self.client.get(api_url(
                &self.base_url,
                &format!("/runs/{run_id}/mcp-config"),
            )?))
            .send()
            .await
            .map_err(|_| RemoteError::Transport)?;
        checked_response(response)?
            .json::<Value>()
            .await
            .map_err(|_| RemoteError::InvalidResponse)
    }

    /// Start an Agent through the Host adapter.  The payload is generic so
    /// callers can use [`StartAgentRequest`] or another compatible additive
    /// request representation without the remote client re-encoding it.
    pub async fn start_agent<T: Serialize>(
        &self,
        run_id: Uuid,
        request: T,
    ) -> Result<Value, RemoteError> {
        let response = self
            .authorized(self.client.post(api_url(
                &self.base_url,
                &format!("/runs/{run_id}/start-agent"),
            )?))
            .json(&request)
            .send()
            .await
            .map_err(|_| RemoteError::Transport)?;
        checked_response(response)?
            .json::<Value>()
            .await
            .map_err(|_| RemoteError::InvalidResponse)
    }

    /// Restart a completed Agent Run with the same launch options accepted by
    /// [`start_agent`].
    pub async fn restart_agent<T: Serialize>(
        &self,
        run_id: Uuid,
        request: T,
    ) -> Result<Value, RemoteError> {
        let response = self
            .authorized(
                self.client
                    .post(api_url(&self.base_url, &format!("/runs/{run_id}/restart"))?),
            )
            .json(&request)
            .send()
            .await
            .map_err(|_| RemoteError::Transport)?;
        checked_response(response)?
            .json::<Value>()
            .await
            .map_err(|_| RemoteError::InvalidResponse)
    }

    /// Build and send a launch request without requiring callers to assemble
    /// the wire struct manually.
    #[allow(clippy::too_many_arguments)]
    pub async fn start_agent_with_options(
        &self,
        run_id: Uuid,
        command_override: Option<&str>,
        args: &[String],
        task_prompt: Option<&str>,
        model: Option<&str>,
        auto_attach_mcp: bool,
        env_secret_refs: &[crate::SecretEnvBinding],
    ) -> Result<Value, RemoteError> {
        self.start_agent(
            run_id,
            crate::StartAgentRequest {
                command_override: command_override.map(str::to_owned),
                args: args.to_vec(),
                task_prompt: task_prompt.map(str::to_owned),
                model: model.map(str::to_owned),
                auto_attach_mcp,
                env_secret_refs: env_secret_refs.to_vec(),
                ..crate::StartAgentRequest::default()
            },
        )
        .await
    }

    /// Start an Agent with the same launch options and a stable request ID.
    /// The request ID is optional on the wire so this helper remains additive
    /// for callers that use the legacy options method above.
    #[allow(clippy::too_many_arguments)]
    pub async fn start_agent_with_options_and_request_id(
        &self,
        run_id: Uuid,
        request_id: Uuid,
        command_override: Option<&str>,
        args: &[String],
        task_prompt: Option<&str>,
        model: Option<&str>,
        auto_attach_mcp: bool,
        env_secret_refs: &[crate::SecretEnvBinding],
    ) -> Result<Value, RemoteError> {
        self.start_agent(
            run_id,
            crate::StartAgentRequest {
                request_id: Some(request_id),
                command_override: command_override.map(str::to_owned),
                args: args.to_vec(),
                task_prompt: task_prompt.map(str::to_owned),
                model: model.map(str::to_owned),
                auto_attach_mcp,
                env_secret_refs: env_secret_refs.to_vec(),
                ..crate::StartAgentRequest::default()
            },
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn restart_agent_with_options(
        &self,
        run_id: Uuid,
        command_override: Option<&str>,
        args: &[String],
        task_prompt: Option<&str>,
        model: Option<&str>,
        auto_attach_mcp: bool,
        env_secret_refs: &[crate::SecretEnvBinding],
    ) -> Result<Value, RemoteError> {
        self.restart_agent(
            run_id,
            crate::StartAgentRequest {
                command_override: command_override.map(str::to_owned),
                args: args.to_vec(),
                task_prompt: task_prompt.map(str::to_owned),
                model: model.map(str::to_owned),
                auto_attach_mcp,
                env_secret_refs: env_secret_refs.to_vec(),
                ..crate::StartAgentRequest::default()
            },
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn restart_agent_with_options_and_request_id(
        &self,
        run_id: Uuid,
        request_id: Uuid,
        command_override: Option<&str>,
        args: &[String],
        task_prompt: Option<&str>,
        model: Option<&str>,
        auto_attach_mcp: bool,
        env_secret_refs: &[crate::SecretEnvBinding],
    ) -> Result<Value, RemoteError> {
        self.restart_agent(
            run_id,
            crate::StartAgentRequest {
                request_id: Some(request_id),
                command_override: command_override.map(str::to_owned),
                args: args.to_vec(),
                task_prompt: task_prompt.map(str::to_owned),
                model: model.map(str::to_owned),
                auto_attach_mcp,
                env_secret_refs: env_secret_refs.to_vec(),
                ..crate::StartAgentRequest::default()
            },
        )
        .await
    }

    /// Explicitly named aliases for callers that use the endpoint's full
    /// terminology.
    pub async fn start_agent_run<T: Serialize>(
        &self,
        run_id: Uuid,
        request: T,
    ) -> Result<Value, RemoteError> {
        self.start_agent(run_id, request).await
    }

    pub async fn restart_agent_run<T: Serialize>(
        &self,
        run_id: Uuid,
        request: T,
    ) -> Result<Value, RemoteError> {
        self.restart_agent(run_id, request).await
    }

    pub async fn retry_task(
        &self,
        task_id: Uuid,
        expected_version: i64,
    ) -> Result<Value, RemoteError> {
        let response = self
            .authorized(
                self.client
                    .post(api_url(&self.base_url, &format!("/tasks/{task_id}/retry"))?),
            )
            .json(&json!({ "expected_version": expected_version }))
            .send()
            .await
            .map_err(|_| RemoteError::Transport)?;
        checked_response(response)?
            .json::<Value>()
            .await
            .map_err(|_| RemoteError::InvalidResponse)
    }

    pub async fn get_bot_soul(&self, bot_id: Uuid) -> Result<Value, RemoteError> {
        let response = self
            .authorized(
                self.client
                    .get(api_url(&self.base_url, &format!("/bots/{bot_id}/soul"))?),
            )
            .send()
            .await
            .map_err(|_| RemoteError::Transport)?;
        checked_response(response)?
            .json::<Value>()
            .await
            .map_err(|_| RemoteError::InvalidResponse)
    }

    pub async fn update_bot_soul(
        &self,
        bot_id: Uuid,
        expected_version: i64,
        soul_markdown: &str,
    ) -> Result<Value, RemoteError> {
        let response = self
            .authorized(
                self.client
                    .put(api_url(&self.base_url, &format!("/bots/{bot_id}/soul"))?),
            )
            .json(&json!({
                "protocol": PROTOCOL_VERSION,
                "expected_version": expected_version,
                "soul_markdown": soul_markdown,
            }))
            .send()
            .await
            .map_err(|_| RemoteError::Transport)?;
        checked_response(response)?
            .json::<Value>()
            .await
            .map_err(|_| RemoteError::InvalidResponse)
    }

    pub async fn get_bot_memory(&self, bot_id: Uuid) -> Result<Value, RemoteError> {
        let response = self
            .authorized(
                self.client
                    .get(api_url(&self.base_url, &format!("/bots/{bot_id}/memory"))?),
            )
            .send()
            .await
            .map_err(|_| RemoteError::Transport)?;
        checked_response(response)?
            .json::<Value>()
            .await
            .map_err(|_| RemoteError::InvalidResponse)
    }

    pub async fn update_bot_memory(
        &self,
        bot_id: Uuid,
        expected_version: i64,
        memory_markdown: &str,
    ) -> Result<Value, RemoteError> {
        let response = self
            .authorized(
                self.client
                    .put(api_url(&self.base_url, &format!("/bots/{bot_id}/memory"))?),
            )
            .json(&json!({
                "protocol": PROTOCOL_VERSION,
                "expected_version": expected_version,
                "memory_markdown": memory_markdown,
            }))
            .send()
            .await
            .map_err(|_| RemoteError::Transport)?;
        checked_response(response)?
            .json::<Value>()
            .await
            .map_err(|_| RemoteError::InvalidResponse)
    }

    pub async fn append_bot_memory_fact(
        &self,
        bot_id: Uuid,
        expected_version: i64,
        fact: &str,
    ) -> Result<Value, RemoteError> {
        let response = self
            .authorized(self.client.post(api_url(
                &self.base_url,
                &format!("/bots/{bot_id}/memory/facts"),
            )?))
            .json(&json!({
                "protocol": PROTOCOL_VERSION,
                "expected_version": expected_version,
                "fact": fact,
            }))
            .send()
            .await
            .map_err(|_| RemoteError::Transport)?;
        checked_response(response)?
            .json::<Value>()
            .await
            .map_err(|_| RemoteError::InvalidResponse)
    }

    pub async fn list_bot_memory_notes(&self, bot_id: Uuid) -> Result<Value, RemoteError> {
        let response = self
            .authorized(self.client.get(api_url(
                &self.base_url,
                &format!("/bots/{bot_id}/memory/notes"),
            )?))
            .send()
            .await
            .map_err(|_| RemoteError::Transport)?;
        checked_response(response)?
            .json::<Value>()
            .await
            .map_err(|_| RemoteError::InvalidResponse)
    }

    pub async fn search_bot_memory(
        &self,
        bot_id: Uuid,
        query: &str,
        limit: usize,
    ) -> Result<Value, RemoteError> {
        let mut url = api_url(&self.base_url, &format!("/bots/{bot_id}/memory/notes"))?;
        url.query_pairs_mut()
            .append_pair("q", query)
            .append_pair("limit", &limit.clamp(1, 50).to_string());
        let response = self
            .authorized(self.client.get(url))
            .send()
            .await
            .map_err(|_| RemoteError::Transport)?;
        checked_response(response)?
            .json::<Value>()
            .await
            .map_err(|_| RemoteError::InvalidResponse)
    }

    pub async fn get_bot_memory_note(
        &self,
        bot_id: Uuid,
        topic: &str,
    ) -> Result<Value, RemoteError> {
        let response = self
            .authorized(
                self.client
                    .get(bot_memory_note_url(&self.base_url, bot_id, topic)?),
            )
            .send()
            .await
            .map_err(|_| RemoteError::Transport)?;
        checked_response(response)?
            .json::<Value>()
            .await
            .map_err(|_| RemoteError::InvalidResponse)
    }

    pub async fn upsert_bot_memory_note(
        &self,
        bot_id: Uuid,
        topic: &str,
        content: &str,
        expected_version: Option<i64>,
    ) -> Result<Value, RemoteError> {
        let response = self
            .authorized(
                self.client
                    .put(bot_memory_note_url(&self.base_url, bot_id, topic)?),
            )
            .json(&json!({
                "protocol": PROTOCOL_VERSION,
                "expected_version": expected_version,
                "content": content,
            }))
            .send()
            .await
            .map_err(|_| RemoteError::Transport)?;
        checked_response(response)?
            .json::<Value>()
            .await
            .map_err(|_| RemoteError::InvalidResponse)
    }

    pub async fn delete_bot_memory_note(
        &self,
        bot_id: Uuid,
        topic: &str,
        expected_version: i64,
    ) -> Result<(), RemoteError> {
        let response = self
            .authorized(
                self.client
                    .delete(bot_memory_note_url(&self.base_url, bot_id, topic)?),
            )
            .json(&json!({
                "protocol": PROTOCOL_VERSION,
                "expected_version": expected_version,
            }))
            .send()
            .await
            .map_err(|_| RemoteError::Transport)?;
        checked_response(response)?;
        Ok(())
    }

    /// List proposals for one project.  The raw JSON method is retained so
    /// callers that need additive fields can continue to inspect the wire
    /// response directly.
    pub async fn list_memory_proposals(
        &self,
        project_id: Uuid,
        status: Option<&str>,
        limit: Option<usize>,
        include_content: bool,
    ) -> Result<Value, RemoteError> {
        let mut url = api_url(
            &self.base_url,
            &format!("/projects/{project_id}/memory-proposals"),
        )?;
        if let Some(status) = status {
            url.query_pairs_mut().append_pair("status", status);
        }
        if let Some(limit) = limit {
            url.query_pairs_mut()
                .append_pair("limit", &limit.min(100).to_string());
        }
        if include_content {
            url.query_pairs_mut().append_pair("include_content", "true");
        }
        let response = self
            .authorized(self.client.get(url))
            .send()
            .await
            .map_err(|_| RemoteError::Transport)?;
        checked_response(response)?
            .json::<Value>()
            .await
            .map_err(|_| RemoteError::InvalidResponse)
    }

    pub async fn list_memory_proposals_typed(
        &self,
        project_id: Uuid,
        status: Option<&str>,
        limit: Option<usize>,
        include_content: bool,
    ) -> Result<MemoryProposalListResponseDto, RemoteError> {
        let value = self
            .list_memory_proposals(project_id, status, limit, include_content)
            .await?;
        let response: MemoryProposalListResponseDto =
            serde_json::from_value(value).map_err(|_| RemoteError::InvalidResponse)?;
        validate_memory_proposal_list_response(response, project_id)
    }

    /// Create one proposal with optional source metadata.  The request ID is
    /// the idempotency key and is intentionally sent on every retry.
    #[allow(clippy::too_many_arguments)]
    pub async fn create_memory_proposal(
        &self,
        project_id: Uuid,
        bot_id: Uuid,
        task_id: Option<Uuid>,
        run_id: Option<Uuid>,
        summary: &str,
        content: &str,
        source_start: Option<i64>,
        source_end: Option<i64>,
        source_marker: Option<&str>,
        request_id: Uuid,
    ) -> Result<Value, RemoteError> {
        self.create_memory_proposal_with_request(
            project_id,
            MemoryProposalCreateRequest {
                protocol: PROTOCOL_VERSION,
                id: None,
                request_id,
                bot_id,
                task_id,
                run_id,
                summary: summary.to_owned(),
                content: content.to_owned(),
                source_start,
                source_end,
                source_marker: source_marker.map(str::to_owned),
                actor_id: None,
            },
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn create_memory_proposal_typed(
        &self,
        project_id: Uuid,
        bot_id: Uuid,
        task_id: Option<Uuid>,
        run_id: Option<Uuid>,
        summary: &str,
        content: &str,
        source_start: Option<i64>,
        source_end: Option<i64>,
        source_marker: Option<&str>,
        request_id: Uuid,
    ) -> Result<MemoryProposalResponseDto, RemoteError> {
        let value = self
            .create_memory_proposal(
                project_id,
                bot_id,
                task_id,
                run_id,
                summary,
                content,
                source_start,
                source_end,
                source_marker,
                request_id,
            )
            .await?;
        let response = typed_memory_proposal_response(value)?;
        validate_memory_proposal_response_scope(&response, project_id, request_id)?;
        Ok(response)
    }

    pub async fn create_memory_proposal_with_request(
        &self,
        project_id: Uuid,
        request: MemoryProposalCreateRequest,
    ) -> Result<Value, RemoteError> {
        validate_memory_proposal_create_request(&request)?;
        let response = self
            .authorized(self.client.post(api_url(
                &self.base_url,
                &format!("/projects/{project_id}/memory-proposals"),
            )?))
            .json(&request)
            .send()
            .await
            .map_err(|_| RemoteError::Transport)?;
        checked_response(response)?
            .json::<Value>()
            .await
            .map_err(|_| RemoteError::InvalidResponse)
    }

    pub async fn create_memory_proposal_with_request_typed(
        &self,
        project_id: Uuid,
        request: MemoryProposalCreateRequest,
    ) -> Result<MemoryProposalResponseDto, RemoteError> {
        let request_id = request.request_id;
        let response = typed_memory_proposal_response(
            self.create_memory_proposal_with_request(project_id, request)
                .await?,
        )?;
        validate_memory_proposal_response_scope(&response, project_id, request_id)?;
        Ok(response)
    }

    pub async fn get_memory_proposal(&self, proposal_id: Uuid) -> Result<Value, RemoteError> {
        self.get_memory_proposal_with_content(proposal_id, true)
            .await
    }

    pub async fn get_memory_proposal_with_content(
        &self,
        proposal_id: Uuid,
        include_content: bool,
    ) -> Result<Value, RemoteError> {
        let mut url = api_url(&self.base_url, &format!("/memory-proposals/{proposal_id}"))?;
        if !include_content {
            url.query_pairs_mut()
                .append_pair("include_content", "false");
        }
        let response = self
            .authorized(self.client.get(url))
            .send()
            .await
            .map_err(|_| RemoteError::Transport)?;
        checked_response(response)?
            .json::<Value>()
            .await
            .map_err(|_| RemoteError::InvalidResponse)
    }

    pub async fn get_memory_proposal_typed(
        &self,
        proposal_id: Uuid,
    ) -> Result<MemoryProposalResponseDto, RemoteError> {
        typed_memory_proposal_response(self.get_memory_proposal(proposal_id).await?)
    }

    pub async fn get_memory_proposal_with_content_typed(
        &self,
        proposal_id: Uuid,
        include_content: bool,
    ) -> Result<MemoryProposalResponseDto, RemoteError> {
        typed_memory_proposal_response(
            self.get_memory_proposal_with_content(proposal_id, include_content)
                .await?,
        )
    }

    pub async fn accept_memory_proposal(
        &self,
        proposal_id: Uuid,
        expected_version: i64,
        actor_id: Uuid,
        request_id: Uuid,
    ) -> Result<Value, RemoteError> {
        self.transition_memory_proposal(
            proposal_id,
            "accept",
            expected_version,
            actor_id,
            request_id,
        )
        .await
    }

    pub async fn accept_memory_proposal_typed(
        &self,
        proposal_id: Uuid,
        expected_version: i64,
        actor_id: Uuid,
        request_id: Uuid,
    ) -> Result<MemoryProposalResponseDto, RemoteError> {
        typed_memory_proposal_transition_response(
            self.accept_memory_proposal(proposal_id, expected_version, actor_id, request_id)
                .await?,
            request_id,
        )
    }

    pub async fn reject_memory_proposal(
        &self,
        proposal_id: Uuid,
        expected_version: i64,
        actor_id: Uuid,
        request_id: Uuid,
    ) -> Result<Value, RemoteError> {
        self.transition_memory_proposal(
            proposal_id,
            "reject",
            expected_version,
            actor_id,
            request_id,
        )
        .await
    }

    pub async fn reject_memory_proposal_typed(
        &self,
        proposal_id: Uuid,
        expected_version: i64,
        actor_id: Uuid,
        request_id: Uuid,
    ) -> Result<MemoryProposalResponseDto, RemoteError> {
        typed_memory_proposal_transition_response(
            self.reject_memory_proposal(proposal_id, expected_version, actor_id, request_id)
                .await?,
            request_id,
        )
    }

    pub async fn supersede_memory_proposal(
        &self,
        proposal_id: Uuid,
        expected_version: i64,
        actor_id: Uuid,
        request_id: Uuid,
    ) -> Result<Value, RemoteError> {
        self.transition_memory_proposal(
            proposal_id,
            "supersede",
            expected_version,
            actor_id,
            request_id,
        )
        .await
    }

    pub async fn supersede_memory_proposal_typed(
        &self,
        proposal_id: Uuid,
        expected_version: i64,
        actor_id: Uuid,
        request_id: Uuid,
    ) -> Result<MemoryProposalResponseDto, RemoteError> {
        typed_memory_proposal_transition_response(
            self.supersede_memory_proposal(proposal_id, expected_version, actor_id, request_id)
                .await?,
            request_id,
        )
    }

    async fn transition_memory_proposal(
        &self,
        proposal_id: Uuid,
        transition: &str,
        expected_version: i64,
        actor_id: Uuid,
        request_id: Uuid,
    ) -> Result<Value, RemoteError> {
        if expected_version < 1 {
            return Err(RemoteError::InvalidMemoryProposalVersion);
        }
        let response = self
            .authorized(self.client.post(api_url(
                &self.base_url,
                &format!("/memory-proposals/{proposal_id}/{transition}"),
            )?))
            .json(&MemoryProposalTransitionRequest {
                protocol: PROTOCOL_VERSION,
                request_id,
                expected_version,
                actor_id,
            })
            .send()
            .await
            .map_err(|_| RemoteError::Transport)?;
        checked_response(response)?
            .json::<Value>()
            .await
            .map_err(|_| RemoteError::InvalidResponse)
    }

    pub async fn list_proposals(
        &self,
        project_id: Uuid,
        status: Option<&str>,
        limit: Option<usize>,
        include_content: bool,
    ) -> Result<Value, RemoteError> {
        self.list_memory_proposals(project_id, status, limit, include_content)
            .await
    }

    pub async fn list_proposals_typed(
        &self,
        project_id: Uuid,
        status: Option<&str>,
        limit: Option<usize>,
        include_content: bool,
    ) -> Result<MemoryProposalListResponseDto, RemoteError> {
        self.list_memory_proposals_typed(project_id, status, limit, include_content)
            .await
    }

    pub async fn get_proposal(&self, proposal_id: Uuid) -> Result<Value, RemoteError> {
        self.get_memory_proposal(proposal_id).await
    }

    pub async fn get_proposal_typed(
        &self,
        proposal_id: Uuid,
    ) -> Result<MemoryProposalResponseDto, RemoteError> {
        self.get_memory_proposal_typed(proposal_id).await
    }

    pub async fn probe_agents(&self, check_version: bool) -> Result<Value, RemoteError> {
        let mut url = api_url(&self.base_url, "/agents/probe")?;
        url.query_pairs_mut().append_pair(
            "check_version",
            if check_version { "true" } else { "false" },
        );
        let response = self
            .authorized(self.client.get(url))
            .send()
            .await
            .map_err(|_| RemoteError::Transport)?;
        checked_response(response)?
            .json::<Value>()
            .await
            .map_err(|_| RemoteError::InvalidResponse)
    }

    pub async fn worktree_diff(
        &self,
        worktree_id: Uuid,
        max_bytes: Option<usize>,
    ) -> Result<Value, RemoteError> {
        const MAX_WORKTREE_DIFF_BYTES: usize = 256 * 1024;
        let mut url = api_url(&self.base_url, &format!("/worktrees/{worktree_id}/diff"))?;
        if let Some(max_bytes) = max_bytes {
            url.query_pairs_mut().append_pair(
                "max_bytes",
                &max_bytes.min(MAX_WORKTREE_DIFF_BYTES).to_string(),
            );
        }
        let response = self
            .authorized(self.client.get(url))
            .send()
            .await
            .map_err(|_| RemoteError::Transport)?;
        checked_response(response)?
            .json::<Value>()
            .await
            .map_err(|_| RemoteError::InvalidResponse)
    }

    /// Create one durable message delivery.  The Value-returning method is
    /// retained as the low-level API used by older callers.
    pub async fn create_message_delivery(
        &self,
        project_id: Uuid,
        message_id: Uuid,
        bot_id: Option<Uuid>,
        task_id: Option<Uuid>,
        request_id: Uuid,
    ) -> Result<Value, RemoteError> {
        let response = self
            .authorized(self.client.post(api_url(
                &self.base_url,
                &format!("/projects/{project_id}/deliveries"),
            )?))
            .json(&CreateMessageDeliveryRequest {
                request_id,
                message_id,
                bot_id,
                task_id,
            })
            .send()
            .await
            .map_err(|_| RemoteError::Transport)?;
        checked_response(response)?
            .json::<Value>()
            .await
            .map_err(|_| RemoteError::InvalidResponse)
    }

    pub async fn create_message_delivery_typed(
        &self,
        project_id: Uuid,
        message_id: Uuid,
        bot_id: Option<Uuid>,
        task_id: Option<Uuid>,
        request_id: Uuid,
    ) -> Result<MessageDeliveryResponseDto, RemoteError> {
        typed_response(
            self.create_message_delivery(project_id, message_id, bot_id, task_id, request_id)
                .await?,
        )
    }

    pub async fn create_delivery(
        &self,
        project_id: Uuid,
        message_id: Uuid,
        bot_id: Option<Uuid>,
        task_id: Option<Uuid>,
        request_id: Uuid,
    ) -> Result<Value, RemoteError> {
        self.create_message_delivery(project_id, message_id, bot_id, task_id, request_id)
            .await
    }

    pub async fn create_delivery_typed(
        &self,
        project_id: Uuid,
        message_id: Uuid,
        bot_id: Option<Uuid>,
        task_id: Option<Uuid>,
        request_id: Uuid,
    ) -> Result<MessageDeliveryResponseDto, RemoteError> {
        self.create_message_delivery_typed(project_id, message_id, bot_id, task_id, request_id)
            .await
    }

    pub async fn list_message_deliveries(
        &self,
        project_id: Uuid,
        message_id: Option<Uuid>,
        task_id: Option<Uuid>,
    ) -> Result<Value, RemoteError> {
        let mut url = api_url(
            &self.base_url,
            &format!("/projects/{project_id}/deliveries"),
        )?;
        if let Some(message_id) = message_id {
            url.query_pairs_mut()
                .append_pair("message_id", &message_id.to_string());
        }
        if let Some(task_id) = task_id {
            url.query_pairs_mut()
                .append_pair("task_id", &task_id.to_string());
        }
        let response = self
            .authorized(self.client.get(url))
            .send()
            .await
            .map_err(|_| RemoteError::Transport)?;
        checked_response(response)?
            .json::<Value>()
            .await
            .map_err(|_| RemoteError::InvalidResponse)
    }

    pub async fn list_message_deliveries_typed(
        &self,
        project_id: Uuid,
        message_id: Option<Uuid>,
        task_id: Option<Uuid>,
    ) -> Result<MessageDeliveriesResponseDto, RemoteError> {
        typed_response(
            self.list_message_deliveries(project_id, message_id, task_id)
                .await?,
        )
    }

    pub async fn list_deliveries(
        &self,
        project_id: Uuid,
        message_id: Option<Uuid>,
        task_id: Option<Uuid>,
    ) -> Result<Value, RemoteError> {
        self.list_message_deliveries(project_id, message_id, task_id)
            .await
    }

    pub async fn list_deliveries_typed(
        &self,
        project_id: Uuid,
        message_id: Option<Uuid>,
        task_id: Option<Uuid>,
    ) -> Result<MessageDeliveriesResponseDto, RemoteError> {
        self.list_message_deliveries_typed(project_id, message_id, task_id)
            .await
    }

    pub async fn get_message_delivery(&self, delivery_id: Uuid) -> Result<Value, RemoteError> {
        let response = self
            .authorized(self.client.get(api_url(
                &self.base_url,
                &format!("/deliveries/{delivery_id}"),
            )?))
            .send()
            .await
            .map_err(|_| RemoteError::Transport)?;
        checked_response(response)?
            .json::<Value>()
            .await
            .map_err(|_| RemoteError::InvalidResponse)
    }

    pub async fn get_message_delivery_typed(
        &self,
        delivery_id: Uuid,
    ) -> Result<MessageDeliveryResponseDto, RemoteError> {
        typed_response(self.get_message_delivery(delivery_id).await?)
    }

    pub async fn get_delivery(&self, delivery_id: Uuid) -> Result<Value, RemoteError> {
        self.get_message_delivery(delivery_id).await
    }

    pub async fn get_delivery_typed(
        &self,
        delivery_id: Uuid,
    ) -> Result<MessageDeliveryResponseDto, RemoteError> {
        self.get_message_delivery_typed(delivery_id).await
    }

    pub async fn transition_message_delivery(
        &self,
        delivery_id: Uuid,
        status: &str,
        run_id: Option<Uuid>,
        expected_version: i64,
        request_id: Uuid,
    ) -> Result<Value, RemoteError> {
        let response = self
            .authorized(self.client.post(api_url(
                &self.base_url,
                &format!("/deliveries/{delivery_id}/transition"),
            )?))
            .json(&TransitionMessageDeliveryRequest {
                request_id,
                expected_version,
                status: status.to_owned(),
                run_id,
            })
            .send()
            .await
            .map_err(|_| RemoteError::Transport)?;
        checked_response(response)?
            .json::<Value>()
            .await
            .map_err(|_| RemoteError::InvalidResponse)
    }

    pub async fn transition_message_delivery_typed(
        &self,
        delivery_id: Uuid,
        status: &str,
        run_id: Option<Uuid>,
        expected_version: i64,
        request_id: Uuid,
    ) -> Result<MessageDeliveryResponseDto, RemoteError> {
        typed_response(
            self.transition_message_delivery(
                delivery_id,
                status,
                run_id,
                expected_version,
                request_id,
            )
            .await?,
        )
    }

    pub async fn transition_delivery(
        &self,
        delivery_id: Uuid,
        status: &str,
        run_id: Option<Uuid>,
        expected_version: i64,
        request_id: Uuid,
    ) -> Result<Value, RemoteError> {
        self.transition_message_delivery(delivery_id, status, run_id, expected_version, request_id)
            .await
    }

    pub async fn transition_delivery_typed(
        &self,
        delivery_id: Uuid,
        status: &str,
        run_id: Option<Uuid>,
        expected_version: i64,
        request_id: Uuid,
    ) -> Result<MessageDeliveryResponseDto, RemoteError> {
        self.transition_message_delivery_typed(
            delivery_id,
            status,
            run_id,
            expected_version,
            request_id,
        )
        .await
    }

    pub async fn bind_delivery_run(
        &self,
        delivery_id: Uuid,
        run_id: Uuid,
        expected_version: i64,
        request_id: Uuid,
    ) -> Result<Value, RemoteError> {
        let response = self
            .authorized(self.client.post(api_url(
                &self.base_url,
                &format!("/deliveries/{delivery_id}/bind-run"),
            )?))
            .json(&BindMessageDeliveryRunRequest {
                request_id,
                expected_version,
                run_id,
            })
            .send()
            .await
            .map_err(|_| RemoteError::Transport)?;
        checked_response(response)?
            .json::<Value>()
            .await
            .map_err(|_| RemoteError::InvalidResponse)
    }

    pub async fn bind_delivery_run_typed(
        &self,
        delivery_id: Uuid,
        run_id: Uuid,
        expected_version: i64,
        request_id: Uuid,
    ) -> Result<MessageDeliveryResponseDto, RemoteError> {
        typed_response(
            self.bind_delivery_run(delivery_id, run_id, expected_version, request_id)
                .await?,
        )
    }

    pub async fn increment_delivery_attempt(
        &self,
        delivery_id: Uuid,
        expected_version: i64,
        request_id: Uuid,
    ) -> Result<Value, RemoteError> {
        let response = self
            .authorized(self.client.post(api_url(
                &self.base_url,
                &format!("/deliveries/{delivery_id}/attempt"),
            )?))
            .json(&IncrementMessageDeliveryAttemptRequest {
                request_id,
                expected_version,
            })
            .send()
            .await
            .map_err(|_| RemoteError::Transport)?;
        checked_response(response)?
            .json::<Value>()
            .await
            .map_err(|_| RemoteError::InvalidResponse)
    }

    pub async fn increment_delivery_attempt_typed(
        &self,
        delivery_id: Uuid,
        expected_version: i64,
        request_id: Uuid,
    ) -> Result<MessageDeliveryResponseDto, RemoteError> {
        typed_response(
            self.increment_delivery_attempt(delivery_id, expected_version, request_id)
                .await?,
        )
    }

    pub async fn create_human_decision(
        &self,
        project_id: Uuid,
        question: &str,
        options: &[String],
        default_option: Option<&str>,
        request_id: Uuid,
    ) -> Result<Value, RemoteError> {
        let response = self
            .authorized(self.client.post(api_url(
                &self.base_url,
                &format!("/projects/{project_id}/decisions"),
            )?))
            .json(&CreateHumanDecisionRequest {
                request_id,
                question,
                options,
                default_option,
            })
            .send()
            .await
            .map_err(|_| RemoteError::Transport)?;
        checked_response(response)?
            .json::<Value>()
            .await
            .map_err(|_| RemoteError::InvalidResponse)
    }

    pub async fn create_human_decision_typed(
        &self,
        project_id: Uuid,
        question: &str,
        options: &[String],
        default_option: Option<&str>,
        request_id: Uuid,
    ) -> Result<HumanDecisionResponseDto, RemoteError> {
        typed_response(
            self.create_human_decision(project_id, question, options, default_option, request_id)
                .await?,
        )
    }

    pub async fn create_decision(
        &self,
        project_id: Uuid,
        question: &str,
        options: &[String],
        default_option: Option<&str>,
        request_id: Uuid,
    ) -> Result<Value, RemoteError> {
        self.create_human_decision(project_id, question, options, default_option, request_id)
            .await
    }

    pub async fn create_decision_typed(
        &self,
        project_id: Uuid,
        question: &str,
        options: &[String],
        default_option: Option<&str>,
        request_id: Uuid,
    ) -> Result<HumanDecisionResponseDto, RemoteError> {
        self.create_human_decision_typed(project_id, question, options, default_option, request_id)
            .await
    }

    pub async fn list_human_decisions(
        &self,
        project_id: Uuid,
        task_id: Option<Uuid>,
        bot_id: Option<Uuid>,
        status: Option<&str>,
    ) -> Result<Value, RemoteError> {
        let mut url = api_url(&self.base_url, &format!("/projects/{project_id}/decisions"))?;
        if let Some(task_id) = task_id {
            url.query_pairs_mut()
                .append_pair("task_id", &task_id.to_string());
        }
        if let Some(bot_id) = bot_id {
            url.query_pairs_mut()
                .append_pair("bot_id", &bot_id.to_string());
        }
        if let Some(status) = status {
            url.query_pairs_mut().append_pair("status", status);
        }
        let response = self
            .authorized(self.client.get(url))
            .send()
            .await
            .map_err(|_| RemoteError::Transport)?;
        checked_response(response)?
            .json::<Value>()
            .await
            .map_err(|_| RemoteError::InvalidResponse)
    }

    pub async fn list_human_decisions_typed(
        &self,
        project_id: Uuid,
        task_id: Option<Uuid>,
        bot_id: Option<Uuid>,
        status: Option<&str>,
    ) -> Result<HumanDecisionsResponseDto, RemoteError> {
        typed_response(
            self.list_human_decisions(project_id, task_id, bot_id, status)
                .await?,
        )
    }

    pub async fn get_human_decision(&self, decision_id: Uuid) -> Result<Value, RemoteError> {
        let response = self
            .authorized(self.client.get(api_url(
                &self.base_url,
                &format!("/decisions/{decision_id}"),
            )?))
            .send()
            .await
            .map_err(|_| RemoteError::Transport)?;
        checked_response(response)?
            .json::<Value>()
            .await
            .map_err(|_| RemoteError::InvalidResponse)
    }

    pub async fn get_human_decision_typed(
        &self,
        decision_id: Uuid,
    ) -> Result<HumanDecisionResponseDto, RemoteError> {
        typed_response(self.get_human_decision(decision_id).await?)
    }

    pub async fn get_decision(&self, decision_id: Uuid) -> Result<Value, RemoteError> {
        self.get_human_decision(decision_id).await
    }

    pub async fn get_decision_typed(
        &self,
        decision_id: Uuid,
    ) -> Result<HumanDecisionResponseDto, RemoteError> {
        self.get_human_decision_typed(decision_id).await
    }

    pub async fn answer_human_decision(
        &self,
        decision_id: Uuid,
        answer: &str,
        expected_version: i64,
        actor_id: Uuid,
        request_id: Uuid,
    ) -> Result<Value, RemoteError> {
        let response = self
            .authorized(self.client.post(api_url(
                &self.base_url,
                &format!("/decisions/{decision_id}/answer"),
            )?))
            .json(&AnswerHumanDecisionRequest {
                request_id,
                expected_version,
                answer,
                actor_id,
            })
            .send()
            .await
            .map_err(|_| RemoteError::Transport)?;
        checked_response(response)?
            .json::<Value>()
            .await
            .map_err(|_| RemoteError::InvalidResponse)
    }

    pub async fn answer_human_decision_typed(
        &self,
        decision_id: Uuid,
        answer: &str,
        expected_version: i64,
        actor_id: Uuid,
        request_id: Uuid,
    ) -> Result<HumanDecisionResponseDto, RemoteError> {
        typed_response(
            self.answer_human_decision(decision_id, answer, expected_version, actor_id, request_id)
                .await?,
        )
    }

    pub async fn answer_decision(
        &self,
        decision_id: Uuid,
        answer: &str,
        expected_version: i64,
        actor_id: Uuid,
        request_id: Uuid,
    ) -> Result<Value, RemoteError> {
        self.answer_human_decision(decision_id, answer, expected_version, actor_id, request_id)
            .await
    }

    pub async fn answer_decision_typed(
        &self,
        decision_id: Uuid,
        answer: &str,
        expected_version: i64,
        actor_id: Uuid,
        request_id: Uuid,
    ) -> Result<HumanDecisionResponseDto, RemoteError> {
        self.answer_human_decision_typed(
            decision_id,
            answer,
            expected_version,
            actor_id,
            request_id,
        )
        .await
    }

    pub async fn cancel_human_decision(
        &self,
        decision_id: Uuid,
        expected_version: i64,
        actor_id: Uuid,
        request_id: Uuid,
    ) -> Result<Value, RemoteError> {
        self.transition_human_decision(
            decision_id,
            "cancel",
            expected_version,
            actor_id,
            request_id,
        )
        .await
    }

    pub async fn cancel_human_decision_typed(
        &self,
        decision_id: Uuid,
        expected_version: i64,
        actor_id: Uuid,
        request_id: Uuid,
    ) -> Result<HumanDecisionResponseDto, RemoteError> {
        typed_response(
            self.cancel_human_decision(decision_id, expected_version, actor_id, request_id)
                .await?,
        )
    }

    pub async fn cancel_decision(
        &self,
        decision_id: Uuid,
        expected_version: i64,
        actor_id: Uuid,
        request_id: Uuid,
    ) -> Result<Value, RemoteError> {
        self.cancel_human_decision(decision_id, expected_version, actor_id, request_id)
            .await
    }

    pub async fn cancel_decision_typed(
        &self,
        decision_id: Uuid,
        expected_version: i64,
        actor_id: Uuid,
        request_id: Uuid,
    ) -> Result<HumanDecisionResponseDto, RemoteError> {
        self.cancel_human_decision_typed(decision_id, expected_version, actor_id, request_id)
            .await
    }

    pub async fn expire_human_decision(
        &self,
        decision_id: Uuid,
        expected_version: i64,
        actor_id: Uuid,
        request_id: Uuid,
    ) -> Result<Value, RemoteError> {
        self.transition_human_decision(
            decision_id,
            "expire",
            expected_version,
            actor_id,
            request_id,
        )
        .await
    }

    pub async fn expire_human_decision_typed(
        &self,
        decision_id: Uuid,
        expected_version: i64,
        actor_id: Uuid,
        request_id: Uuid,
    ) -> Result<HumanDecisionResponseDto, RemoteError> {
        typed_response(
            self.expire_human_decision(decision_id, expected_version, actor_id, request_id)
                .await?,
        )
    }

    pub async fn expire_decision(
        &self,
        decision_id: Uuid,
        expected_version: i64,
        actor_id: Uuid,
        request_id: Uuid,
    ) -> Result<Value, RemoteError> {
        self.expire_human_decision(decision_id, expected_version, actor_id, request_id)
            .await
    }

    pub async fn expire_decision_typed(
        &self,
        decision_id: Uuid,
        expected_version: i64,
        actor_id: Uuid,
        request_id: Uuid,
    ) -> Result<HumanDecisionResponseDto, RemoteError> {
        self.expire_human_decision_typed(decision_id, expected_version, actor_id, request_id)
            .await
    }

    async fn transition_human_decision(
        &self,
        decision_id: Uuid,
        transition: &str,
        expected_version: i64,
        actor_id: Uuid,
        request_id: Uuid,
    ) -> Result<Value, RemoteError> {
        let response = self
            .authorized(self.client.post(api_url(
                &self.base_url,
                &format!("/decisions/{decision_id}/{transition}"),
            )?))
            .json(&TransitionHumanDecisionRequest {
                request_id,
                expected_version,
                actor_id,
            })
            .send()
            .await
            .map_err(|_| RemoteError::Transport)?;
        checked_response(response)?
            .json::<Value>()
            .await
            .map_err(|_| RemoteError::InvalidResponse)
    }

    pub async fn evaluate_task_delivery<T: Serialize>(
        &self,
        task_id: Uuid,
        request: &T,
    ) -> Result<Value, RemoteError> {
        let response = self
            .authorized(self.client.post(api_url(
                &self.base_url,
                &format!("/tasks/{task_id}/delivery/evaluate"),
            )?))
            .json(request)
            .send()
            .await
            .map_err(|_| RemoteError::Transport)?;
        checked_response(response)?
            .json::<Value>()
            .await
            .map_err(|_| RemoteError::InvalidResponse)
    }

    pub async fn update_project_merge_policy(
        &self,
        project_id: Uuid,
        expected_version: i64,
        merge_policy: &str,
    ) -> Result<Value, RemoteError> {
        let response = self
            .authorized(self.client.patch(api_url(
                &self.base_url,
                &format!("/projects/{project_id}/policy"),
            )?))
            .json(&json!({
                "expected_version": expected_version,
                "merge_policy": merge_policy,
            }))
            .send()
            .await
            .map_err(|_| RemoteError::Transport)?;
        checked_response(response)?
            .json::<Value>()
            .await
            .map_err(|_| RemoteError::InvalidResponse)
    }

    pub async fn update_project_worktree_root(
        &self,
        project_id: Uuid,
        expected_version: i64,
        worktree_root: Option<String>,
    ) -> Result<Value, RemoteError> {
        let response = self
            .authorized(self.client.patch(api_url(
                &self.base_url,
                &format!("/projects/{project_id}/worktree-root"),
            )?))
            .json(&json!({
                "protocol": PROTOCOL_VERSION,
                "expected_version": expected_version,
                "worktree_root": worktree_root,
            }))
            .send()
            .await
            .map_err(|_| RemoteError::Transport)?;
        checked_response(response)?
            .json::<Value>()
            .await
            .map_err(|_| RemoteError::InvalidResponse)
    }

    pub async fn list_outbox_effects(
        &self,
        status: Option<&str>,
        limit: usize,
    ) -> Result<Value, RemoteError> {
        let mut url = api_url(&self.base_url, "/outbox")?;
        if let Some(status) = status {
            url.query_pairs_mut().append_pair("status", status);
        }
        url.query_pairs_mut()
            .append_pair("limit", &limit.to_string());
        let response = self
            .authorized(self.client.get(url))
            .send()
            .await
            .map_err(|_| RemoteError::Transport)?;
        checked_response(response)?
            .json::<Value>()
            .await
            .map_err(|_| RemoteError::InvalidResponse)
    }

    pub async fn update_task_merge_policy(
        &self,
        task_id: Uuid,
        expected_version: i64,
        merge_policy_override: Option<&str>,
    ) -> Result<Value, RemoteError> {
        let response = self
            .authorized(self.client.patch(api_url(
                &self.base_url,
                &format!("/tasks/{task_id}/policy"),
            )?))
            .json(&json!({
                "expected_version": expected_version,
                "merge_policy_override": merge_policy_override,
            }))
            .send()
            .await
            .map_err(|_| RemoteError::Transport)?;
        checked_response(response)?
            .json::<Value>()
            .await
            .map_err(|_| RemoteError::InvalidResponse)
    }

    pub async fn schedule_and_provision(
        &self,
        project_id: Uuid,
        coordinator_bot_id: Uuid,
        base_branch: Option<&str>,
        auto_create_worktree: bool,
    ) -> Result<Value, RemoteError> {
        let response = self
            .authorized(self.client.post(api_url(
                &self.base_url,
                &format!("/projects/{project_id}/schedule-provision"),
            )?))
            .json(&json!({
                "coordinator_bot_id": coordinator_bot_id,
                "base_branch": base_branch,
                "auto_create_worktree": auto_create_worktree,
            }))
            .send()
            .await
            .map_err(|_| RemoteError::Transport)?;
        checked_response(response)?
            .json::<Value>()
            .await
            .map_err(|_| RemoteError::InvalidResponse)
    }

    pub async fn list_project_tools(
        &self,
        project_id: Uuid,
        role: Option<&str>,
        bot_id: Option<Uuid>,
    ) -> Result<Value, RemoteError> {
        let mut url = api_url(&self.base_url, &format!("/projects/{project_id}/tools"))?;
        if let Some(role) = role {
            url.query_pairs_mut().append_pair("role", role);
        }
        if let Some(bot_id) = bot_id {
            url.query_pairs_mut()
                .append_pair("bot_id", &bot_id.to_string());
        }
        let response = self
            .authorized(self.client.get(url))
            .send()
            .await
            .map_err(|_| RemoteError::Transport)?;
        checked_response(response)?
            .json::<Value>()
            .await
            .map_err(|_| RemoteError::InvalidResponse)
    }

    pub async fn call_project_tool<T: Serialize>(
        &self,
        project_id: Uuid,
        actor_role: &str,
        bot_id: Option<Uuid>,
        request: &T,
    ) -> Result<Value, RemoteError> {
        let payload = json!({
            "actor_role": actor_role,
            "bot_id": bot_id,
            "request": serde_json::to_value(request)
                .map_err(|_| RemoteError::InvalidResponse)?,
        });
        let response = self
            .authorized(self.client.post(api_url(
                &self.base_url,
                &format!("/projects/{project_id}/tools/call"),
            )?))
            .json(&payload)
            .send()
            .await
            .map_err(|_| RemoteError::Transport)?;
        checked_response(response)?
            .json::<Value>()
            .await
            .map_err(|_| RemoteError::InvalidResponse)
    }

    /// Fetch the event page after the caller's last observed sequence.
    ///
    /// This method keeps the original JSON return type for source
    /// compatibility.  Use [`Self::event_replay_page`] when typed replay
    /// metadata and reason handling are desired.
    pub async fn events_page(&self, after: i64) -> Result<Value, RemoteError> {
        validate_after(after)?;
        validate_base_url(&self.base_url)?;
        let mut url = api_url(&self.base_url, "/events")?;
        url.query_pairs_mut()
            .append_pair("after", &after.to_string());
        let response = self
            .authorized(self.client.get(url))
            .send()
            .await
            .map_err(|_| RemoteError::Transport)?;
        checked_response(response)?
            .json::<Value>()
            .await
            .map_err(|_| RemoteError::InvalidResponse)
    }

    /// Fetch and decode an event page with forward-compatible typed metadata.
    ///
    /// Older Hosts may omit `reason` or use `snapshot_reason`.  The response
    /// type derives a reason from the event count and snapshot flag when both
    /// fields are absent.
    pub async fn event_replay_page(
        &self,
        last_event_sequence: i64,
    ) -> Result<EventReplayPage, RemoteError> {
        let value = self.events_page(last_event_sequence).await?;
        let mut page: EventReplayPage =
            serde_json::from_value(value).map_err(|_| RemoteError::InvalidResponse)?;
        page.classify_cursor(last_event_sequence);
        validate_event_replay_page(&page, last_event_sequence)?;
        Ok(page)
    }

    /// Alias for [`Self::event_replay_page`] that makes the replay intent explicit.
    pub async fn replay_events(
        &self,
        last_event_sequence: i64,
    ) -> Result<EventReplayPage, RemoteError> {
        self.event_replay_page(last_event_sequence).await
    }

    /// Continue an event stream from the caller's last observed sequence.
    ///
    /// The Host bounds each response page. This helper follows each page until
    /// it reaches the Host sequence observed at the start of the reconnect.
    /// Duplicate event sequences are discarded and an out-of-order page is
    /// rejected before it can reach a caller. A snapshot or cursor-ahead page
    /// is returned as an explicit outcome and is never retried.
    pub async fn reconnect(
        &self,
        last_event_sequence: i64,
    ) -> Result<EventReplayPage, RemoteError> {
        self.reconnect_with_backoff(
            last_event_sequence,
            Self::DEFAULT_RECONNECT_ATTEMPTS,
            Self::DEFAULT_RECONNECT_BACKOFF,
        )
        .await
    }

    /// Maximum total HTTP attempts made by [`Self::reconnect_with_backoff`].
    /// The caller may request fewer attempts, but a large value is clamped so
    /// a reconnect cannot become an unbounded request loop.
    pub const MAX_RECONNECT_ATTEMPTS: usize = 8;

    /// Maximum number of event pages followed by one reconnect operation.
    pub const MAX_RECONNECT_PAGES: usize = 64;

    /// Conservative default for transient network failures.
    pub const DEFAULT_RECONNECT_ATTEMPTS: usize = 3;

    /// Deterministic default delay before the first retry.
    pub const DEFAULT_RECONNECT_BACKOFF: Duration = Duration::from_millis(25);

    /// Maximum delay used by the exponential reconnect schedule.
    pub const MAX_RECONNECT_BACKOFF: Duration = Duration::from_secs(2);

    /// Calculate a bounded exponential delay without introducing randomness.
    /// Keeping this logic pure makes retry behavior deterministic in tests and
    /// gives callers an inspectable backoff schedule.
    pub fn reconnect_backoff(initial: Duration, retry_index: usize) -> Duration {
        let initial = initial.min(Self::MAX_RECONNECT_BACKOFF);
        if initial.is_zero() {
            return Duration::ZERO;
        }
        let multiplier = 1u128 << retry_index.min(16);
        let millis = initial.as_millis().saturating_mul(multiplier);
        let bounded = millis.min(Self::MAX_RECONNECT_BACKOFF.as_millis());
        Duration::from_millis(bounded as u64)
    }

    /// Reconnect with a bounded retry schedule. Only transport and explicitly
    /// transient HTTP failures are retried. Authentication and authorization
    /// failures return immediately so a revoked or expired token is never
    /// hammered with blind retries.
    ///
    /// `max_attempts` counts the initial request. Values above
    /// [`Self::MAX_RECONNECT_ATTEMPTS`] are clamped.
    pub async fn reconnect_with_backoff(
        &self,
        last_event_sequence: i64,
        max_attempts: usize,
        initial_backoff: Duration,
    ) -> Result<EventReplayPage, RemoteError> {
        validate_after(last_event_sequence)?;
        if max_attempts == 0 {
            return Err(RemoteError::InvalidReconnectAttempts);
        }
        let attempts = max_attempts.min(Self::MAX_RECONNECT_ATTEMPTS);
        for attempt in 0..attempts {
            match self.reconnect_once(last_event_sequence).await {
                Ok(page) => return Ok(page),
                Err(error) if attempt + 1 < attempts && error.is_retryable_reconnect_error() => {
                    let delay = Self::reconnect_backoff(initial_backoff, attempt);
                    if !delay.is_zero() {
                        tokio::time::sleep(delay).await;
                    }
                }
                Err(error) => return Err(error),
            }
        }
        Err(RemoteError::InvalidReconnectAttempts)
    }

    async fn reconnect_once(
        &self,
        last_event_sequence: i64,
    ) -> Result<EventReplayPage, RemoteError> {
        let first_page = self.event_replay_page(last_event_sequence).await?;
        if first_page.snapshot_required
            || first_page.reason.is_snapshot_required()
            || first_page.events.is_empty()
        {
            return Ok(first_page);
        }

        let mut result = first_page.clone();
        let first_events = first_page.events.clone();
        result.events.clear();
        let mut seen = HashSet::new();
        let mut cursor = last_event_sequence;
        merge_event_page(&mut result.events, &mut seen, &mut cursor, &first_events)?;
        let mut target = first_page.last_event_seq;
        if target > last_event_sequence && cursor == last_event_sequence {
            return Err(RemoteError::InvalidResponse);
        }
        let mut pages = 1usize;

        while cursor < target {
            if pages >= Self::MAX_RECONNECT_PAGES {
                return Err(RemoteError::ReconnectPageLimit);
            }
            let next_page = self.event_replay_page(cursor).await?;
            if next_page.snapshot_required
                || next_page.reason.is_snapshot_required()
                || next_page.reason.is_cursor_ahead()
            {
                return Ok(next_page);
            }
            let next_target = next_page.last_event_seq;
            if next_target < target || next_target < cursor {
                return Err(RemoteError::InvalidResponse);
            }
            if next_page.events.is_empty() && next_target > cursor {
                return Err(RemoteError::InvalidResponse);
            }
            let next_events = next_page.events.clone();
            let previous_cursor = cursor;
            merge_event_page(&mut result.events, &mut seen, &mut cursor, &next_events)?;
            if cursor == previous_cursor && next_target > previous_cursor {
                return Err(RemoteError::InvalidResponse);
            }
            result.oldest_event_seq = next_page.oldest_event_seq;
            result.extra.extend(next_page.extra);
            target = next_target;
            pages += 1;
        }

        result.snapshot_required = false;
        result.last_event_seq = target;
        result.reason = if result.events.is_empty() {
            EventReplayReason::Empty
        } else if matches!(&result.reason, EventReplayReason::Unknown(_)) {
            result.reason.clone()
        } else {
            EventReplayReason::Available
        };
        Ok(result)
    }

    pub async fn snapshot(&self) -> Result<Value, RemoteError> {
        self.snapshot_request(None).await
    }

    /// Fetch a snapshot using the caller's last observed event sequence.
    ///
    /// The Value-returning method is additive to the legacy [`snapshot`]
    /// helper. It keeps the complete wire response available to callers while
    /// allowing a stale or ahead cursor to be diagnosed from the returned
    /// floor and ceiling metadata.
    pub async fn snapshot_after(&self, after: i64) -> Result<Value, RemoteError> {
        validate_after(after)?;
        self.snapshot_request(Some(after)).await
    }

    async fn snapshot_request(&self, after: Option<i64>) -> Result<Value, RemoteError> {
        let mut url = api_url(&self.base_url, "/snapshot")?;
        if let Some(after) = after {
            url.query_pairs_mut()
                .append_pair("after", &after.to_string());
        }
        let response = self
            .authorized(self.client.get(url))
            .send()
            .await
            .map_err(|_| RemoteError::Transport)?;
        let response = checked_response(response)?;
        response
            .json::<Value>()
            .await
            .map_err(|_| RemoteError::InvalidResponse)
    }

    pub async fn snapshot_typed(&self) -> Result<SnapshotResponseDto, RemoteError> {
        let value = self.snapshot().await?;
        self.decode_snapshot(value)
    }

    pub async fn snapshot_typed_after(
        &self,
        after: i64,
    ) -> Result<SnapshotResponseDto, RemoteError> {
        let value = self.snapshot_after(after).await?;
        self.decode_snapshot(value)
    }

    fn decode_snapshot(&self, value: Value) -> Result<SnapshotResponseDto, RemoteError> {
        let typed: SnapshotResponseDto =
            serde_json::from_value(value).map_err(|_| RemoteError::InvalidResponse)?;
        if typed.protocol != PROTOCOL_VERSION
            || typed.last_event_seq < 0
            || typed.snapshot_seq.is_some_and(|v| v < 0)
            || typed.oldest_event_seq.is_some_and(|v| v < 0)
            || typed.event_floor.is_some_and(|v| v < 0)
            || typed.event_ceiling.is_some_and(|v| v < 0)
        {
            return Err(RemoteError::InvalidResponse);
        }
        if let Some(floor) = typed.event_floor {
            if floor > typed.last_event_seq {
                return Err(RemoteError::InvalidResponse);
            }
        }
        if let Some(seq) = typed.snapshot_seq {
            if seq > typed.last_event_seq {
                return Err(RemoteError::InvalidResponse);
            }
        }
        if let Some(ceiling) = typed.event_ceiling {
            if ceiling != typed.last_event_seq {
                return Err(RemoteError::InvalidResponse);
            }
            if typed.snapshot_seq.is_some_and(|seq| seq > ceiling) {
                return Err(RemoteError::InvalidResponse);
            }
        }
        if let (Some(floor), Some(oldest)) = (typed.event_floor, typed.oldest_event_seq) {
            let expected_floor = if oldest > 0 { oldest - 1 } else { 0 };
            if floor != expected_floor {
                return Err(RemoteError::InvalidResponse);
            }
        }
        Ok(typed)
    }

    pub async fn command(&self, request: &Value) -> Result<Value, RemoteError> {
        let response = self
            .authorized(self.client.post(api_url(&self.base_url, "/commands")?))
            .json(request)
            .send()
            .await
            .map_err(|_| RemoteError::Transport)?;
        let response = checked_response(response)?;
        response
            .json::<Value>()
            .await
            .map_err(|_| RemoteError::InvalidResponse)
    }

    /// Execute a command and decode only the stable acknowledgement projection.
    pub async fn command_typed(&self, request: &Value) -> Result<CommandResponseDto, RemoteError> {
        typed_response(self.command(request).await?)
    }

    /// Decode one event envelope while ignoring additive unknown fields.
    pub async fn event_envelope_typed(
        &self,
        value: Value,
    ) -> Result<EventEnvelopeDto, RemoteError> {
        typed_response(value)
    }

    pub async fn merge_task(
        &self,
        task_id: Uuid,
        expected_version: i64,
        worktree_id: Uuid,
    ) -> Result<Value, RemoteError> {
        self.merge_task_with_options(task_id, expected_version, worktree_id, false)
            .await
    }

    pub async fn merge_task_with_options(
        &self,
        task_id: Uuid,
        expected_version: i64,
        worktree_id: Uuid,
        allow_protected_branch: bool,
    ) -> Result<Value, RemoteError> {
        let response = self
            .authorized(
                self.client
                    .post(api_url(&self.base_url, &format!("/tasks/{task_id}/merge"))?),
            )
            .json(&json!({
                "expected_version": expected_version,
                "worktree_id": worktree_id,
                "allow_protected_branch": allow_protected_branch,
            }))
            .send()
            .await
            .map_err(|_| RemoteError::Transport)?;
        checked_response(response)?
            .json::<Value>()
            .await
            .map_err(|_| RemoteError::InvalidResponse)
    }

    pub async fn push_project(
        &self,
        project_id: Uuid,
        remote: &str,
        branch: Option<&str>,
    ) -> Result<Value, RemoteError> {
        self.push_project_with_retry(project_id, remote, branch, 0)
            .await
    }

    pub async fn push_project_with_retry(
        &self,
        project_id: Uuid,
        remote: &str,
        branch: Option<&str>,
        retries: u8,
    ) -> Result<Value, RemoteError> {
        self.push_project_with_options(project_id, remote, branch, retries, false)
            .await
    }

    pub async fn push_project_with_options(
        &self,
        project_id: Uuid,
        remote: &str,
        branch: Option<&str>,
        retries: u8,
        allow_protected_branch: bool,
    ) -> Result<Value, RemoteError> {
        if remote.trim().is_empty() {
            return Err(RemoteError::UnsafeUrl);
        }
        let response = self
            .authorized(self.client.post(api_url(
                &self.base_url,
                &format!("/projects/{project_id}/push"),
            )?))
            .json(&json!({
                "remote": remote,
                "branch": branch,
                "retries": retries,
                "allow_protected_branch": allow_protected_branch,
            }))
            .send()
            .await
            .map_err(|_| RemoteError::Transport)?;
        checked_response(response)?
            .json::<Value>()
            .await
            .map_err(|_| RemoteError::InvalidResponse)
    }

    pub async fn add_task_dependency(
        &self,
        task_id: Uuid,
        depends_on_task_id: Uuid,
    ) -> Result<Value, RemoteError> {
        let response = self
            .authorized(self.client.post(api_url(
                &self.base_url,
                &format!("/tasks/{task_id}/dependencies"),
            )?))
            .json(&json!({ "depends_on_task_id": depends_on_task_id }))
            .send()
            .await
            .map_err(|_| RemoteError::Transport)?;
        checked_response(response)?
            .json::<Value>()
            .await
            .map_err(|_| RemoteError::InvalidResponse)
    }

    pub async fn assign_task(
        &self,
        task_id: Uuid,
        expected_version: i64,
        assignee_bot_id: Option<Uuid>,
    ) -> Result<Value, RemoteError> {
        let response = self
            .authorized(self.client.patch(api_url(
                &self.base_url,
                &format!("/tasks/{task_id}/assignee"),
            )?))
            .json(&json!({
                "expected_version": expected_version,
                "assignee_bot_id": assignee_bot_id,
            }))
            .send()
            .await
            .map_err(|_| RemoteError::Transport)?;
        checked_response(response)?
            .json::<Value>()
            .await
            .map_err(|_| RemoteError::InvalidResponse)
    }

    pub async fn list_task_dependencies(&self, task_id: Uuid) -> Result<Value, RemoteError> {
        let response = self
            .authorized(self.client.get(api_url(
                &self.base_url,
                &format!("/tasks/{task_id}/dependencies"),
            )?))
            .send()
            .await
            .map_err(|_| RemoteError::Transport)?;
        checked_response(response)?
            .json::<Value>()
            .await
            .map_err(|_| RemoteError::InvalidResponse)
    }

    pub async fn schedule_project(
        &self,
        project_id: Uuid,
        coordinator_bot_id: Uuid,
    ) -> Result<Value, RemoteError> {
        let request = json!({
            "request_id": Uuid::new_v4(),
            "command": "project.schedule",
            "payload": {
                "project_id": project_id,
                "coordinator_bot_id": coordinator_bot_id,
            },
        });
        let response = self.command(&request).await?;
        response
            .get("result")
            .cloned()
            .ok_or(RemoteError::InvalidResponse)
    }

    pub async fn revoke_client(&self, client_id: Uuid) -> Result<(), RemoteError> {
        let response = self
            .authorized(self.client.post(api_url(
                &self.base_url,
                &format!("/clients/{client_id}/revoke"),
            )?))
            .send()
            .await
            .map_err(|_| RemoteError::Transport)?;
        checked_response(response)?;
        Ok(())
    }

    pub async fn list_files(
        &self,
        project_id: Uuid,
        relative_dir: Option<&str>,
    ) -> Result<Value, RemoteError> {
        let mut url = api_url(&self.base_url, &format!("/projects/{project_id}/files"))?;
        if let Some(relative_dir) = relative_dir {
            validate_relative_path(relative_dir)?;
            url.query_pairs_mut().append_pair("path", relative_dir);
        }
        let response = self
            .authorized(self.client.get(url))
            .send()
            .await
            .map_err(|_| RemoteError::Transport)?;
        checked_response(response)?
            .json::<Value>()
            .await
            .map_err(|_| RemoteError::InvalidResponse)
    }

    pub async fn read_file(
        &self,
        project_id: Uuid,
        relative_path: &str,
    ) -> Result<Value, RemoteError> {
        let url = project_file_url(&self.base_url, project_id, relative_path)?;
        let response = self
            .authorized(self.client.get(url))
            .send()
            .await
            .map_err(|_| RemoteError::Transport)?;
        checked_response(response)?
            .json::<Value>()
            .await
            .map_err(|_| RemoteError::InvalidResponse)
    }

    pub async fn write_file(
        &self,
        project_id: Uuid,
        relative_path: &str,
        content: &str,
        expected_hash: Option<&str>,
    ) -> Result<Value, RemoteError> {
        let url = project_file_url(&self.base_url, project_id, relative_path)?;
        let response = self
            .authorized(self.client.put(url))
            .json(&FileWriteRequest {
                content,
                expected_hash,
            })
            .send()
            .await
            .map_err(|_| RemoteError::Transport)?;
        checked_response(response)?
            .json::<Value>()
            .await
            .map_err(|_| RemoteError::InvalidResponse)
    }

    pub async fn delete_file(
        &self,
        project_id: Uuid,
        relative_path: &str,
        expected_hash: Option<&str>,
    ) -> Result<Value, RemoteError> {
        let url = project_file_url(&self.base_url, project_id, relative_path)?;
        let response = self
            .authorized(self.client.delete(url))
            .json(&json!({ "expected_hash": expected_hash }))
            .send()
            .await
            .map_err(|_| RemoteError::Transport)?;
        checked_response(response)?
            .json::<Value>()
            .await
            .map_err(|_| RemoteError::InvalidResponse)
    }

    pub async fn create_directory(
        &self,
        project_id: Uuid,
        relative_path: &str,
    ) -> Result<Value, RemoteError> {
        validate_relative_path(relative_path)?;
        if relative_path.is_empty() {
            return Err(RemoteError::InvalidResponse);
        }
        let response = self
            .authorized(self.client.post(api_url(
                &self.base_url,
                &format!("/projects/{project_id}/directories"),
            )?))
            .json(&json!({ "path": relative_path }))
            .send()
            .await
            .map_err(|_| RemoteError::Transport)?;
        checked_response(response)?
            .json::<Value>()
            .await
            .map_err(|_| RemoteError::InvalidResponse)
    }

    pub async fn batch_copy_files(
        &self,
        project_id: Uuid,
        files: &[FileTransfer],
    ) -> Result<Value, RemoteError> {
        self.batch_transfer_files(project_id, files, "batch-copy")
            .await
    }

    pub async fn batch_move_files(
        &self,
        project_id: Uuid,
        files: &[FileTransfer],
    ) -> Result<Value, RemoteError> {
        self.batch_transfer_files(project_id, files, "batch-move")
            .await
    }

    async fn batch_transfer_files(
        &self,
        project_id: Uuid,
        files: &[FileTransfer],
        operation: &str,
    ) -> Result<Value, RemoteError> {
        if files.is_empty() || files.len() > 100 {
            return Err(RemoteError::InvalidResponse);
        }
        for file in files {
            validate_relative_path(&file.source)?;
            validate_relative_path(&file.destination)?;
            if file.source.is_empty() || file.destination.is_empty() {
                return Err(RemoteError::InvalidResponse);
            }
        }
        let response = self
            .authorized(self.client.post(api_url(
                &self.base_url,
                &format!("/projects/{project_id}/files/{operation}"),
            )?))
            .json(&json!({ "files": files }))
            .send()
            .await
            .map_err(|_| RemoteError::Transport)?;
        checked_response(response)?
            .json::<Value>()
            .await
            .map_err(|_| RemoteError::InvalidResponse)
    }

    pub async fn list_artifacts(
        &self,
        project_id: Uuid,
        task_id: Option<Uuid>,
    ) -> Result<Value, RemoteError> {
        self.list_artifacts_page(project_id, task_id, None, None)
            .await
    }

    pub async fn list_artifacts_page(
        &self,
        project_id: Uuid,
        task_id: Option<Uuid>,
        cursor: Option<&str>,
        limit: Option<usize>,
    ) -> Result<Value, RemoteError> {
        let mut url = api_url(&self.base_url, &format!("/projects/{project_id}/artifacts"))?;
        {
            let mut query = url.query_pairs_mut();
            if let Some(task_id) = task_id {
                query.append_pair("task_id", &task_id.to_string());
            }
            if let Some(cursor) = cursor {
                query.append_pair("cursor", cursor);
            }
            if let Some(limit) = limit {
                query.append_pair("limit", &limit.to_string());
            }
        }
        let response = self
            .authorized(self.client.get(url))
            .send()
            .await
            .map_err(|_| RemoteError::Transport)?;
        checked_response(response)?
            .json::<Value>()
            .await
            .map_err(|_| RemoteError::InvalidResponse)
    }

    pub async fn upload_artifact(
        &self,
        project_id: Uuid,
        task_id: Option<Uuid>,
        kind: &str,
        mime_type: Option<&str>,
        content: &[u8],
    ) -> Result<Value, RemoteError> {
        validate_artifact_kind(kind)?;
        if content.len() > MAX_ARTIFACT_BYTES {
            return Err(RemoteError::ArtifactTooLarge);
        }
        let mut url = api_url(&self.base_url, &format!("/projects/{project_id}/artifacts"))?;
        {
            let mut query = url.query_pairs_mut();
            query.append_pair("kind", kind);
            if let Some(task_id) = task_id {
                query.append_pair("task_id", &task_id.to_string());
            }
        }
        let mut request = self.authorized(self.client.post(url));
        if let Some(mime_type) = mime_type.filter(|value| !value.is_empty()) {
            request = request.header("content-type", mime_type);
        }
        let response = request
            .body(content.to_vec())
            .send()
            .await
            .map_err(|_| RemoteError::Transport)?;
        checked_response(response)?
            .json::<Value>()
            .await
            .map_err(|_| RemoteError::InvalidResponse)
    }

    pub async fn create_artifact_upload(
        &self,
        project_id: Uuid,
        task_id: Option<Uuid>,
        kind: &str,
        mime_type: Option<&str>,
        size_bytes: u64,
        sha256: Option<&str>,
    ) -> Result<Value, RemoteError> {
        validate_artifact_kind(kind)?;
        if size_bytes > MAX_ARTIFACT_BYTES as u64 {
            return Err(RemoteError::ArtifactTooLarge);
        }
        let response = self
            .authorized(self.client.post(api_url(
                &self.base_url,
                &format!("/projects/{project_id}/artifact-uploads"),
            )?))
            .json(&CreateArtifactUploadRequest {
                task_id,
                kind,
                mime_type,
                size_bytes,
                sha256,
            })
            .send()
            .await
            .map_err(|_| RemoteError::Transport)?;
        checked_response(response)?
            .json::<Value>()
            .await
            .map_err(|_| RemoteError::InvalidResponse)
    }

    pub async fn artifact_upload_status(&self, upload_id: Uuid) -> Result<Value, RemoteError> {
        let response = self
            .authorized(self.client.get(api_url(
                &self.base_url,
                &format!("/artifact-uploads/{upload_id}"),
            )?))
            .send()
            .await
            .map_err(|_| RemoteError::Transport)?;
        checked_response(response)?
            .json::<Value>()
            .await
            .map_err(|_| RemoteError::InvalidResponse)
    }

    pub async fn upload_artifact_chunk(
        &self,
        upload_id: Uuid,
        offset: u64,
        total_size: u64,
        chunk: &[u8],
    ) -> Result<Value, RemoteError> {
        if chunk.is_empty() {
            return Err(RemoteError::InvalidChunkSize);
        }
        let end = offset
            .checked_add(chunk.len() as u64)
            .and_then(|end| end.checked_sub(1))
            .ok_or(RemoteError::InvalidResponse)?;
        if end >= total_size || total_size > MAX_ARTIFACT_BYTES as u64 {
            return Err(RemoteError::ArtifactTooLarge);
        }
        let response = self
            .authorized(self.client.patch(api_url(
                &self.base_url,
                &format!("/artifact-uploads/{upload_id}"),
            )?))
            .header(
                "content-range",
                format!("bytes {offset}-{end}/{total_size}"),
            )
            .body(chunk.to_vec())
            .send()
            .await
            .map_err(|_| RemoteError::Transport)?;
        checked_response(response)?
            .json::<Value>()
            .await
            .map_err(|_| RemoteError::InvalidResponse)
    }

    pub async fn complete_artifact_upload(&self, upload_id: Uuid) -> Result<Value, RemoteError> {
        let response = self
            .authorized(self.client.post(api_url(
                &self.base_url,
                &format!("/artifact-uploads/{upload_id}/complete"),
            )?))
            .send()
            .await
            .map_err(|_| RemoteError::Transport)?;
        checked_response(response)?
            .json::<Value>()
            .await
            .map_err(|_| RemoteError::InvalidResponse)
    }

    pub async fn abort_artifact_upload(&self, upload_id: Uuid) -> Result<(), RemoteError> {
        let response = self
            .authorized(self.client.delete(api_url(
                &self.base_url,
                &format!("/artifact-uploads/{upload_id}"),
            )?))
            .send()
            .await
            .map_err(|_| RemoteError::Transport)?;
        checked_response(response)?;
        Ok(())
    }

    pub async fn upload_artifact_resumable(
        &self,
        project_id: Uuid,
        task_id: Option<Uuid>,
        kind: &str,
        mime_type: Option<&str>,
        content: &[u8],
        chunk_size: usize,
    ) -> Result<Value, RemoteError> {
        if chunk_size == 0 {
            return Err(RemoteError::InvalidChunkSize);
        }
        if content.len() > MAX_ARTIFACT_BYTES {
            return Err(RemoteError::ArtifactTooLarge);
        }
        let sha256 = sha256_hex(content);
        let session = self
            .create_artifact_upload(
                project_id,
                task_id,
                kind,
                mime_type,
                content.len() as u64,
                Some(&sha256),
            )
            .await?;
        let upload_id = session["upload_id"]
            .as_str()
            .ok_or(RemoteError::InvalidResponse)?
            .parse::<Uuid>()
            .map_err(|_| RemoteError::InvalidResponse)?;
        self.resume_artifact_upload(upload_id, content, chunk_size)
            .await
    }

    pub async fn resume_artifact_upload(
        &self,
        upload_id: Uuid,
        content: &[u8],
        chunk_size: usize,
    ) -> Result<Value, RemoteError> {
        if chunk_size == 0 {
            return Err(RemoteError::InvalidChunkSize);
        }
        if content.len() > MAX_ARTIFACT_BYTES {
            return Err(RemoteError::ArtifactTooLarge);
        }
        let status = self.artifact_upload_status(upload_id).await?;
        let total = status["size_bytes"]
            .as_u64()
            .ok_or(RemoteError::InvalidResponse)?;
        let mut offset = status["received_bytes"]
            .as_u64()
            .ok_or(RemoteError::InvalidResponse)?;
        if total != content.len() as u64 || offset > total {
            return Err(RemoteError::InvalidResponse);
        }
        while offset < total {
            let end = (offset as usize + chunk_size).min(content.len());
            self.upload_artifact_chunk(upload_id, offset, total, &content[offset as usize..end])
                .await?;
            offset = end as u64;
        }
        self.complete_artifact_upload(upload_id).await
    }

    pub async fn upload_artifact_resumable_reader<R>(
        &self,
        project_id: Uuid,
        options: ArtifactUploadOptions<'_>,
        reader: R,
        chunk_size: usize,
    ) -> Result<Value, RemoteError>
    where
        R: AsyncRead + AsyncSeek + Unpin,
    {
        if chunk_size == 0 {
            return Err(RemoteError::InvalidChunkSize);
        }
        if options.size_bytes > MAX_ARTIFACT_BYTES as u64 {
            return Err(RemoteError::ArtifactTooLarge);
        }
        let session = self
            .create_artifact_upload(
                project_id,
                options.task_id,
                options.kind,
                options.mime_type,
                options.size_bytes,
                options.sha256,
            )
            .await?;
        let upload_id = session["upload_id"]
            .as_str()
            .ok_or(RemoteError::InvalidResponse)?
            .parse::<Uuid>()
            .map_err(|_| RemoteError::InvalidResponse)?;
        self.resume_artifact_upload_reader(upload_id, reader, chunk_size)
            .await
    }

    pub async fn resume_artifact_upload_reader<R>(
        &self,
        upload_id: Uuid,
        mut reader: R,
        chunk_size: usize,
    ) -> Result<Value, RemoteError>
    where
        R: AsyncRead + AsyncSeek + Unpin,
    {
        if chunk_size == 0 {
            return Err(RemoteError::InvalidChunkSize);
        }
        let status = self.artifact_upload_status(upload_id).await?;
        let total = status["size_bytes"]
            .as_u64()
            .ok_or(RemoteError::InvalidResponse)?;
        let mut offset = status["received_bytes"]
            .as_u64()
            .ok_or(RemoteError::InvalidResponse)?;
        if offset > total || total > MAX_ARTIFACT_BYTES as u64 {
            return Err(RemoteError::InvalidResponse);
        }
        reader
            .seek(SeekFrom::Start(offset))
            .await
            .map_err(|_| RemoteError::Transport)?;
        let mut buffer = vec![0_u8; chunk_size.min(MAX_ARTIFACT_BYTES)];
        while offset < total {
            let remaining = (total - offset) as usize;
            let limit = remaining.min(buffer.len());
            let read = reader
                .read(&mut buffer[..limit])
                .await
                .map_err(|_| RemoteError::Transport)?;
            if read == 0 {
                return Err(RemoteError::Transport);
            }
            self.upload_artifact_chunk(upload_id, offset, total, &buffer[..read])
                .await?;
            offset += read as u64;
        }
        self.complete_artifact_upload(upload_id).await
    }

    pub async fn download_artifact(&self, artifact_id: Uuid) -> Result<Vec<u8>, RemoteError> {
        let response = self
            .authorized(self.client.get(api_url(
                &self.base_url,
                &format!("/artifacts/{artifact_id}"),
            )?))
            .send()
            .await
            .map_err(|_| RemoteError::Transport)?;
        checked_response(response)?
            .bytes()
            .await
            .map(|bytes| bytes.to_vec())
            .map_err(|_| RemoteError::Transport)
    }

    pub async fn delete_artifact(&self, artifact_id: Uuid) -> Result<(), RemoteError> {
        let response = self
            .authorized(self.client.delete(api_url(
                &self.base_url,
                &format!("/artifacts/{artifact_id}"),
            )?))
            .send()
            .await
            .map_err(|_| RemoteError::Transport)?;
        checked_response(response)?;
        Ok(())
    }

    pub async fn import_artifact(
        &self,
        artifact_id: Uuid,
        relative_path: &str,
        overwrite: bool,
    ) -> Result<Value, RemoteError> {
        validate_relative_path(relative_path)?;
        if relative_path.is_empty() {
            return Err(RemoteError::UnsafeUrl);
        }
        let response = self
            .authorized(self.client.post(api_url(
                &self.base_url,
                &format!("/artifacts/{artifact_id}/import"),
            )?))
            .json(&ArtifactImportRequest {
                relative_path,
                overwrite,
            })
            .send()
            .await
            .map_err(|_| RemoteError::Transport)?;
        checked_response(response)?
            .json::<Value>()
            .await
            .map_err(|_| RemoteError::InvalidResponse)
    }

    pub async fn list_messages(
        &self,
        project_id: Uuid,
        task_id: Option<Uuid>,
    ) -> Result<Value, RemoteError> {
        let mut url = api_url(&self.base_url, &format!("/projects/{project_id}/messages"))?;
        if let Some(task_id) = task_id {
            url.query_pairs_mut()
                .append_pair("task_id", &task_id.to_string());
        }
        let response = self
            .authorized(self.client.get(url))
            .send()
            .await
            .map_err(|_| RemoteError::Transport)?;
        checked_response(response)?
            .json::<Value>()
            .await
            .map_err(|_| RemoteError::InvalidResponse)
    }

    pub async fn send_message(
        &self,
        project_id: Uuid,
        task_id: Option<Uuid>,
        sender_bot_id: Option<Uuid>,
        recipient_bot_id: Option<Uuid>,
        body: impl Into<String>,
    ) -> Result<Value, RemoteError> {
        let response = self
            .authorized(self.client.post(api_url(
                &self.base_url,
                &format!("/projects/{project_id}/messages"),
            )?))
            .json(&CreateMessageRequest {
                task_id,
                sender_bot_id,
                recipient_bot_id,
                body: body.into(),
            })
            .send()
            .await
            .map_err(|_| RemoteError::Transport)?;
        checked_response(response)?
            .json::<Value>()
            .await
            .map_err(|_| RemoteError::InvalidResponse)
    }

    pub async fn list_run_messages(&self, run_id: Uuid) -> Result<Value, RemoteError> {
        let response = self
            .authorized(self.client.get(api_url(
                &self.base_url,
                &format!("/runs/{run_id}/messages"),
            )?))
            .send()
            .await
            .map_err(|_| RemoteError::Transport)?;
        checked_response(response)?
            .json::<Value>()
            .await
            .map_err(|_| RemoteError::InvalidResponse)
    }

    pub async fn list_run_messages_page(
        &self,
        run_id: Uuid,
        before: Option<Uuid>,
        query: Option<&str>,
        limit: Option<usize>,
    ) -> Result<Value, RemoteError> {
        let mut url = api_url(&self.base_url, &format!("/runs/{run_id}/messages"))?;
        if let Some(before) = before {
            url.query_pairs_mut()
                .append_pair("before", &before.to_string());
        }
        if let Some(query) = query.filter(|query| !query.trim().is_empty()) {
            url.query_pairs_mut().append_pair("q", query);
        }
        if let Some(limit) = limit {
            url.query_pairs_mut()
                .append_pair("limit", &limit.to_string());
        }
        let response = self
            .authorized(self.client.get(url))
            .send()
            .await
            .map_err(|_| RemoteError::Transport)?;
        checked_response(response)?
            .json::<Value>()
            .await
            .map_err(|_| RemoteError::InvalidResponse)
    }

    pub async fn send_run_message(
        &self,
        run_id: Uuid,
        body: impl Into<String>,
    ) -> Result<Value, RemoteError> {
        let response = self
            .authorized(self.client.post(api_url(
                &self.base_url,
                &format!("/runs/{run_id}/messages"),
            )?))
            .json(&CreateRunMessageRequest {
                protocol: PROTOCOL_VERSION,
                body: body.into(),
            })
            .send()
            .await
            .map_err(|_| RemoteError::Transport)?;
        checked_response(response)?
            .json::<Value>()
            .await
            .map_err(|_| RemoteError::InvalidResponse)
    }

    pub async fn mark_run_messages_read(
        &self,
        run_id: Uuid,
        message_id: Option<Uuid>,
    ) -> Result<Value, RemoteError> {
        let response = self
            .authorized(
                self.client
                    .post(api_url(&self.base_url, &format!("/runs/{run_id}/read"))?),
            )
            .json(&serde_json::json!({ "message_id": message_id }))
            .send()
            .await
            .map_err(|_| RemoteError::Transport)?;
        checked_response(response)?
            .json::<Value>()
            .await
            .map_err(|_| RemoteError::InvalidResponse)
    }

    pub async fn events(&self, after: i64) -> Result<RemoteWebSocket, RemoteError> {
        validate_after(after)?;
        let mut url = websocket_url(&self.base_url, "/events/ws")?;
        url.query_pairs_mut()
            .append_pair("after", &after.to_string());
        self.websocket(url).await
    }

    pub async fn terminal(&self, run_id: Uuid) -> Result<RemoteWebSocket, RemoteError> {
        let url = websocket_url(&self.base_url, &format!("/runs/{run_id}/terminal"))?;
        self.websocket(url).await
    }

    fn authorized(&self, builder: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        builder.bearer_auth(&self.refresh_token)
    }

    async fn websocket(&self, url: Url) -> Result<RemoteWebSocket, RemoteError> {
        let request = Request::builder()
            .method("GET")
            .uri(url.as_str())
            .header("Authorization", format!("Bearer {}", self.refresh_token))
            .body(())
            .map_err(|_| RemoteError::WebSocket)?;
        let (stream, response) = connect_async(request)
            .await
            .map_err(|_| RemoteError::WebSocket)?;
        if response.status() != StatusCode::SWITCHING_PROTOCOLS {
            return Err(RemoteError::HttpStatus(response.status()));
        }
        Ok(stream)
    }
}

fn validate_event_replay_page(page: &EventReplayPage, after: i64) -> Result<(), RemoteError> {
    if page.oldest_event_seq < 0
        || page.last_event_seq < 0
        || page.oldest_event_seq > page.last_event_seq
    {
        return Err(RemoteError::InvalidResponse);
    }
    if page.snapshot_required {
        if !page.events.is_empty() {
            return Err(RemoteError::InvalidResponse);
        }
        return Ok(());
    }

    let mut previous = None;
    for event in &page.events {
        let sequence = event
            .get("sequence")
            .and_then(Value::as_i64)
            .ok_or(RemoteError::InvalidResponse)?;
        if sequence < 0
            || sequence > page.last_event_seq
            || (page.oldest_event_seq > 0 && sequence < page.oldest_event_seq)
        {
            return Err(RemoteError::InvalidResponse);
        }
        if previous.is_some_and(|previous| sequence < previous) {
            return Err(RemoteError::InvalidResponse);
        }
        previous = Some(sequence);
    }
    if page.events.is_empty() && after < page.last_event_seq {
        return Err(RemoteError::InvalidResponse);
    }
    Ok(())
}

fn merge_event_page(
    events: &mut Vec<Value>,
    seen: &mut HashSet<i64>,
    cursor: &mut i64,
    incoming: &[Value],
) -> Result<(), RemoteError> {
    let mut previous = None;
    for event in incoming {
        let sequence = event
            .get("sequence")
            .and_then(Value::as_i64)
            .ok_or(RemoteError::InvalidResponse)?;
        if sequence < 0 {
            return Err(RemoteError::InvalidResponse);
        }
        if previous.is_some_and(|previous| sequence < previous) {
            return Err(RemoteError::InvalidResponse);
        }
        previous = Some(sequence);

        // A sequence at or below the caller's cursor was already consumed.
        // Silently dropping it makes a retried page idempotent while the
        // ordering check above still rejects a genuinely out-of-order page.
        if sequence <= *cursor || !seen.insert(sequence) {
            continue;
        }
        if sequence != (*cursor).saturating_add(1) {
            return Err(RemoteError::InvalidResponse);
        }
        events.push(event.clone());
        *cursor = sequence;
    }
    Ok(())
}

fn typed_response<T: DeserializeOwned>(value: Value) -> Result<T, RemoteError> {
    serde_json::from_value(value).map_err(|_| RemoteError::InvalidResponse)
}

fn validate_memory_proposal_source(
    source_start: Option<i64>,
    source_end: Option<i64>,
) -> Result<(), RemoteError> {
    if source_start.is_some_and(|value| value < 0)
        || source_end.is_some_and(|value| value < 0)
        || matches!((source_start, source_end), (Some(start), Some(end)) if end < start)
    {
        return Err(RemoteError::InvalidMemoryProposalSourceRange);
    }
    Ok(())
}

fn validate_memory_proposal_create_request(
    request: &MemoryProposalCreateRequest,
) -> Result<(), RemoteError> {
    if request.protocol != PROTOCOL_VERSION {
        return Err(RemoteError::ProtocolMismatch);
    }
    validate_memory_proposal_source(request.source_start, request.source_end)
}

fn validate_memory_proposal_dto(proposal: &MemoryProposalDto) -> Result<(), RemoteError> {
    if proposal.version < 1 {
        return Err(RemoteError::InvalidResponse);
    }
    validate_memory_proposal_source(proposal.source_start, proposal.source_end)
}

fn validate_memory_proposal_response(
    response: MemoryProposalResponseDto,
) -> Result<MemoryProposalResponseDto, RemoteError> {
    if response.protocol != PROTOCOL_VERSION {
        return Err(RemoteError::ProtocolMismatch);
    }
    validate_memory_proposal_dto(&response.proposal)?;
    Ok(response)
}

fn typed_memory_proposal_response(value: Value) -> Result<MemoryProposalResponseDto, RemoteError> {
    let response: MemoryProposalResponseDto =
        serde_json::from_value(value).map_err(|_| RemoteError::InvalidResponse)?;
    validate_memory_proposal_response(response)
}

fn validate_memory_proposal_response_scope(
    response: &MemoryProposalResponseDto,
    expected_project_id: Uuid,
    expected_request_id: Uuid,
) -> Result<(), RemoteError> {
    if response.proposal.project_id != expected_project_id
        || response.request_id != expected_request_id
    {
        return Err(RemoteError::InvalidResponse);
    }
    Ok(())
}

fn typed_memory_proposal_transition_response(
    value: Value,
    expected_request_id: Uuid,
) -> Result<MemoryProposalResponseDto, RemoteError> {
    let response = typed_memory_proposal_response(value)?;
    if response.request_id != expected_request_id {
        return Err(RemoteError::InvalidResponse);
    }
    Ok(response)
}

fn validate_memory_proposal_list_response(
    response: MemoryProposalListResponseDto,
    expected_project_id: Uuid,
) -> Result<MemoryProposalListResponseDto, RemoteError> {
    if response.protocol != PROTOCOL_VERSION || response.project_id != expected_project_id {
        return Err(RemoteError::InvalidResponse);
    }
    for proposal in &response.proposals {
        if proposal.project_id != expected_project_id {
            return Err(RemoteError::InvalidResponse);
        }
        validate_memory_proposal_dto(proposal)?;
    }
    Ok(response)
}
