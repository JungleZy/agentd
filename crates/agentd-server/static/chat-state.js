(function initializeChatState(root, factory) {
  const api = factory();
  if (typeof module !== 'undefined' && module.exports) module.exports = api;
  else root.AgentdChatState = api;
})(typeof globalThis === 'undefined' ? this : globalThis, () => {
  const DEFAULT_LIMIT = 50;
  const MAX_LIMIT = 100;
  const ADAPTER_DEFINITIONS = Object.freeze([
    { kind: 'codex', displayName: 'Codex' },
    { kind: 'claude', displayName: 'Claude Code' },
    { kind: 'open_code', displayName: 'OpenCode' },
    { kind: 'agy', displayName: 'Agy' },
    { kind: 'custom', displayName: 'Custom' },
  ]);
  const MERGE_POLICY_LABELS = Object.freeze({
    manual: '手动',
    auto_after_tests: '测试通过后自动',
    auto_after_review: '审阅通过后自动',
    coordinator_decides: 'Coordinator 决定',
  });
  const MERGE_DECISION_LABELS = Object.freeze({
    approve: '批准',
    wait_for_manual_approval: '等待手动批准',
    wait_for_tests: '等待测试通过',
    wait_for_review: '等待审阅批准',
    wait_for_coordinator: '等待 Coordinator 决定',
  });
  const ADAPTER_STATUS_LABELS = Object.freeze({
    available: '可用',
    available_unverified: '可用，未验证版本',
    not_found: '未找到命令',
    not_executable: '不可执行',
    missing_command_override: '缺少命令覆盖',
    invalid_command: '命令无效',
  });

  function formatMergePolicy(policy) {
    const value = String(policy || '').trim().toLowerCase();
    return MERGE_POLICY_LABELS[value] || (value ? `未知策略（${value}）` : '未选择策略');
  }

  function formatMergeDecision(decision) {
    if (decision && typeof decision === 'object' && decision.deny) {
      const reason = String(decision.deny.reason || '').trim();
      return reason ? `拒绝：${reason}` : '拒绝';
    }
    const value = String(decision || '').trim().toLowerCase();
    return MERGE_DECISION_LABELS[value] || (value ? `未知决策（${value}）` : '未评估');
  }

  function formatMergeEvaluation(response) {
    const effectivePolicy = String(response?.effective_policy || '').trim().toLowerCase();
    const decision = response?.decision;
    return {
      effectivePolicy,
      effectivePolicyLabel: formatMergePolicy(effectivePolicy),
      decision,
      decisionLabel: formatMergeDecision(decision),
      applied: Boolean(response?.applied),
    };
  }

  function formatProjectToolsSummary(response) {
    const tools = Array.isArray(response?.tools) ? response.tools : Array.isArray(response) ? response : [];
    const highPrivilege = tools.filter((tool) => Boolean(tool?.high_privilege)).length;
    const scopes = [...new Set(tools.flatMap((tool) => Array.isArray(tool?.required_scopes) ? tool.required_scopes : []))].sort();
    const scopeSummary = scopes.length ? ` · scope ${scopes.join(', ')}` : '';
    return `工具 ${tools.length} 个 · 高权限 ${highPrivilege} 个${scopeSummary}`;
  }

  // Short alias for callers that render a compact Tools & Scope summary.
  const formatToolsSummary = formatProjectToolsSummary;

  function clampLimit(value) {
    const number = Number(value);
    return Number.isFinite(number) ? Math.max(1, Math.min(MAX_LIMIT, Math.floor(number))) : DEFAULT_LIMIT;
  }

  function buildMessageQuery({ before = null, search = '', limit = DEFAULT_LIMIT } = {}) {
    const params = new URLSearchParams({ limit: String(clampLimit(limit)) });
    if (before) params.set('before', before);
    const query = String(search || '').trim();
    if (query) params.set('q', query);
    return params.toString();
  }

  function applyMessagePage(previous, response, reset = true) {
    const messages = Array.isArray(response?.messages) ? response.messages : [];
    const known = new Set(reset ? [] : (previous?.messageIds || []));
    const messageIds = [...known];
    for (const message of messages) {
      if (message?.id && !known.has(message.id)) {
        known.add(message.id);
        messageIds.push(message.id);
      }
    }
    return {
      messageIds,
      cursor: response?.next_cursor || null,
      hasMore: Boolean(response?.next_cursor),
      unreadCount: Math.max(0, Number(response?.unread_count || 0)),
    };
  }

  function unreadLabel(count) {
    const value = Math.max(0, Number(count || 0));
    return value > 0 ? `未读 ${value}` : '';
  }

  function preserveScrollAfterPrepend(oldHeight, oldTop, newHeight) {
    return Math.max(0, Number(newHeight || 0) - Number(oldHeight || 0) + Number(oldTop || 0));
  }

  function adapterStatusLabel(status) {
    const value = String(status || '').trim().toLowerCase();
    return ADAPTER_STATUS_LABELS[value] || (value ? `未知状态（${value}）` : '未探测');
  }

  function normalizeAdapterStatus(status) {
    const value = String(status || '').trim().toLowerCase();
    return ADAPTER_STATUS_LABELS[value] ? value : 'not_found';
  }

  function formatAdapterReport(definition, report) {
    const capabilities = report && typeof report.capabilities === 'object' && report.capabilities
      ? report.capabilities
      : {};
    const status = normalizeAdapterStatus(report?.status);
    const diagnostic = String(report?.diagnostic || capabilities.install_hint || '').trim();
    return {
      kind: definition.kind,
      displayName: report?.display_name || definition.displayName,
      status,
      statusLabel: adapterStatusLabel(status),
      requestedProgram: report?.requested_program || capabilities.default_program || '',
      resolvedPath: report?.resolved_path || '',
      version: report?.version || null,
      versionLabel: report?.version || '未探测版本',
      supportsPty: Boolean(capabilities.supports_pty),
      supportsCliPrompt: Boolean(capabilities.supports_cli_prompt),
      supportsStdinPrompt: Boolean(capabilities.supports_stdin_prompt),
      supportsResize: Boolean(capabilities.supports_resize),
      diagnostic,
      installHint: String(capabilities.install_hint || '').trim(),
      capabilities,
      missingReport: !report,
    };
  }

  function formatAdapterProbe(response) {
    const reports = Array.isArray(response?.agents) ? response.agents : [];
    const byKind = new Map(reports.filter((report) => report?.kind).map((report) => [report.kind, report]));
    return ADAPTER_DEFINITIONS.map((definition) => formatAdapterReport(definition, byKind.get(definition.kind)));
  }

  function nonNegativeInteger(value) {
    const number = Number(value);
    return Number.isFinite(number) ? Math.max(0, Math.floor(number)) : 0;
  }

  function worktreeDiffTotals(diff) {
    const files = Array.isArray(diff?.files) ? diff.files : [];
    return files.reduce((totals, file) => ({
      fileCount: totals.fileCount + 1,
      insertions: totals.insertions + nonNegativeInteger(file?.insertions),
      deletions: totals.deletions + nonNegativeInteger(file?.deletions),
    }), { fileCount: 0, insertions: 0, deletions: 0 });
  }

  function formatWorktreeDiffFileStats(file) {
    return `+${nonNegativeInteger(file?.insertions)} / -${nonNegativeInteger(file?.deletions)}`;
  }

  function formatWorktreeDiffSummary(diff) {
    const totals = worktreeDiffTotals(diff);
    const branch = String(diff?.branch || '未知分支');
    const dirty = diff?.dirty ? '有未提交修改' : '干净';
    return `${branch} · ${dirty} · ${totals.fileCount} 个文件 · +${totals.insertions} / -${totals.deletions}`;
  }

  function formatWorktreeDiffTruncation(diff) {
    if (!diff?.truncated) return '';
    return `已截断，已展示 ${nonNegativeInteger(diff.bytes)} / ${nonNegativeInteger(diff.max_bytes)} 字节。`;
  }

  function clearWorktreeDiffState(previous = {}) {
    return {
      ...previous,
      diffHostId: null,
      diffProjectId: null,
      diffWorktreeId: null,
      diffData: null,
      diffLoading: false,
      diffError: '',
      diffRequest: nonNegativeInteger(previous.diffRequest) + 1,
    };
  }

  function clearBotMemoryState(previous = {}) {
    return {
      ...previous,
      botMemoryHostId: null,
      botMemoryProjectId: null,
      selectedBotId: null,
      botMemoryPanelOpen: false,
      botMemoryLoading: false,
      botMemoryError: '',
      botMemoryConflict: false,
      botMemoryRequest: nonNegativeInteger(previous.botMemoryRequest) + 1,
      botSoulMarkdown: '',
      botSoulVersion: null,
      botMemoryMarkdown: '',
      botMemoryVersion: null,
      botMemoryNotes: [],
      botMemoryNotesLoading: false,
      botMemoryNotesError: '',
      botMemorySearch: '',
      botMemorySearchHits: [],
      botMemorySearchLoading: false,
      botMemorySearchError: '',
      botMemorySearchRequest: nonNegativeInteger(previous.botMemorySearchRequest) + 1,
      botMemoryNoteTopic: '',
      botMemoryNoteContent: '',
      botMemoryNoteVersion: null,
      botMemoryNoteExists: false,
      botMemoryNoteLoading: false,
      botMemoryNoteError: '',
      botMemoryNoteRequest: nonNegativeInteger(previous.botMemoryNoteRequest) + 1,
    };
  }

  function formatBotMemorySearchHit(hit = {}) {
    const source = hit?.source;
    const noteTopic = source?.note?.topic || source?.Note?.topic || '';
    const sourceLabel = noteTopic ? `笔记 · ${String(noteTopic)}` : '主记忆';
    const lineNumber = nonNegativeInteger(hit?.line_number ?? hit?.lineNumber);
    const snippet = String(hit?.snippet || '');
    return {
      source: noteTopic ? 'note' : 'main_memory',
      topic: noteTopic ? String(noteTopic) : '',
      sourceLabel,
      lineNumber,
      snippet,
      label: `${sourceLabel} · 第 ${lineNumber} 行`,
    };
  }

  function formatBotMemorySearchResults(response) {
    const hits = Array.isArray(response?.hits) ? response.hits : Array.isArray(response) ? response : [];
    return hits.map(formatBotMemorySearchHit);
  }

  function formatBotMemoryNoteSummary(note = {}) {
    const content = String(note?.content || '');
    const preview = content.split(/\r?\n/).map((line) => line.trim()).find(Boolean) || '空笔记';
    return {
      topic: String(note?.topic || ''),
      preview: preview.slice(0, 160),
      summary: preview.slice(0, 160),
      version: Number.isFinite(Number(note?.version)) ? Number(note.version) : 0,
      sizeBytes: nonNegativeInteger(note?.size_bytes ?? note?.sizeBytes),
    };
  }

  function formatBotMemoryNotesSummary(response) {
    const notes = Array.isArray(response?.notes) ? response.notes : Array.isArray(response) ? response : [];
    return notes.map(formatBotMemoryNoteSummary);
  }

  function clearHostScopedState(previous = {}, hostId = null) {
    return {
      ...clearBotMemoryState(clearWorktreeDiffState(previous)),
      activeHostId: hostId || previous.activeHostId || null,
      activeProjectId: null,
      data: null,
      hello: null,
      adapterProbe: null,
      adapterProbeHostId: null,
      eventCursor: 0,
      eventHostId: null,
      chatRunId: null,
      chatMessageIds: new Set(),
      chatSourceSequences: new Set(),
      chatHistoryCursor: null,
      chatHistoryHasMore: false,
      chatUnreadCount: 0,
      launchWarnings: [],
      launchWarningRunId: null,
      filesPath: '',
      filesProjectId: null,
      filesEntries: [],
      activeFilePath: null,
      activeFileHash: null,
      selectedFilePaths: new Set(),
      projectTools: [],
      toolsProjectId: null,
      toolsHostId: null,
      toolsLoading: false,
      toolsError: '',
      toolsRequest: nonNegativeInteger(previous.toolsRequest) + 1,
      mergeEvaluations: {},
      mergeEvaluationLoading: {},
      mergePolicySelections: {},
      mergeEvaluationRequest: nonNegativeInteger(previous.mergeEvaluationRequest) + 1,
    };
  }

  function extractLaunchWarnings(response) {
    const value = response?.launch_warnings ?? response?.run?.launch_warnings;
    const warnings = Array.isArray(value) ? value : value ? [value] : [];
    return warnings
      .map((warning) => (typeof warning === 'string' ? warning : warning?.message || warning?.detail || ''))
      .map((warning) => String(warning).trim())
      .filter(Boolean);
  }

  function formatEventReason(event) {
    const reason = String(event?.payload?.reason || '').trim();
    if (!reason) return '';
    return reason === 'host_restarted'
      ? 'Host 重启恢复（reason: host_restarted）'
      : `reason: ${reason}`;
  }

  return {
    DEFAULT_LIMIT,
    MAX_LIMIT,
    MERGE_POLICY_LABELS,
    MERGE_DECISION_LABELS,
    ADAPTER_DEFINITIONS,
    ADAPTER_STATUS_LABELS,
    buildMessageQuery,
    applyMessagePage,
    unreadLabel,
    preserveScrollAfterPrepend,
    adapterStatusLabel,
    formatMergePolicy,
    formatMergeDecision,
    formatMergeEvaluation,
    formatProjectToolsSummary,
    formatToolsSummary,
    formatAdapterProbe,
    worktreeDiffTotals,
    formatWorktreeDiffFileStats,
    formatWorktreeDiffSummary,
    formatWorktreeDiffTruncation,
    // Short aliases keep the pure formatting helpers convenient for callers.
    formatDiffFileStats: formatWorktreeDiffFileStats,
    formatDiffSummary: formatWorktreeDiffSummary,
    formatDiffTruncation: formatWorktreeDiffTruncation,
    clearWorktreeDiffState,
    clearBotMemoryState,
    clearHostScopedState,
    formatBotMemorySearchHit,
    formatBotMemorySearchResults,
    formatBotMemoryNoteSummary,
    formatBotMemoryNotesSummary,
    extractLaunchWarnings,
    formatEventReason,
  };
});
