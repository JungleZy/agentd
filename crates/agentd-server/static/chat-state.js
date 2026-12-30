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
  const ADAPTER_STATUS_LABELS = Object.freeze({
    available: '可用',
    available_unverified: '可用，未验证版本',
    not_found: '未找到命令',
    not_executable: '不可执行',
    missing_command_override: '缺少命令覆盖',
    invalid_command: '命令无效',
  });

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

  function clearHostScopedState(previous = {}, hostId = null) {
    return {
      ...clearWorktreeDiffState(previous),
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
    ADAPTER_DEFINITIONS,
    ADAPTER_STATUS_LABELS,
    buildMessageQuery,
    applyMessagePage,
    unreadLabel,
    preserveScrollAfterPrepend,
    adapterStatusLabel,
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
    clearHostScopedState,
    extractLaunchWarnings,
    formatEventReason,
  };
});
