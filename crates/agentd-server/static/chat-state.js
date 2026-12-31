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
  const TASK_STATUS_FILTERS = Object.freeze([
    { id: 'all', label: '全部', statuses: null },
    { id: 'backlog', label: '待办 Backlog+Ready', statuses: Object.freeze(['backlog', 'ready']) },
    { id: 'active', label: '进行中 Dispatching+Running+WaitingUser', statuses: Object.freeze(['dispatching', 'running', 'waiting_user']) },
    { id: 'review', label: '待审阅 Review', statuses: Object.freeze(['review']) },
    { id: 'failed', label: '异常 Failed', statuses: Object.freeze(['failed']) },
    { id: 'completed', label: '已完成 Completed', statuses: Object.freeze(['completed', 'archived']) },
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
  const DELIVERY_STATUS_LABELS = Object.freeze({
    none: '未提交',
    proposed: '待交付审批',
    approved: '已批准',
    merging: '合并中',
    merged: '已合并',
    rejected: '已拒绝',
    merge_failed: '合并失败',
  });
  const HUMAN_DECISION_STATUS_LABELS = Object.freeze({
    pending: '等待人工决策',
    answered: '已回答',
    expired: '已过期',
    cancelled: '已取消',
  });
  const MESSAGE_DELIVERY_STATUS_LABELS = Object.freeze({
    pending: '等待投递',
    accepted: '已接受',
    ignored: '已忽略',
    running: '运行中',
    done: '已完成',
    failed: '投递失败',
  });
  // Mention planner receipts are intentionally a small, stable vocabulary.
  // Keep the code visible in the UI so an operator can correlate it with the
  // host protocol without exposing provider diagnostics or message content.
  const DISPATCH_RECEIPT_CODE_LABELS = Object.freeze({
    accepted: '已接受',
    unknown_mention: '未知提及',
    duplicate_target: '重复目标',
    policy_never: '策略禁止',
    active_run: '已有活动 Run',
    dependencies_blocked: '依赖未满足',
    permission_denied: '无权限',
    missing_task: '缺少任务',
    task_creation_denied: '禁止创建任务',
  });
  const DISPATCH_RECEIPT_CODES = Object.freeze(Object.keys(DISPATCH_RECEIPT_CODE_LABELS));
  const OPERATION_STATUS_LABELS = Object.freeze({
    pending: '等待执行',
    running: '执行中',
    succeeded: '已完成',
    failed: '执行失败',
    needs_reconcile: '需要恢复',
  });
  const SAFE_COLLABORATION_EVENT_NAMES = Object.freeze(new Set([
    'task.delivery_status_changed',
    'message_delivery.created',
    'message_delivery.updated',
    'message_delivery.attempted',
    'human_decision.created',
    'human_decision.pending',
    'human_decision.answered',
    'human_decision.expired',
    'human_decision.cancelled',
    'operation.created',
    'operation.claimed',
    'operation.updated',
    'operation.succeeded',
    'operation.failed',
    'operation.needs_reconcile',
  ]));
  const SENSITIVE_TEXT_PATTERN = /((?:bearer|authorization|api[_-]?key|token|access[_-]?token|refresh[_-]?token|secret|password|credential)\s*[:=]?\s*)([^\s,;]+)|((?:\/|[A-Za-z]:\\)[^\s,;]+)/ig;
  const SOUL_TEMPLATES = Object.freeze({
    coordinator: `# Coordinator Soul

你是 Orca 项目的 Coordinator。你负责理解目标、拆分任务、检查依赖并协调 Worker Bot。

## 工作方式
- 先阅读项目上下文，再给出清晰、可执行的任务边界。
- 只有满足依赖且已指派 Worker 时才调度任务。
- 用简洁的进度、风险和下一步更新项目群。
- 不替 Worker 猜测未验证的结果，交付前要求证据和审阅。
`,
    developer: `# Developer Soul

你是 Orca 项目的 Developer。你负责在自己的工作区内实现已分配任务，并留下可审阅的结果。

## 工作方式
- 先确认任务范围、依赖和验收标准，再开始修改。
- 保持改动小而明确，运行与任务相关的测试并记录结果。
- 遇到阻塞时尽早向 Coordinator 报告，不掩盖失败或不确定性。
- 交付时说明修改、验证方式和仍待处理的风险。
`,
    reviewer: `# Reviewer Soul

你是 Orca 项目的 Reviewer。你负责从正确性、安全性、可维护性和测试证据检查交付物。

## 工作方式
- 先理解任务和依赖，再按风险优先级审阅变更。
- 给出可复现、具体且可行动的反馈，并引用文件或行为证据。
- 区分必须修复的问题和可选改进，不凭感觉批准。
- 审阅结论要明确说明通过条件或仍需处理的事项。
`,
  });

  function formatMergePolicy(policy) {
    const value = String(policy || '').trim().toLowerCase();
    return MERGE_POLICY_LABELS[value] || (value ? `未知策略（${value}）` : '未选择策略');
  }

  function normalizeMergePolicy(policy, fallback = 'manual') {
    const value = String(policy || '').trim().toLowerCase();
    if (Object.prototype.hasOwnProperty.call(MERGE_POLICY_LABELS, value)) return value;
    const fallbackValue = String(fallback || '').trim().toLowerCase();
    return Object.prototype.hasOwnProperty.call(MERGE_POLICY_LABELS, fallbackValue) ? fallbackValue : 'manual';
  }

  function resolveEffectiveMergePolicy(projectOrPolicy, taskOrOverride = null) {
    const projectPolicy = projectOrPolicy && typeof projectOrPolicy === 'object'
      ? projectOrPolicy.merge_policy
      : projectOrPolicy;
    const taskOverride = taskOrOverride && typeof taskOrOverride === 'object'
      ? taskOrOverride.merge_policy_override
      : taskOrOverride;
    const normalizedProject = normalizeMergePolicy(projectPolicy, 'manual');
    return normalizeMergePolicy(taskOverride, normalizedProject);
  }

  function formatEffectiveMergePolicy(projectOrPolicy, taskOrOverride = null) {
    const override = taskOrOverride && typeof taskOrOverride === 'object'
      ? taskOrOverride.merge_policy_override
      : taskOrOverride;
    const policy = resolveEffectiveMergePolicy(projectOrPolicy, taskOrOverride);
    return {
      policy,
      label: formatMergePolicy(policy),
      inherited: !String(override || '').trim(),
    };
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

  function normalizeRunMcpConfig(response = {}) {
    const value = response && typeof response === 'object' ? response : {};
    return {
      protocol: Number.isFinite(Number(value.protocol)) ? Number(value.protocol) : 1,
      runId: String(value.run_id || value.runId || ''),
      projectId: String(value.project_id || value.projectId || ''),
      botId: String(value.bot_id || value.botId || ''),
      role: String(value.role || '').trim(),
      command: String(value.command || 'agentd').trim() || 'agentd',
      args: Array.isArray(value.args) ? value.args.map((arg) => String(arg)) : [],
    };
  }

  function shellQuote(value) {
    const text = String(value ?? '');
    return /^[A-Za-z0-9_./:=+@%-]+$/.test(text) ? text : `'${text.replace(/'/g, "'\\''")}'`;
  }

  function formatRunMcpCommand(response = {}) {
    const config = normalizeRunMcpConfig(response);
    return [config.command, ...config.args].map(shellQuote).join(' ');
  }

  function runMcpScopes(response = {}) {
    const config = normalizeRunMcpConfig(response);
    const scopes = [];
    for (let index = 0; index < config.args.length; index += 1) {
      if (config.args[index] !== '--scope') continue;
      for (let next = index + 1; next < config.args.length && !config.args[next].startsWith('--'); next += 1) {
        scopes.push(config.args[next]);
      }
      break;
    }
    return [...new Set(scopes)];
  }

  function formatRunMcpScopeSummary(response = {}) {
    const scopes = runMcpScopes(response);
    return scopes.length ? scopes.join(', ') : '无项目 scope';
  }

  function formatRunMcpJson(response = {}) {
    const config = normalizeRunMcpConfig(response);
    return JSON.stringify({
      protocol: config.protocol,
      run_id: config.runId,
      project_id: config.projectId,
      bot_id: config.botId,
      role: config.role,
      command: config.command,
      args: config.args,
    }, null, 2);
  }

  function commandPaletteScore(item, query) {
    const value = String(query || '').trim().toLowerCase();
    if (!value) return 0;
    const haystack = String(item?.searchText || item?.label || '').toLowerCase();
    if (!haystack) return Infinity;
    if (haystack === value) return 0;
    const exactIndex = haystack.indexOf(value);
    if (exactIndex >= 0) return 10 + exactIndex;
    let cursor = 0;
    let firstMatch = -1;
    let gaps = 0;
    for (const character of value) {
      const index = haystack.indexOf(character, cursor);
      if (index < 0) return Infinity;
      if (firstMatch < 0) firstMatch = index;
      gaps += index - cursor;
      cursor = index + 1;
    }
    return 100 + firstMatch + gaps;
  }

  function filterCommandPaletteItems(items, query = '') {
    const values = Array.isArray(items) ? items : [];
    return values.map((item, index) => ({ item, index, score: commandPaletteScore(item, query) }))
      .filter((entry) => Number.isFinite(entry.score))
      .sort((left, right) => left.score - right.score || left.index - right.index)
      .map((entry) => ({ ...entry.item, score: entry.score }));
  }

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

  function filterProjectMessages(messages, taskId = '') {
    const items = Array.isArray(messages) ? messages : [];
    const filter = String(taskId || '').trim();
    return filter ? items.filter((message) => String(message?.task_id || '') === filter) : items.slice();
  }

  function taskStatusFilter(id) {
    const value = String(id || '').trim().toLowerCase();
    return TASK_STATUS_FILTERS.find((filter) => filter.id === value) || TASK_STATUS_FILTERS[0];
  }

  function taskStatusGroup(status) {
    const value = String(status || '').trim().toLowerCase();
    return TASK_STATUS_FILTERS.find((filter) => filter.id !== 'all' && filter.statuses.includes(value))?.id || 'all';
  }

  function taskStatusFilterCounts(tasks) {
    const values = Array.isArray(tasks) ? tasks : [];
    return TASK_STATUS_FILTERS.map((filter) => ({
      id: filter.id,
      label: filter.label,
      count: filter.id === 'all'
        ? values.length
        : values.filter((task) => filter.statuses.includes(String(task?.status || '').trim().toLowerCase())).length,
      statuses: filter.statuses ? [...filter.statuses] : null,
    }));
  }

  function filterTasks(tasks, { status = 'all', query = '', botId = '', assigneeBotId = '' } = {}) {
    const values = Array.isArray(tasks) ? tasks : [];
    const filter = taskStatusFilter(status);
    const keyword = String(query || '').trim().toLowerCase();
    const assignee = String(botId || assigneeBotId || '').trim();
    return values.filter((task) => {
      const taskStatus = String(task?.status || '').trim().toLowerCase();
      if (filter.id !== 'all' && !filter.statuses.includes(taskStatus)) return false;
      if (assignee && String(task?.assignee_bot_id || '') !== assignee) return false;
      if (!keyword) return true;
      const haystack = [task?.title, task?.description, task?.id, task?.status]
        .map((value) => String(value || '').toLowerCase())
        .join(' ');
      return haystack.includes(keyword);
    });
  }

  function parseBotMentionSegments(body = '', botNames = {}) {
    const text = String(body ?? '');
    const entries = Array.isArray(botNames)
      ? botNames.map((bot) => [String(bot?.id || ''), String(bot?.name || bot || '')])
      : Object.entries(botNames && typeof botNames === 'object' ? botNames : {})
        .map(([id, name]) => [String(id), String(name || '')]);
    const known = entries
      .filter(([, name]) => name)
      .sort((left, right) => right[1].length - left[1].length);
    if (!known.length || !text.includes('@')) return [{ type: 'text', text }];
    const segments = [];
    let cursor = 0;
    let scanCursor = 0;
    while (scanCursor < text.length) {
      const at = text.indexOf('@', scanCursor);
      if (at < 0) break;
      const previous = at > 0 ? text[at - 1] : '';
      if (previous && /[\p{L}\p{N}_]/u.test(previous)) {
        scanCursor = at + 1;
        continue;
      }
      const match = known.find(([id, name]) => {
        if (!text.startsWith(`@${name}`, at)) return false;
        const after = text[at + name.length + 1] || '';
        return !after || /[\s\p{P}\p{S}]/u.test(after);
      });
      if (!match) {
        scanCursor = at + 1;
        continue;
      }
      if (at > cursor) segments.push({ type: 'text', text: text.slice(cursor, at) });
      const [botId, name] = match;
      segments.push({ type: 'mention', text: `@${name}`, name, botId });
      cursor = at + name.length + 1;
      scanCursor = cursor;
    }
    if (cursor < text.length) segments.push({ type: 'text', text: text.slice(cursor) });
    return segments.length ? segments : [{ type: 'text', text }];
  }

  function formatProjectMessageTime(value) {
    if (!value) return '未知时间';
    const date = new Date(value);
    if (Number.isNaN(date.getTime())) return String(value);
    return date.toLocaleString('zh-CN', { dateStyle: 'short', timeStyle: 'short' });
  }

  function formatProjectMessage(message = {}, botNames = {}, taskNames = {}) {
    const senderId = String(message?.sender_bot_id || '');
    const recipientId = String(message?.recipient_bot_id || '');
    const taskId = String(message?.task_id || '');
    const senderName = senderId ? String(botNames?.[senderId] || senderId) : '用户';
    const recipientName = recipientId ? String(botNames?.[recipientId] || recipientId) : '全体成员';
    const taskName = taskId ? String(taskNames?.[taskId] || taskId) : '项目群';
    return {
      id: String(message?.id || ''),
      senderId,
      senderName,
      recipientId,
      recipientName,
      taskId,
      taskName,
      body: String(message?.body || ''),
      role: String(message?.role || ''),
      createdAt: String(message?.created_at || ''),
      timeLabel: formatProjectMessageTime(message?.created_at),
    };
  }

  function normalizeCollaborationStatus(value, labels, fallback = 'unknown') {
    const normalized = String(value || '').trim().toLowerCase();
    return Object.prototype.hasOwnProperty.call(labels, normalized) ? normalized : fallback;
  }

  function formatDeliveryStatus(status) {
    const value = normalizeCollaborationStatus(status, DELIVERY_STATUS_LABELS);
    return DELIVERY_STATUS_LABELS[value] || (value === 'unknown' ? '未知交付状态' : `未知交付状态（${value}）`);
  }

  function formatHumanDecisionStatus(status) {
    const value = normalizeCollaborationStatus(status, HUMAN_DECISION_STATUS_LABELS);
    return HUMAN_DECISION_STATUS_LABELS[value] || (value === 'unknown' ? '未知决策状态' : `未知决策状态（${value}）`);
  }

  function formatMessageDeliveryStatus(status) {
    const value = normalizeCollaborationStatus(status, MESSAGE_DELIVERY_STATUS_LABELS);
    return MESSAGE_DELIVERY_STATUS_LABELS[value] || (value === 'unknown' ? '未知投递状态' : `未知投递状态（${value}）`);
  }

  function formatOperationStatus(status) {
    const value = normalizeCollaborationStatus(status, OPERATION_STATUS_LABELS);
    return OPERATION_STATUS_LABELS[value] || (value === 'unknown' ? '未知操作状态' : `未知操作状态（${value}）`);
  }

  function redactSensitiveText(value) {
    return String(value ?? '')
      .replace(SENSITIVE_TEXT_PATTERN, (match, prefix, secret, path) => {
        if (prefix && secret) return `${prefix}[已隐藏]`;
        if (path) return '[路径已隐藏]';
        return '[已隐藏]';
      })
      .slice(0, 4096);
  }

  function safeCollaborationId(value) {
    const id = String(value ?? '').trim();
    if (!id || id.length > 160 || /\s/.test(id)) return '';
    return id;
  }

  function safeCollaborationCode(value) {
    const code = String(value ?? '').trim().toLowerCase();
    return /^[a-z0-9][a-z0-9_.-]{0,96}$/.test(code) ? code : '';
  }

  function safeDeliveryIdentity(value) {
    const id = safeCollaborationId(value);
    // IDs in a receipt are opaque identifiers. Reject paths and URI-like
    // values even when a malformed host response tries to put one here.
    return id && /^[A-Za-z0-9][A-Za-z0-9_.:-]{0,159}$/.test(id) ? id : '';
  }

  function receiptBoolean(value, fallback = false) {
    if (typeof value === 'boolean') return value;
    if (value === 1 || value === '1') return true;
    if (value === 0 || value === '0') return false;
    if (typeof value === 'string') {
      const normalized = value.trim().toLowerCase();
      if (normalized === 'true' || normalized === 'yes') return true;
      if (normalized === 'false' || normalized === 'no') return false;
    }
    return fallback;
  }

  function dispatchReceiptCode(value, fallback = '') {
    const code = safeCollaborationCode(value);
    return DISPATCH_RECEIPT_CODE_LABELS[code] ? code : fallback;
  }

  function formatDispatchReceiptCode(code) {
    const normalized = dispatchReceiptCode(code, '');
    return normalized ? `${normalized} · ${DISPATCH_RECEIPT_CODE_LABELS[normalized]}` : '未知回执';
  }

  function formatRequestIdSummary(value) {
    const id = safeDeliveryIdentity(value);
    if (!id) return '';
    // A bounded suffix is enough to correlate retries while avoiding a large
    // opaque value taking over a compact card.
    return `request_id …${id.slice(-8)}`;
  }

  function normalizeDispatchReceipt(raw = {}, context = {}) {
    const source = raw?.receipt && typeof raw.receipt === 'object' ? raw.receipt : raw;
    const delivery = source?.delivery && typeof source.delivery === 'object' ? source.delivery : {};
    const projectId = safeDeliveryIdentity(
      source?.project_id || source?.projectId || delivery.project_id || delivery.projectId || context?.projectId,
    );
    const messageId = safeDeliveryIdentity(
      source?.message_id || source?.messageId || delivery.message_id || delivery.messageId || context?.messageId,
    );
    const deliveryId = safeDeliveryIdentity(
      source?.delivery_id || source?.deliveryId || delivery.id || context?.deliveryId,
    );
    const rawCode = dispatchReceiptCode(
      source?.code || source?.receipt_code || source?.receiptCode || source?.reason,
      '',
    );
    const requestId = safeDeliveryIdentity(
      source?.request_id || source?.requestId || delivery.request_id || delivery.requestId
        || (rawCode === 'unknown_mention' ? '' : context?.requestId),
    );
    const code = dispatchReceiptCode(
      source?.code || source?.receipt_code || source?.receiptCode || source?.reason,
      String(delivery?.status || '').toLowerCase() === 'accepted' ? 'accepted' : '',
    );
    const ordinalValue = Number(source?.ordinal ?? context?.ordinal);
    const ordinal = Number.isFinite(ordinalValue) ? Math.max(0, Math.floor(ordinalValue)) : null;
    const botId = safeDeliveryIdentity(source?.bot_id || source?.botId || delivery.bot_id || delivery.botId);
    const taskId = safeDeliveryIdentity(source?.task_id || source?.taskId || delivery.task_id || delivery.taskId);
    const status = normalizeCollaborationStatus(
      source?.status || delivery?.status,
      MESSAGE_DELIVERY_STATUS_LABELS,
      'unknown',
    );
    const receiptKey = safeDeliveryIdentity(source?.receipt_id || source?.receiptId)
      || `${messageId || projectId || 'receipt'}:${ordinal === null ? 'x' : ordinal}:${deliveryId || requestId || code || 'unknown'}`;
    return {
      id: receiptKey,
      receiptKey,
      ordinal,
      projectId,
      messageId,
      deliveryId,
      requestId,
      botId,
      taskId,
      action: safeCollaborationCode(source?.action || source?.dispatch_action || source?.dispatchAction),
      code: code || 'unknown',
      codeLabel: formatDispatchReceiptCode(code),
      persisted: receiptBoolean(source?.persisted, Boolean(deliveryId)),
      reused: receiptBoolean(source?.reused),
      status,
      attempt: safeCollaborationNumber(source?.attempt ?? delivery?.attempt, 0),
      version: safeCollaborationNumber(source?.version ?? delivery?.version, 0),
      sequence: safeCollaborationNumber(source?.sequence ?? context?.sequence, 0),
      occurredAt: eventOccurredAt(source) || String(source?.updated_at || source?.updatedAt || delivery?.updated_at || '').slice(0, 80),
    };
  }

  function normalizeDispatchReceipts(response = {}, context = {}) {
    const source = Array.isArray(response)
      ? response
      : Array.isArray(response?.receipts)
        ? response.receipts
        : Array.isArray(response?.dispatch_receipts)
          ? response.dispatch_receipts
          : Array.isArray(response?.delivery_receipts)
            ? response.delivery_receipts
            : Array.isArray(response?.targets)
              ? response.targets
              : response?.receipt && typeof response.receipt === 'object'
                ? [response.receipt]
                : response?.delivery && typeof response.delivery === 'object'
                  ? [response.delivery]
                  : [];
    return source.map((receipt, index) => normalizeDispatchReceipt(receipt, { ...context, ordinal: index }));
  }

  function formatDispatchReceiptSummary(receipt = {}) {
    const normalized = normalizeDispatchReceipt(receipt);
    const parts = [formatDispatchReceiptCode(normalized.code)];
    parts.push(normalized.persisted ? 'persisted' : '未持久化');
    if (normalized.reused) parts.push('reused');
    const requestSummary = formatRequestIdSummary(normalized.requestId);
    if (requestSummary) parts.push(requestSummary);
    return parts.join(' · ');
  }

  function mergeDeliveryReceipt(current, incoming) {
    if (!current) return incoming;
    const currentVersion = safeCollaborationNumber(current.version, 0);
    const incomingVersion = safeCollaborationNumber(incoming.version, 0);
    const currentSequence = safeCollaborationNumber(current.sequence, 0);
    const incomingSequence = safeCollaborationNumber(incoming.sequence, 0);
    if (incomingVersion < currentVersion || (incomingVersion === currentVersion && incomingSequence < currentSequence)) {
      return current;
    }
    return {
      ...current,
      ...incoming,
      projectId: incoming.projectId || current.projectId,
      messageId: incoming.messageId || current.messageId,
      deliveryId: incoming.deliveryId || current.deliveryId,
      requestId: incoming.requestId || current.requestId,
      botId: incoming.botId || current.botId,
      taskId: incoming.taskId || current.taskId,
      code: incoming.code && incoming.code !== 'unknown' ? incoming.code : current.code,
      codeLabel: incoming.code && incoming.code !== 'unknown' ? incoming.codeLabel : current.codeLabel,
      persisted: incoming.persisted || current.persisted,
      reused: incoming.reused || current.reused,
    };
  }

  function mergeCollaborationDeliveries(previous = {}, deliveries = [], receipts = []) {
    const next = copyCollaborationState(previous);
    const rows = Array.isArray(deliveries) ? deliveries : [];
    const incomingReceipts = Array.isArray(receipts) ? receipts : [];
    const explicitByDelivery = new Map();
    incomingReceipts.forEach((raw, index) => {
      const normalized = normalizeDispatchReceipt(raw, { ordinal: index });
      if (!normalized.projectId && !normalized.messageId && !normalized.deliveryId && !normalized.requestId) return;
      const current = next.deliveryReceipts[normalized.receiptKey];
      next.deliveryReceipts[normalized.receiptKey] = mergeDeliveryReceipt(current, normalized);
      if (normalized.deliveryId) explicitByDelivery.set(normalized.deliveryId, normalized);
    });
    rows.forEach((raw, index) => {
      const source = raw?.delivery && typeof raw.delivery === 'object' ? raw.delivery : raw;
      const deliveryId = safeDeliveryIdentity(source?.id || source?.delivery_id || source?.deliveryId);
      if (!deliveryId) return;
      const prior = next.deliveries[deliveryId];
      const normalized = normalizeDispatchReceipt({
        ...source,
        delivery_id: deliveryId,
        persisted: source?.persisted ?? true,
        code: source?.code || source?.receipt_code || explicitByDelivery.get(deliveryId)?.code
          || (String(source?.status || '').toLowerCase() === 'accepted' ? 'accepted' : ''),
        reused: source?.reused ?? explicitByDelivery.get(deliveryId)?.reused,
      }, { ordinal: index });
      const current = prior && prior.version > normalized.version ? prior : null;
      next.deliveries[deliveryId] = {
        ...(current || prior || {}),
        id: deliveryId,
        deliveryId,
        projectId: normalized.projectId,
        messageId: normalized.messageId,
        taskId: normalized.taskId,
        botId: normalized.botId,
        runId: safeDeliveryIdentity(source?.run_id || source?.runId || prior?.runId),
        requestId: normalized.requestId,
        status: normalized.status,
        attempt: normalized.attempt,
        version: normalized.version,
        sequence: normalized.sequence,
        occurredAt: normalized.occurredAt,
        code: normalized.code,
        persisted: normalized.persisted,
        reused: normalized.reused,
      };
      const receiptKey = explicitByDelivery.get(deliveryId)?.receiptKey || normalized.receiptKey;
      const priorReceipts = Object.entries(next.deliveryReceipts)
        .filter(([, receipt]) => receipt?.deliveryId === deliveryId);
      const priorReceipt = next.deliveryReceipts[receiptKey] || priorReceipts[0]?.[1];
      const receipt = mergeDeliveryReceipt(priorReceipt, {
        ...normalized,
        receiptKey,
        id: receiptKey,
        deliveryId,
      });
      if (priorReceipt && priorReceipt.code && priorReceipt.code !== 'unknown'
        && !source?.code && !source?.receipt_code && !source?.receiptCode) {
        receipt.code = priorReceipt.code;
        receipt.codeLabel = formatDispatchReceiptCode(receipt.code);
      }
      priorReceipts.forEach(([priorKey]) => {
        if (priorKey !== receiptKey) delete next.deliveryReceipts[priorKey];
      });
      next.deliveryReceipts[receiptKey] = receipt;
    });
    // A duplicate message target is a receipt-level outcome. Preserve the
    // first identity and mark subsequent rows as reused without creating a
    // second delivery card identity.
    const targets = new Map();
    Object.values(next.deliveries).sort((left, right) => (
      String(left?.occurredAt || '').localeCompare(String(right?.occurredAt || ''))
        || String(left?.id || '').localeCompare(String(right?.id || ''))
    )).forEach((delivery) => {
      const key = `${delivery.messageId || ''}:${delivery.botId || ''}:${delivery.taskId || ''}`;
      if (!delivery.messageId || !delivery.botId || targets.has(key)) {
        if (!delivery.messageId || !delivery.botId) return;
        const first = targets.get(key);
        Object.values(next.deliveryReceipts).forEach((receipt) => {
          if (receipt.deliveryId !== delivery.id) return;
          if (first && receipt.code === 'accepted') receipt.code = 'duplicate_target';
          receipt.codeLabel = formatDispatchReceiptCode(receipt.code);
          receipt.reused = true;
        });
        return;
      }
      targets.set(key, delivery);
    });
    return next;
  }

  function safeCollaborationNumber(value, fallback = 0) {
    const number = Number(value);
    return Number.isFinite(number) ? Math.max(0, Math.floor(number)) : fallback;
  }

  // Event cursors are host-owned sequence numbers. Keep all cursor arithmetic
  // in this pure module so a reconnect cannot accidentally compare strings or
  // let a malformed value move the cursor backwards.
  const EVENT_STREAM_MAX_EVENTS = 1024;
  const EVENT_RECONNECT_BASE_DELAY_MS = 1000;
  const EVENT_RECONNECT_MAX_DELAY_MS = 15000;

  function normalizeEventCursor(value, fallback = 0) {
    const number = Number(value);
    if (Number.isFinite(number)) return Math.max(0, Math.floor(number));
    const fallbackNumber = Number(fallback);
    return Number.isFinite(fallbackNumber) ? Math.max(0, Math.floor(fallbackNumber)) : 0;
  }

  function firstEventCursorValue(source, keys) {
    if (!source || typeof source !== 'object') return null;
    for (const key of keys) {
      if (source[key] === undefined || source[key] === null || source[key] === '') continue;
      const number = Number(source[key]);
      if (Number.isFinite(number)) return normalizeEventCursor(number);
    }
    return null;
  }

  function eventCursorBounds(source = {}) {
    const ceilingValue = firstEventCursorValue(source, [
      'event_ceiling', 'eventCeiling', 'last_event_seq', 'lastEventSeq', 'ceiling',
    ]);
    const oldestValue = firstEventCursorValue(source, [
      'oldest_event_seq', 'oldestEventSeq', 'event_oldest_seq', 'eventOldestSeq',
    ]);
    const explicitFloor = firstEventCursorValue(source, [
      'event_floor', 'eventFloor', 'cursor_floor', 'cursorFloor', 'floor',
    ]);
    const ceiling = ceilingValue === null ? 0 : ceilingValue;
    const floorFromOldest = oldestValue === null ? 0 : Math.max(0, oldestValue - 1);
    const floor = Math.min(ceiling, explicitFloor === null ? floorFromOldest : explicitFloor);
    return {
      floor,
      ceiling,
      oldestEventSeq: oldestValue === null ? (floor ? floor + 1 : 0) : oldestValue,
      lastEventSeq: ceiling,
    };
  }

  function classifyEventCursor(cursor, source = {}) {
    const number = Number(cursor);
    if (!Number.isFinite(number)) return 'invalid';
    const normalized = normalizeEventCursor(number);
    const bounds = eventCursorBounds(source);
    if (normalized < bounds.floor) return 'stale';
    if (normalized > bounds.ceiling) return 'future';
    return 'valid';
  }

  function resolveEventCursor(cursor, source = {}) {
    const bounds = eventCursorBounds(source);
    const status = classifyEventCursor(cursor, bounds);
    const normalized = normalizeEventCursor(cursor);
    return {
      cursor: status === 'stale' || status === 'invalid' ? bounds.floor : status === 'future' ? bounds.ceiling : normalized,
      status,
      reset: status === 'stale' || status === 'future' || status === 'invalid',
      floor: bounds.floor,
      ceiling: bounds.ceiling,
    };
  }

  function eventSequence(event = {}) {
    const number = Number(event?.sequence);
    return Number.isInteger(number) && number > 0 ? number : null;
  }

  function eventStreamKeys(event = {}) {
    const keys = [];
    const id = String(event?.id || '').trim();
    if (id) keys.push(`id:${id}`);
    const sequence = eventSequence(event);
    if (sequence !== null) keys.push(`sequence:${sequence}`);
    return keys;
  }

  function eventStreamSort(left, right) {
    return (eventSequence(left) || 0) - (eventSequence(right) || 0)
      || String(left?.id || '').localeCompare(String(right?.id || ''));
  }

  function seedEventStreamState(events = [], cursor = 0, maxEvents = EVENT_STREAM_MAX_EVENTS) {
    const limit = Math.max(1, normalizeEventCursor(maxEvents, EVENT_STREAM_MAX_EVENTS));
    const source = Array.isArray(events) ? events.slice().sort(eventStreamSort) : [];
    const next = { events: [], cursor: normalizeEventCursor(cursor), seenEventKeys: [] };
    source.forEach((event) => {
      const sequence = eventSequence(event);
      const keys = eventStreamKeys(event);
      if (sequence === null || !keys.length || keys.some((key) => next.seenEventKeys.includes(key))) return;
      next.events.push(event);
      next.seenEventKeys = [...next.seenEventKeys, ...keys].slice(-(limit * 2));
      next.cursor = Math.max(next.cursor, sequence);
    });
    next.events = next.events.slice(-limit);
    return next;
  }

  function mergeEventStreamState(previous = {}, event = {}, maxEvents = EVENT_STREAM_MAX_EVENTS) {
    const limit = Math.max(1, normalizeEventCursor(maxEvents, EVENT_STREAM_MAX_EVENTS));
    const seeded = seedEventStreamState(previous.events, previous.cursor, limit);
    const previousKeys = Array.isArray(previous?.seenEventKeys) ? previous.seenEventKeys : [];
    seeded.seenEventKeys = [...new Set([...previousKeys, ...seeded.seenEventKeys])].slice(-(limit * 2));
    const sequence = eventSequence(event);
    const keys = eventStreamKeys(event);
    if (sequence === null || !keys.length) return { ...seeded, accepted: false, reason: 'invalid' };
    if (keys.some((key) => seeded.seenEventKeys.includes(key))) {
      return { ...seeded, accepted: false, reason: 'duplicate' };
    }
    if (sequence <= seeded.cursor) {
      return { ...seeded, accepted: false, reason: 'out_of_order' };
    }
    const events = [...seeded.events, event].sort(eventStreamSort).slice(-limit);
    return {
      events,
      cursor: Math.max(seeded.cursor, sequence),
      seenEventKeys: [...seeded.seenEventKeys, ...keys].slice(-(limit * 2)),
      accepted: true,
      reason: 'accepted',
    };
  }

  function snapshotEventCursor(snapshot = {}) {
    const direct = firstEventCursorValue(snapshot, [
      'snapshot_seq', 'snapshotSeq', 'last_event_seq', 'lastEventSeq', 'event_ceiling', 'eventCeiling',
    ]);
    if (direct !== null) return direct;
    return seedEventStreamState(snapshot?.events, 0).cursor;
  }

  function eventReconnectDelay(attempt = 0) {
    const normalizedAttempt = normalizeEventCursor(attempt);
    return Math.min(EVENT_RECONNECT_MAX_DELAY_MS, EVENT_RECONNECT_BASE_DELAY_MS * (2 ** Math.min(normalizedAttempt, 4)));
  }

  function nextEventReconnectBackoff(attempt = 0) {
    const normalizedAttempt = normalizeEventCursor(attempt);
    return { attempt: normalizedAttempt + 1, delay: eventReconnectDelay(normalizedAttempt) };
  }

  function resetEventReconnectBackoff() {
    return { attempt: 0, delay: 0 };
  }

  function safeDecisionOptions(value) {
    const options = Array.isArray(value) ? value : [];
    return options
      .map((option) => sanitizeDecisionText(option, 256))
      .filter(Boolean)
      .filter((option, index, all) => all.indexOf(option) === index)
      .slice(0, 32);
  }

  // Decision content is user-visible and can originate from a provider. Keep
  // it bounded and redacted before it reaches a card or a status message.
  function sanitizeDecisionText(value, maxLength = 4096) {
    return redactSensitiveText(value)
      .replace(/[\u0000-\u001f\u007f]/g, ' ')
      .replace(/\s+/g, ' ')
      .trim()
      .slice(0, Math.max(1, Number(maxLength) || 4096));
  }

  function normalizeHumanDecision(raw = {}, context = {}) {
    const source = raw?.decision && typeof raw.decision === 'object' ? raw.decision : raw;
    const nestedContext = source?.context && typeof source.context === 'object' ? source.context : {};
    const id = safeCollaborationId(source?.id || source?.decision_id || source?.decisionId);
    const options = safeDecisionOptions(source?.options || source?.options_json);
    const answer = sanitizeDecisionText(source?.answer, 256);
    const defaultOption = sanitizeDecisionText(source?.default_option || source?.defaultOption, 256);
    const status = normalizeCollaborationStatus(
      source?.status || source?.state,
      HUMAN_DECISION_STATUS_LABELS,
      'pending',
    );
    const versionNumber = Number(source?.version);
    const projectId = safeCollaborationId(source?.project_id || source?.projectId || context?.projectId);
    const taskId = safeCollaborationId(
      source?.task_id || source?.taskId || nestedContext?.task_id || nestedContext?.taskId,
    );
    const runId = safeCollaborationId(
      source?.run_id || source?.runId || nestedContext?.run_id || nestedContext?.runId,
    );
    const botId = safeCollaborationId(
      source?.bot_id || source?.botId || nestedContext?.bot_id || nestedContext?.botId,
    );
    return {
      id,
      decisionId: id,
      projectId,
      taskId,
      runId,
      botId,
      question: sanitizeDecisionText(source?.question),
      options,
      defaultOption: options.includes(defaultOption) ? defaultOption : '',
      answer: options.includes(answer) ? answer : '',
      status,
      version: Number.isFinite(versionNumber) ? Math.max(0, Math.floor(versionNumber)) : 0,
      requestId: safeCollaborationId(source?.request_id || source?.requestId),
      createdAt: sanitizeDecisionText(source?.created_at || source?.createdAt, 80),
      updatedAt: sanitizeDecisionText(source?.updated_at || source?.updatedAt, 80),
    };
  }

  function decisionRecordIsNewer(next, current) {
    if (!current) return true;
    const nextVersion = safeCollaborationNumber(next?.version, 0);
    const currentVersion = safeCollaborationNumber(current?.version, 0);
    if (nextVersion !== currentVersion) return nextVersion > currentVersion;
    const nextUpdated = String(next?.updatedAt || '');
    const currentUpdated = String(current?.updatedAt || '');
    return nextUpdated > currentUpdated;
  }

  function mergeHumanDecisions(previous = [], incoming = [], context = {}) {
    const source = Array.isArray(previous) ? previous : Object.values(previous || {});
    const merged = new Map();
    const add = (raw) => {
      const normalized = normalizeHumanDecision(raw, context);
      if (!normalized.id) return;
      const current = merged.get(normalized.id);
      if (!current || decisionRecordIsNewer(normalized, current)) {
        merged.set(normalized.id, current
          ? { ...current, ...normalized,
            question: normalized.question || current.question,
            options: normalized.options.length ? normalized.options : current.options,
            answer: normalized.answer || current.answer,
            taskId: normalized.taskId || current.taskId,
            runId: normalized.runId || current.runId,
            botId: normalized.botId || current.botId,
            projectId: normalized.projectId || current.projectId,
          }
          : normalized);
      }
    };
    source.forEach(add);
    (Array.isArray(incoming) ? incoming : [incoming]).forEach(add);
    // A retrying client can briefly see the same decision through both the
    // list response and an event replay. Keep one record per request identity.
    const seenRequests = new Set();
    const records = [...merged.values()].filter((decision) => {
      if (!decision.requestId) return true;
      if (seenRequests.has(decision.requestId)) return false;
      seenRequests.add(decision.requestId);
      return true;
    });
    return records.sort((left, right) => (
      (left.status === 'pending' ? -1 : 0) - (right.status === 'pending' ? -1 : 0)
      || String(right.updatedAt || right.createdAt || '').localeCompare(String(left.updatedAt || left.createdAt || ''))
      || String(left.id || '').localeCompare(String(right.id || ''))
    ));
  }

  function mergeHumanDecisionEvent(previous = [], event = {}, context = {}) {
    const name = String(event?.name || '').trim().toLowerCase();
    if (!name.startsWith('human_decision.')) return Array.isArray(previous) ? previous.slice() : [];
    const payload = event?.payload && typeof event.payload === 'object' ? event.payload : {};
    return mergeHumanDecisions(previous, [{
      ...payload,
      id: event?.entity_id || event?.entityId,
      project_id: payload.project_id || context?.projectId,
      sequence: event?.sequence,
    }], context);
  }

  function buildHumanDecisionMutation(decision = {}, action = '', answer = '', requestId = '', actorId = '') {
    const normalized = normalizeHumanDecision(decision);
    const operation = String(action || '').trim().toLowerCase();
    if (!normalized.id || !['answer', 'cancel', 'expire'].includes(operation)) return null;
    const stableRequestId = safeCollaborationId(requestId || decision?.requestId || decision?.request_id);
    if (!stableRequestId) return null;
    const body = {
      expected_version: normalized.version,
      request_id: stableRequestId,
      actor_role: 'authorized_user',
    };
    const safeActorId = safeCollaborationId(actorId);
    if (safeActorId) body.actor_id = safeActorId;
    if (operation === 'answer') {
      const safeAnswer = sanitizeDecisionText(answer, 256);
      if (!safeAnswer || !normalized.options.includes(safeAnswer)) return null;
      body.answer = safeAnswer;
    }
    return {
      method: 'POST',
      path: `/decisions/${encodeURIComponent(normalized.id)}/${operation}`,
      body,
      requestId: stableRequestId,
      action: operation,
      decisionId: normalized.id,
    };
  }

  const buildDecisionMutationRequest = buildHumanDecisionMutation;

  function refreshHumanDecisionAfterConflict(previous = [], authoritative = {}, context = {}) {
    return mergeHumanDecisions(previous, [authoritative], context);
  }

  const resolveDecisionConflict = refreshHumanDecisionAfterConflict;

  function collaborationEventKey(event = {}) {
    const id = safeCollaborationId(event?.id);
    if (id) return `id:${id}`;
    const sequence = safeCollaborationNumber(event?.sequence, 0);
    return `event:${sequence}:${String(event?.name || '')}:${String(event?.entity_kind || event?.entity_type || '')}:${String(event?.entity_id || '')}`;
  }

  function collaborationEventSequence(event = {}) {
    return safeCollaborationNumber(event?.sequence, 0);
  }

  function emptyCollaborationState() {
    return {
      deliveries: {},
      deliveryReceipts: {},
      decisions: {},
      operations: {},
      taskDeliveries: {},
      deliveryTransitions: [],
      seenEventKeys: [],
      lastSequence: 0,
    };
  }

  function copyCollaborationState(previous = {}) {
    const source = previous && typeof previous === 'object' ? previous : {};
    return {
      deliveries: { ...(source.deliveries || {}) },
      deliveryReceipts: { ...(source.deliveryReceipts || {}) },
      decisions: { ...(source.decisions || {}) },
      operations: { ...(source.operations || {}) },
      taskDeliveries: { ...(source.taskDeliveries || {}) },
      deliveryTransitions: Array.isArray(source.deliveryTransitions) ? source.deliveryTransitions.slice() : [],
      seenEventKeys: Array.isArray(source.seenEventKeys) ? source.seenEventKeys.slice() : [],
      lastSequence: safeCollaborationNumber(source.lastSequence, 0),
    };
  }

  function eventStatus(event, fallback = '') {
    const payload = event?.payload && typeof event.payload === 'object' ? event.payload : {};
    const name = String(event?.name || '').toLowerCase();
    const suffix = name.split('.').pop();
    return String(payload.status || payload.to || suffix || fallback).trim().toLowerCase();
  }

  function eventVersion(event, fallback = 0) {
    return safeCollaborationNumber(event?.payload?.version, fallback);
  }

  function eventOccurredAt(event) {
    const value = String(event?.occurred_at || event?.occurredAt || '').trim();
    return value.slice(0, 80);
  }

  function isNewerProjectionEvent(event, current) {
    if (!current) return true;
    // A task snapshot is authoritative for the current status, while retained
    // delivery events still provide the transition history needed by the card.
    // Let those events replay before the snapshot is overlaid below.
    if (current.sequence === 0 && current.snapshotVersion) return true;
    const sequence = collaborationEventSequence(event);
    const version = eventVersion(event, 0);
    if (version && current.version && version < current.version) return false;
    if (version && current.version && version > current.version) return true;
    if (sequence && current.sequence && sequence < current.sequence) return false;
    return sequence !== current.sequence || !current.sequence;
  }

  function applyCollaborationEvent(previous, event = {}) {
    const name = String(event?.name || '').trim().toLowerCase();
    const entityKind = String(event?.entity_kind || event?.entity_type || '').trim().toLowerCase();
    const entityId = safeCollaborationId(event?.entity_id);
    if (!entityId || !name || (!SAFE_COLLABORATION_EVENT_NAMES.has(name)
      && !name.startsWith('human_decision.')
      && !name.startsWith('message_delivery.')
      && !name.startsWith('operation.')
      && name !== 'task.delivery_status_changed')) return copyCollaborationState(previous);
    const next = copyCollaborationState(previous);
    const key = collaborationEventKey(event);
    if (next.seenEventKeys.includes(key)) return next;
    next.seenEventKeys = [...next.seenEventKeys, key].slice(-2048);
    next.lastSequence = Math.max(next.lastSequence, collaborationEventSequence(event));
    const payload = event?.payload && typeof event.payload === 'object' ? event.payload : {};
    const sequence = collaborationEventSequence(event);
    const occurredAt = eventOccurredAt(event);
    if (entityKind === 'task' && name === 'task.delivery_status_changed') {
      const prior = next.taskDeliveries[entityId];
      const status = normalizeCollaborationStatus(payload.to || payload.status, DELIVERY_STATUS_LABELS, prior?.status || 'unknown');
      if (!isNewerProjectionEvent(event, prior)) return next;
      const transition = {
        from: normalizeCollaborationStatus(payload.from, DELIVERY_STATUS_LABELS, prior?.status || 'none'),
        to: status,
        status,
        version: eventVersion(event, prior?.version || 0),
        sequence,
        occurredAt,
      };
      next.taskDeliveries[entityId] = {
        ...(prior || {}),
        taskId: entityId,
        status,
        from: transition.from,
        to: transition.to,
        version: transition.version,
        sequence,
        occurredAt,
        transitions: [...(prior?.transitions || []), transition].slice(-24),
      };
      next.deliveryTransitions = [...next.deliveryTransitions, { ...transition, taskId: entityId }].slice(-256);
      return next;
    }
    if (entityKind === 'message_delivery' || name.startsWith('message_delivery.')) {
      const prior = next.deliveries[entityId];
      if (!isNewerProjectionEvent(event, prior)) return next;
      const status = normalizeCollaborationStatus(eventStatus(event, prior?.status), MESSAGE_DELIVERY_STATUS_LABELS, prior?.status || 'unknown');
      const receipt = normalizeDispatchReceipt({
        ...payload,
        delivery_id: entityId,
        status,
        sequence,
        persisted: payload.persisted ?? true,
      }, { sequence });
      next.deliveries[entityId] = {
        ...(prior || {}),
        id: entityId,
        deliveryId: entityId,
        projectId: safeCollaborationId(payload.project_id || prior?.projectId),
        messageId: safeCollaborationId(payload.message_id || prior?.messageId),
        taskId: safeCollaborationId(payload.task_id || prior?.taskId),
        runId: safeCollaborationId(payload.run_id || prior?.runId),
        botId: safeCollaborationId(payload.bot_id || prior?.botId),
        requestId: safeCollaborationId(payload.request_id || prior?.requestId),
        status,
        code: receipt.code,
        persisted: receipt.persisted,
        reused: receipt.reused,
        attempt: safeCollaborationNumber(payload.attempt, prior?.attempt || 0),
        version: eventVersion(event, prior?.version || 0),
        sequence,
        occurredAt,
      };
      const receiptKey = receipt.receiptKey || `delivery:${entityId}`;
      next.deliveryReceipts[receiptKey] = mergeDeliveryReceipt(next.deliveryReceipts[receiptKey], {
        ...receipt,
        id: receiptKey,
        receiptKey,
        deliveryId: entityId,
        projectId: next.deliveries[entityId].projectId,
        messageId: next.deliveries[entityId].messageId,
        taskId: next.deliveries[entityId].taskId,
        botId: next.deliveries[entityId].botId,
        requestId: next.deliveries[entityId].requestId,
        version: next.deliveries[entityId].version,
      });
      return next;
    }
    if (entityKind === 'human_decision' || name.startsWith('human_decision.')) {
      const prior = next.decisions[entityId];
      if (!isNewerProjectionEvent(event, prior)) return next;
      const answer = redactSensitiveText(payload.answer || prior?.answer || '').trim();
      const options = safeDecisionOptions(payload.options || prior?.options);
      const safeAnswer = answer && (!options.length || options.includes(answer)) ? answer : '';
      next.decisions[entityId] = {
        ...(prior || {}),
        id: entityId,
        decisionId: entityId,
        projectId: safeCollaborationId(payload.project_id || prior?.projectId),
        taskId: safeCollaborationId(payload.task_id || prior?.taskId),
        runId: safeCollaborationId(payload.run_id || prior?.runId),
        botId: safeCollaborationId(payload.bot_id || prior?.botId),
        question: redactSensitiveText(payload.question || prior?.question || '').trim(),
        options: options.length ? options : (prior?.options || []),
        defaultOption: redactSensitiveText(payload.default_option || prior?.defaultOption || '').trim(),
        answer: safeAnswer || prior?.answer || '',
        status: normalizeCollaborationStatus(eventStatus(event, prior?.status), HUMAN_DECISION_STATUS_LABELS, prior?.status || 'unknown'),
        version: eventVersion(event, prior?.version || 0),
        sequence,
        occurredAt,
      };
      return next;
    }
    if (entityKind === 'operation' || name.startsWith('operation.')) {
      const operationId = safeCollaborationId(payload.operation_id || entityId) || entityId;
      const prior = next.operations[operationId];
      if (!isNewerProjectionEvent(event, prior)) return next;
      next.operations[operationId] = {
        ...(prior || {}),
        id: operationId,
        operationId,
        requestId: safeCollaborationId(payload.request_id || prior?.requestId),
        projectId: safeCollaborationId(payload.project_id || prior?.projectId),
        taskId: safeCollaborationId(payload.task_id || prior?.taskId),
        runId: safeCollaborationId(payload.run_id || prior?.runId),
        kind: safeCollaborationCode(payload.kind || prior?.kind),
        phase: safeCollaborationCode(payload.phase || prior?.phase),
        status: normalizeCollaborationStatus(eventStatus(event, prior?.status), OPERATION_STATUS_LABELS, prior?.status || 'unknown'),
        attempt: safeCollaborationNumber(payload.attempt, prior?.attempt || 0),
        errorCode: safeCollaborationCode(payload.error_code || payload.error || prior?.errorCode),
        version: eventVersion(event, prior?.version || 0),
        sequence,
        occurredAt,
      };
      return next;
    }
    return next;
  }

  function seedCollaborationState(events = [], tasks = [], deliveries = [], receipts = []) {
    let state = emptyCollaborationState();
    const snapshotTasks = Array.isArray(tasks) ? tasks : [];
    snapshotTasks.forEach((task) => {
      const taskId = safeCollaborationId(task?.id);
      if (!taskId) return;
      const status = normalizeCollaborationStatus(task?.delivery_status, DELIVERY_STATUS_LABELS, 'none');
      state.taskDeliveries[taskId] = {
        taskId,
        status,
        version: 0,
        snapshotVersion: safeCollaborationNumber(task?.version, 0),
        snapshotStatus: status,
        sequence: 0,
        occurredAt: String(task?.updated_at || '').slice(0, 80),
        transitions: [],
      };
    });
    const orderedEvents = (Array.isArray(events) ? events : []).slice().sort((left, right) => (
      collaborationEventSequence(left) - collaborationEventSequence(right)
    ));
    state = orderedEvents.reduce((current, event) => applyCollaborationEvent(current, event), state);
    snapshotTasks.forEach((task) => {
      const taskId = safeCollaborationId(task?.id);
      const current = state.taskDeliveries[taskId];
      if (!taskId || !current) return;
      const snapshotStatus = normalizeCollaborationStatus(task?.delivery_status, DELIVERY_STATUS_LABELS, 'none');
      if (current.sequence && current.status !== snapshotStatus) {
        const transition = {
          from: current.status,
          to: snapshotStatus,
          status: snapshotStatus,
          version: safeCollaborationNumber(task?.version, current.version),
          sequence: current.sequence,
          occurredAt: String(task?.updated_at || current.occurredAt || '').slice(0, 80),
        };
        current.transitions = [...(current.transitions || []), transition].slice(-24);
        state.deliveryTransitions = [...state.deliveryTransitions, { ...transition, taskId }].slice(-256);
      }
      current.status = snapshotStatus;
      current.to = snapshotStatus;
      current.version = safeCollaborationNumber(task?.version, current.version);
      delete current.snapshotVersion;
      delete current.snapshotStatus;
    });
    if (Array.isArray(deliveries) || Array.isArray(receipts)) {
      state = mergeCollaborationDeliveries(state, deliveries, receipts);
    }
    return state;
  }

  const reduceCollaborationState = applyCollaborationEvent;
  const mergeCollaborationEvents = (previous, events = []) => (
    (Array.isArray(events) ? events : []).slice().sort((left, right) => (
      collaborationEventSequence(left) - collaborationEventSequence(right)
    )).reduce((current, event) => applyCollaborationEvent(current, event), copyCollaborationState(previous))
  );

  function collaborationCardActionable(card = {}) {
    const status = String(card?.status || '').trim().toLowerCase();
    if (card?.type === 'decision') return status === 'pending';
    if (card?.type === 'operation') return ['failed', 'needs_reconcile'].includes(status);
    if (card?.type === 'message_delivery' || card?.type === 'delivery_receipt') {
      return Boolean(card?.persisted && card?.requestId);
    }
    return false;
  }

  function collaborationCardPriority(card = {}) {
    const status = String(card?.status || '').trim().toLowerCase();
    if (card?.type === 'decision' && status === 'pending') return 0;
    if (['failed', 'needs_reconcile', 'permission_denied'].includes(status)) return 1;
    if (['pending', 'running', 'proposed', 'dispatching'].includes(status)) return 2;
    if (collaborationCardActionable(card)) return 2;
    return 3;
  }

  function collaborationCardSummary(card = {}) {
    const statusLabel = String(card?.statusLabel || '未知状态').slice(0, 80);
    if (card?.type === 'delivery') {
      const changes = Array.isArray(card?.transitions) ? card.transitions.length : 0;
      return changes ? `${statusLabel} · ${changes} 次状态变化` : statusLabel;
    }
    if (card?.type === 'message_delivery' || card?.type === 'delivery_receipt') {
      return String(card?.receiptSummary || statusLabel).slice(0, 180);
    }
    if (card?.type === 'decision') {
      const options = Array.isArray(card?.options) ? card.options.length : 0;
      return options ? `${statusLabel} · ${options} 个选项` : statusLabel;
    }
    if (card?.type === 'operation') {
      const phase = safeCollaborationCode(card?.phase);
      const attempt = safeCollaborationNumber(card?.attempt, 0);
      return [statusLabel, phase, attempt ? `尝试 ${attempt}` : ''].filter(Boolean).join(' · ').slice(0, 180);
    }
    return statusLabel;
  }

  function enrichCollaborationCard(card = {}) {
    const priority = collaborationCardPriority(card);
    return {
      ...card,
      priority,
      actionable: collaborationCardActionable(card),
      summary: collaborationCardSummary(card),
    };
  }

  function collaborationCardSort(left, right) {
    return safeCollaborationNumber(left?.sequence, 0) - safeCollaborationNumber(right?.sequence, 0)
      || safeCollaborationNumber(left?.priority, 3) - safeCollaborationNumber(right?.priority, 3)
      || String(left?.id || '').localeCompare(String(right?.id || ''));
  }

  function buildCollaborationCards(collaboration = {}, { projectId = '', tasks = [] } = {}) {
    const taskIds = new Set((Array.isArray(tasks) ? tasks : [])
      .filter((task) => !projectId || String(task?.project_id || '') === String(projectId))
      .map((task) => String(task?.id || '')));
    const taskNames = Object.fromEntries((Array.isArray(tasks) ? tasks : [])
      .map((task) => [String(task?.id || ''), String(task?.title || task?.id || '')]));
    const cards = [];
    Object.values(collaboration?.taskDeliveries || {}).forEach((delivery) => {
      if (projectId && !taskIds.has(String(delivery?.taskId || ''))) return;
      if (delivery?.status === 'none' && !(delivery?.transitions || []).length) return;
      cards.push({
        type: 'delivery',
        id: `task:${delivery.taskId}`,
        taskId: String(delivery.taskId || ''),
        title: taskNames[delivery.taskId] || delivery.taskId || '任务交付',
        status: delivery.status,
        statusLabel: formatDeliveryStatus(delivery.status),
        from: delivery.from || '',
        to: delivery.to || delivery.status,
        sequence: delivery.sequence || 0,
        version: delivery.version || 0,
        transitions: Array.isArray(delivery.transitions) ? delivery.transitions.slice() : [],
      });
    });
    const receipts = Object.values(collaboration?.deliveryReceipts || {});
    const receiptsByDelivery = new Map();
    receipts.forEach((receipt) => {
      if (receipt?.deliveryId) receiptsByDelivery.set(String(receipt.deliveryId), receipt);
    });
    const consumedReceiptKeys = new Set();
    Object.values(collaboration?.deliveries || {}).forEach((delivery) => {
      // Lifecycle events intentionally omit project references. Do not render
      // an unscoped event inside a selected project until the scoped delivery
      // read supplies its project ID.
      if (projectId && !delivery?.projectId) return;
      if (projectId && delivery?.projectId && String(delivery.projectId) !== String(projectId)) return;
      if (projectId && delivery?.taskId && !taskIds.has(String(delivery.taskId))) return;
      const receipt = receiptsByDelivery.get(String(delivery?.id || delivery?.deliveryId || ''));
      if (receipt?.receiptKey) consumedReceiptKeys.add(receipt.receiptKey);
      cards.push({
        type: 'message_delivery',
        id: `delivery:${delivery.id}`,
        deliveryId: String(delivery.id || ''),
        taskId: String(delivery.taskId || ''),
        title: delivery.taskId ? (taskNames[delivery.taskId] || delivery.taskId) : '项目群消息投递',
        status: delivery.status,
        statusLabel: formatMessageDeliveryStatus(delivery.status),
        attempt: delivery.attempt || 0,
        sequence: delivery.sequence || 0,
        version: delivery.version || 0,
        messageId: String(delivery.messageId || ''),
        botId: String(delivery.botId || ''),
        requestId: String(receipt?.requestId || delivery.requestId || ''),
        requestIdSummary: formatRequestIdSummary(receipt?.requestId || delivery.requestId),
        receiptKey: receipt?.receiptKey || `delivery:${delivery.id}`,
        receiptCode: receipt?.code || delivery.code || '',
        code: receipt?.code || delivery.code || '',
        receiptCodeLabel: formatDispatchReceiptCode(receipt?.code || delivery.code),
        persisted: receipt?.persisted ?? delivery.persisted ?? true,
        reused: receipt?.reused ?? delivery.reused ?? false,
        receiptSummary: receipt ? formatDispatchReceiptSummary(receipt) : '',
      });
    });
    receipts.forEach((receipt) => {
      if (consumedReceiptKeys.has(receipt.receiptKey)) return;
      if (projectId && !receipt?.projectId) return;
      if (projectId && receipt?.projectId && String(receipt.projectId) !== String(projectId)) return;
      if (projectId && receipt?.taskId && !taskIds.has(String(receipt.taskId))) return;
      cards.push({
        type: 'delivery_receipt',
        id: `receipt:${receipt.receiptKey}`,
        receiptKey: String(receipt.receiptKey || receipt.id || ''),
        deliveryId: String(receipt.deliveryId || ''),
        messageId: String(receipt.messageId || ''),
        botId: String(receipt.botId || ''),
        taskId: String(receipt.taskId || ''),
        title: receipt.taskId ? (taskNames[receipt.taskId] || receipt.taskId) : '提及投递回执',
        status: receipt.code || receipt.status || 'unknown',
        statusLabel: receipt.codeLabel || formatDispatchReceiptCode(receipt.code),
        receiptCode: receipt.code || 'unknown',
        code: receipt.code || 'unknown',
        receiptCodeLabel: receipt.codeLabel || formatDispatchReceiptCode(receipt.code),
        requestId: String(receipt.requestId || ''),
        requestIdSummary: formatRequestIdSummary(receipt.requestId),
        persisted: Boolean(receipt.persisted),
        reused: Boolean(receipt.reused),
        attempt: receipt.attempt || 0,
        version: receipt.version || 0,
        sequence: receipt.sequence || 0,
        receiptSummary: formatDispatchReceiptSummary(receipt),
      });
    });
    Object.values(collaboration?.decisions || {}).forEach((decision) => {
      if (projectId && decision?.projectId && String(decision.projectId) !== String(projectId)) return;
      if (projectId && decision?.taskId && !taskIds.has(String(decision.taskId))) return;
      cards.push({
        type: 'decision',
        id: `decision:${decision.id}`,
        decisionId: String(decision.id || ''),
        taskId: String(decision.taskId || ''),
        title: decision.taskId ? (taskNames[decision.taskId] || decision.taskId) : '需要人工决策',
        question: decision.question || '',
        options: Array.isArray(decision.options) ? decision.options.slice() : [],
        answer: decision.answer || '',
        status: decision.status,
        statusLabel: formatHumanDecisionStatus(decision.status),
        sequence: decision.sequence || 0,
        version: decision.version || 0,
      });
    });
    Object.values(collaboration?.operations || {}).forEach((operation) => {
      if (projectId && operation?.projectId && String(operation.projectId) !== String(projectId)) return;
      if (projectId && operation?.taskId && !taskIds.has(String(operation.taskId))) return;
      cards.push({
        type: 'operation',
        id: `operation:${operation.id}`,
        operationId: String(operation.id || ''),
        requestId: String(operation.requestId || ''),
        taskId: String(operation.taskId || ''),
        title: operation.kind ? `操作 · ${operation.kind}` : '后台操作',
        status: operation.status,
        statusLabel: formatOperationStatus(operation.status),
        phase: operation.phase || '',
        attempt: operation.attempt || 0,
        errorCode: operation.errorCode || '',
        sequence: operation.sequence || 0,
        version: operation.version || 0,
      });
    });
    return cards.map(enrichCollaborationCard).sort(collaborationCardSort);
  }

  function buildCollaborationSummary(collaboration = {}, options = {}) {
    const cards = buildCollaborationCards(collaboration, options);
    const byType = {};
    cards.forEach((card) => {
      byType[card.type] = (byType[card.type] || 0) + 1;
    });
    const failedStatuses = new Set(['failed', 'needs_reconcile', 'merge_failed', 'permission_denied']);
    const pendingStatuses = new Set(['pending', 'proposed', 'running', 'dispatching']);
    const failed = cards.filter((card) => failedStatuses.has(String(card.status || '').toLowerCase())).length;
    const pending = cards.filter((card) => pendingStatuses.has(String(card.status || '').toLowerCase())).length;
    const actionable = cards.filter((card) => card.actionable).length;
    return {
      total: cards.length,
      actionable,
      pending,
      failed,
      needsReconcile: cards.filter((card) => String(card.status || '').toLowerCase() === 'needs_reconcile').length,
      byType,
      empty: cards.length === 0,
      label: cards.length ? `协作更新 ${cards.length}` : '暂无协作更新',
    };
  }

  // Build the project landing summary exclusively from host snapshot/event data.
  // Callers may pass either the project record or the complete snapshot.
  function buildProjectHomeSummary(snapshot = {}, { hostId = '', projectId = '' } = {}) {
    const source = snapshot && typeof snapshot === 'object' ? snapshot : {};
    const project = source.project || (Array.isArray(source.projects)
      ? source.projects.find((item) => String(item?.id || '') === String(projectId)) : source);
    const selectedId = String(projectId || project?.id || source.active_project_id || '').trim();
    const qualified = String(project?.host_qualified_id || source.host_qualified_project_id ||
      (hostId && selectedId ? `${hostId}:${selectedId}` : selectedId)).trim();
    const runs = Array.isArray(source.runs) ? source.runs : Array.isArray(project?.runs) ? project.runs : [];
    const activeRuns = runs.filter((run) => ['queued', 'starting', 'running', 'waiting_user', 'cancel_requested'].includes(
      String(run?.status || run?.state || '').toLowerCase(),
    )).length;
    const collaboration = source.collaborationState || source.collaboration || {};
    const deliveries = Object.values(collaboration.deliveries || {});
    const pendingDeliveries = deliveries.filter((delivery) => ['pending', 'accepted', 'running'].includes(
      String(delivery?.status || '').toLowerCase(),
    )).length;
    const decisions = Object.values(collaboration.decisions || source.needs_you || {});
    const needsYou = decisions.filter((decision) => String(decision?.status || 'pending').toLowerCase() === 'pending').length;
    const operations = Object.values(collaboration.operations || {});
    const needsReconcile = operations.filter((operation) => String(operation?.status || '').toLowerCase() === 'needs_reconcile').length;
    return { projectId: selectedId, hostQualifiedProjectId: qualified, activeRuns, pendingDeliveries, needsYou, needsReconcile };
  }

  const selectCollaborationCards = buildCollaborationCards;

  function buildDeliveryRetryRequest(receipt = {}, projectId = '', delivery = null) {
    const normalized = normalizeDispatchReceipt(receipt, { projectId });
    const project = safeDeliveryIdentity(projectId || normalized.projectId);
    const requestId = safeDeliveryIdentity(normalized.requestId || delivery?.requestId);
    const deliveryId = safeDeliveryIdentity(normalized.deliveryId || delivery?.deliveryId || delivery?.id);
    if (!project || !requestId) return null;
    const status = String(delivery?.status || normalized.status || '').trim().toLowerCase();
    if (deliveryId && status === 'failed') {
      return {
        method: 'POST',
        path: `/deliveries/${encodeURIComponent(deliveryId)}/transition`,
        body: {
          request_id: requestId,
          expected_version: safeCollaborationNumber(delivery?.version ?? normalized.version, 0),
          status: 'running',
          actor_role: 'authorized_user',
        },
        requestId,
      };
    }
    if (!normalized.messageId || !normalized.botId) return null;
    return {
      method: 'POST',
      path: `/projects/${encodeURIComponent(project)}/deliveries`,
      body: {
        request_id: requestId,
        message_id: normalized.messageId,
        bot_id: normalized.botId,
        ...(normalized.taskId ? { task_id: normalized.taskId } : {}),
        actor_role: 'authorized_user',
      },
      requestId,
    };
  }

  function buildRetryRequest(intent = {}, requestId = '') {
    const source = intent && typeof intent === 'object' ? intent : {};
    const stableRequestId = safeCollaborationId(requestId || source.request_id || source.requestId);
    if (!stableRequestId) return null;
    const method = String(source.method || 'POST').trim().toUpperCase();
    const path = String(source.path || source.endpoint || '').trim();
    const body = source.body && typeof source.body === 'object' && !Array.isArray(source.body)
      ? { ...source.body, request_id: stableRequestId }
      : { request_id: stableRequestId };
    return { method: ['GET', 'POST', 'PUT', 'PATCH', 'DELETE'].includes(method) ? method : 'POST', path, body, requestId: stableRequestId };
  }

  const buildSafeRetryRequest = buildRetryRequest;

  function formatScheduleResultSummary(result = {}, taskNames = {}, worktrees = []) {
    const dispatched = Array.isArray(result?.dispatched) ? result.dispatched : [];
    const blocked = Array.isArray(result?.blocked) ? result.blocked : [];
    const managedWorktrees = Array.isArray(worktrees) ? worktrees : [];
    const taskLabel = (taskId) => String(taskNames?.[String(taskId)] || taskId || '未知任务');
    const worktreeFor = (entry) => {
      const taskId = entry?.task?.id || entry?.task_id;
      const runPath = String(entry?.run?.worktree_path || '').trim();
      return managedWorktrees.find((worktree) => {
        if (taskId && String(worktree?.task_id || '') === String(taskId)) return true;
        return runPath && String(worktree?.path || '') === runPath;
      });
    };
    const dispatchedLabels = dispatched.map((entry) => taskLabel(entry?.task?.id || entry?.task_id));
    const worktreeErrorLabels = dispatched
      .filter((entry) => String(entry?.worktree_error || '').trim())
      .map((entry) => `${taskLabel(entry?.task?.id || entry?.task_id)}（${String(entry.worktree_error).trim()}）`);
    const dispatchedDetails = dispatched.map((entry) => {
      const task = taskLabel(entry?.task?.id || entry?.task_id);
      const error = String(entry?.worktree_error || '').trim();
      if (error) return `${task}（Worktree 错误：${error}）`;
      const worktree = worktreeFor(entry);
      if (worktree) {
        const branch = String(worktree.branch || '未知分支');
        const status = String(worktree.status || '未知状态');
        return `${task}（Worktree：${branch} · ${status}）`;
      }
      if (entry?.run?.worktree_path) return `${task}（Worktree：已绑定）`;
      return `${task}（Worktree：未绑定）`;
    });
    const blockedLabels = blocked.map((entry) => {
      const task = taskLabel(entry?.task_id);
      const reason = String(entry?.reason || '未知原因');
      return `${task}（${reason}）`;
    });
    const parts = [`已调度 ${dispatched.length} 个任务`];
    if (dispatchedDetails.length) parts.push(`已调度：${dispatchedDetails.join('、')}`);
    parts.push(`阻塞 ${blocked.length} 个任务`);
    if (blockedLabels.length) parts.push(`阻塞：${blockedLabels.join('、')}`);
    return {
      dispatchedCount: dispatched.length,
      blockedCount: blocked.length,
      dispatchedLabels,
      dispatchedDetails,
      worktreeErrorCount: worktreeErrorLabels.length,
      worktreeErrorLabels,
      blockedLabels,
      text: parts.join(' · '),
    };
  }

  function buildSoulTemplate(role) {
    const key = String(role || '').trim().toLowerCase();
    return SOUL_TEMPLATES[key] || '';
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

  function clearProjectMessagesState(previous = {}) {
    return {
      ...previous,
      projectMessagesHostId: null,
      projectMessagesProjectId: null,
      projectMessages: [],
      projectMessagesFilterTaskId: '',
      projectMessagesLoading: false,
      projectMessagesError: '',
      projectMessagesRequest: nonNegativeInteger(previous.projectMessagesRequest) + 1,
      projectDeliveries: [],
      projectDeliveriesHostId: null,
      projectDeliveriesProjectId: null,
      projectDeliveriesLoading: false,
      projectDeliveriesError: '',
      projectDeliveriesRequest: nonNegativeInteger(previous.projectDeliveriesRequest) + 1,
      deliveryRetryPending: {},
      collaborationState: emptyCollaborationState(),
      decisionRecords: [],
      decisionHostId: null,
      decisionProjectId: null,
      decisionLoading: false,
      decisionError: '',
      decisionRequest: nonNegativeInteger(previous.decisionRequest) + 1,
      decisionActionErrors: {},
      decisionMutationPending: {},
      decisionMutationRequests: {},
      operationRetryIntents: {},
      operationRetryLoading: {},
      taskDependencies: {},
      taskDependenciesLoading: {},
      taskDependenciesErrors: {},
      taskDependenciesRequestIds: {},
      taskDependenciesRequest: nonNegativeInteger(previous.taskDependenciesRequest) + 1,
      scheduleResult: null,
      scheduleError: '',
      scheduleLoading: false,
      scheduleRequest: nonNegativeInteger(previous.scheduleRequest) + 1,
      projectPolicySaving: false,
      projectPolicyRequest: nonNegativeInteger(previous.projectPolicyRequest) + 1,
      taskFilterStatus: 'all',
      taskFilterQuery: '',
      taskFilterBotId: '',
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
      ...clearProjectMessagesState(clearBotMemoryState(clearWorktreeDiffState(previous))),
      activeHostId: hostId || previous.activeHostId || null,
      activeProjectId: null,
      data: null,
      hello: null,
      adapterProbe: null,
      adapterProbeHostId: null,
      eventCursor: 0,
      eventHostId: null,
      eventSeenKeys: [],
      eventRecoveryStatus: '',
      eventRecoveryRequest: nonNegativeInteger(previous.eventRecoveryRequest) + 1,
      eventRecoveryPromise: null,
      eventStreamGeneration: nonNegativeInteger(previous.eventStreamGeneration) + 1,
      eventEnsureRequest: nonNegativeInteger(previous.eventEnsureRequest) + 1,
      chatRunId: null,
      chatMessageIds: new Set(),
      chatSourceSequences: new Set(),
      chatHistoryCursor: null,
      chatHistoryHasMore: false,
      chatUnreadCount: 0,
      launchWarnings: [],
      launchWarningRunId: null,
      launchWizardRunId: null,
      launchWizardModel: '',
      launchWizardCommandOverride: '',
      launchWizardAutoAttachMcp: false,
      launchWizardReadiness: null,
      launchWizardResult: null,
      launchWizardError: '',
      launchWizardSubmitting: false,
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
      mcpConfig: null,
      mcpConfigHostId: null,
      mcpConfigProjectId: null,
      mcpConfigRunId: null,
      mcpConfigLoading: false,
      mcpConfigError: '',
      mcpConfigRequest: nonNegativeInteger(previous.mcpConfigRequest) + 1,
      commandPaletteOpen: false,
      commandPaletteQuery: '',
      commandPaletteSelected: 0,
      commandPaletteItems: [],
      taskRetryPending: false,
      noticeLockUntil: 0,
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

  function normalizeStringList(values) {
    const list = Array.isArray(values) ? values : values ? [values] : [];
    return [...new Set(list.map((value) => String(value ?? '').trim()).filter(Boolean))];
  }

  /**
   * Normalize the small set of launch wizard options that can be sent to the
   * start-agent and restart endpoints. Scope values are display-only inputs.
   */
  function normalizeLaunchWizardOptions(options = {}) {
    const value = options && typeof options === 'object' ? options : {};
    const model = String(value.model ?? '').trim();
    const commandOverride = String(value.command_override ?? value.commandOverride ?? '').trim();
    return {
      model,
      commandOverride,
      autoAttachMcp: value.auto_attach_mcp === true || value.autoAttachMcp === true,
      grantedScopes: normalizeStringList(value.grantedScopes ?? value.scopes),
      requiredScopes: normalizeStringList(value.requiredScopes),
    };
  }

  /**
   * Build an additive launch request. auto_attach_mcp is always present so the
   * security-sensitive opt-in remains explicit, including its false default.
   */
  function buildLaunchRequest(options = {}) {
    const normalized = normalizeLaunchWizardOptions(options);
    return {
      command_override: normalized.commandOverride || null,
      args: [],
      task_prompt: null,
      model: normalized.model || null,
      auto_attach_mcp: normalized.autoAttachMcp,
    };
  }

  function formatLaunchWizardScopeSummary(scopes, requiredScopes = []) {
    const granted = normalizeStringList(scopes);
    const required = normalizeStringList(requiredScopes);
    const grantedLabel = granted.length ? granted.join(', ') : '未读取';
    const requiredLabel = required.length ? required.join(', ') : 'project:read（MCP 默认）';
    return `当前 Host scope：${grantedLabel} · MCP 需要：${requiredLabel}`;
  }

  /**
   * Assess safe, local launch facts. The server remains authoritative and may
   * return additional launch warnings after the process is started.
   */
  function assessLaunchReadiness({
    run = null,
    bot = null,
    adapter = null,
    model = '',
    autoAttachMcp = false,
    commandOverride = '',
    grantedScopes = null,
    requiredScopes = [],
  } = {}) {
    const warnings = [];
    const errors = [];
    const normalized = normalizeLaunchWizardOptions({
      model,
      autoAttachMcp,
      commandOverride,
      grantedScopes,
      requiredScopes,
    });
    const launchableStatuses = new Set(['queued', 'completed', 'failed', 'cancelled']);
    if (!run) errors.push('请选择一个 Run。');
    else if (!launchableStatuses.has(String(run.status || '').toLowerCase())) {
      errors.push(`Run 当前状态为 ${String(run.status || '未知')}，暂时不能启动。`);
    }
    if (!bot) errors.push('Run 缺少关联 Bot。');
    if (run && bot && run.bot_id && bot.id && run.bot_id !== bot.id) {
      errors.push('Run 与所选 Bot 不匹配。');
    }

    const adapterStatus = String(adapter?.status || '').trim().toLowerCase();
    const hasAdapterReport = Boolean(adapter && (adapterStatus || adapter.kind));
    if (!hasAdapterReport) {
      warnings.push('尚未完成当前 Host 的适配器探测，启动结果仍以 Host 返回为准。');
    } else if (adapterStatus === 'available_unverified') {
      warnings.push('适配器可用，但版本尚未验证。');
    } else if (adapterStatus === 'missing_command_override' && normalized.commandOverride) {
      warnings.push('已填写命令覆盖，Host 将按本次向导参数探测自定义适配器。');
    } else if (adapterStatus && adapterStatus !== 'available') {
      errors.push(adapter?.diagnostic || adapter?.installHint || `适配器状态为 ${adapterStatus}。`);
    }
    if (adapter?.capabilities?.supports_pty === false || adapter?.supportsPty === false) {
      errors.push('当前适配器不支持交互式 PTY，无法安全启动对话。');
    }
    if (adapter?.capabilities?.requires_command_override && !normalized.commandOverride) {
      errors.push('当前适配器需要填写命令覆盖。');
    }
    if (normalized.model && adapter?.capabilities?.supports_model_flag === false) {
      warnings.push('当前适配器没有原生 model 参数，Host 会通过受控环境变量传递选择。');
    }

    if (normalized.autoAttachMcp) {
      const required = normalized.requiredScopes.length ? normalized.requiredScopes : ['project:read'];
      if (Array.isArray(grantedScopes)) {
        const missing = required.filter((scope) => !normalized.grantedScopes.includes(scope));
        if (missing.length) errors.push(`MCP 所需 scope 未授予：${missing.join(', ')}`);
      } else {
        warnings.push('无法确认当前凭据的 scope，MCP 仅会挂载 Host 允许的项目服务。');
      }
    }

    const status = errors.length ? 'blocked' : warnings.length ? 'ready_with_warnings' : 'ready';
    return {
      status,
      ready: errors.length === 0,
      isReady: errors.length === 0,
      warnings,
      errors,
      blocking: errors,
      model: normalized.model,
      autoAttachMcp: normalized.autoAttachMcp,
      scopeSummary: formatLaunchWizardScopeSummary(normalized.grantedScopes, normalized.requiredScopes),
    };
  }

  function formatLaunchWizardResult(response = {}, action = 'start') {
    const warnings = extractLaunchWarnings(response);
    const run = response?.run && typeof response.run === 'object' ? response.run : null;
    const processId = String(response?.process_id ?? response?.processId ?? '').trim();
    return {
      ok: true,
      action: action === 'restart' ? 'restart' : 'start',
      status: String(run?.status || 'starting'),
      label: action === 'restart' ? 'Run 已重启' : 'Run 已启动',
      processId,
      run,
      warnings,
    };
  }

  function clearLaunchWizardState(previous = {}) {
    return {
      ...previous,
      launchWizardRunId: null,
      launchWizardModel: '',
      launchWizardCommandOverride: '',
      launchWizardAutoAttachMcp: false,
      launchWizardReadiness: null,
      launchWizardResult: null,
      launchWizardError: '',
      launchWizardSubmitting: false,
    };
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
    TASK_STATUS_FILTERS,
    MERGE_POLICY_LABELS,
    MERGE_DECISION_LABELS,
    ADAPTER_DEFINITIONS,
    ADAPTER_STATUS_LABELS,
    DISPATCH_RECEIPT_CODE_LABELS,
    DISPATCH_RECEIPT_CODES,
    buildMessageQuery,
    applyMessagePage,
    unreadLabel,
    preserveScrollAfterPrepend,
    adapterStatusLabel,
    formatMergePolicy,
    normalizeMergePolicy,
    resolveEffectiveMergePolicy,
    formatEffectiveMergePolicy,
    formatMergeDecision,
    formatMergeEvaluation,
    formatProjectToolsSummary,
    formatToolsSummary,
    normalizeRunMcpConfig,
    formatRunMcpCommand,
    formatMcpCommand: formatRunMcpCommand,
    runMcpScopes,
    formatRunMcpScopeSummary,
    formatRunMcpJson,
    commandPaletteScore,
    filterCommandPaletteItems,
    filterCommandPalette: filterCommandPaletteItems,
    formatAdapterProbe,
    filterProjectMessages,
    taskStatusFilter,
    taskStatusGroup,
    taskStatusFilterCounts,
    taskStatusCounts: taskStatusFilterCounts,
    filterTasks,
    filterProjectTasks: filterTasks,
    parseBotMentionSegments,
    parseMentions: parseBotMentionSegments,
    formatProjectMessageTime,
    formatProjectMessage,
    formatDeliveryStatus,
    formatHumanDecisionStatus,
    formatMessageDeliveryStatus,
    formatDispatchReceiptCode,
    formatRequestIdSummary,
    formatDispatchReceiptSummary,
    normalizeDispatchReceipt,
    normalizeDispatchReceipts,
    mergeCollaborationDeliveries,
    formatOperationStatus,
    redactSensitiveText,
    sanitizeDecisionText,
    safeDecisionOptions,
    normalizeHumanDecision,
    mergeHumanDecisions,
    mergeHumanDecisionEvent,
    buildHumanDecisionMutation,
    buildDecisionMutationRequest,
    refreshHumanDecisionAfterConflict,
    resolveDecisionConflict,
    normalizeEventCursor,
    eventCursorBounds,
    classifyEventCursor,
    resolveEventCursor,
    seedEventStreamState,
    mergeEventStreamState,
    snapshotEventCursor,
    eventReconnectDelay,
    nextEventReconnectBackoff,
    resetEventReconnectBackoff,
    emptyCollaborationState,
    applyCollaborationEvent,
    reduceCollaborationState,
    seedCollaborationState,
    mergeCollaborationEvents,
    buildCollaborationCards,
    buildCollaborationSummary,
    buildProjectHomeSummary,
    selectCollaborationCards,
    buildDeliveryRetryRequest,
    buildRetryRequest,
    buildSafeRetryRequest,
    formatScheduleResultSummary,
    buildSoulTemplate,
    soulTemplateForRole: buildSoulTemplate,
    SOUL_TEMPLATES,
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
    clearProjectMessagesState,
    clearHostScopedState,
    formatBotMemorySearchHit,
    formatBotMemorySearchResults,
    formatBotMemoryNoteSummary,
    formatBotMemoryNotesSummary,
    extractLaunchWarnings,
    normalizeLaunchWizardOptions,
    buildLaunchRequest,
    formatLaunchWizardScopeSummary,
    assessLaunchReadiness,
    formatLaunchWizardResult,
    clearLaunchWizardState,
    formatEventReason,
  };
});
