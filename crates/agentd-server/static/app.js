(() => {
  'use strict';

  const STORAGE_KEY = 'agentd.web.hosts.v1';
  const ACTIVE_HOST_KEY = 'agentd.web.active_host.v1';
  const ACTIVE_PROJECT_KEY = 'agentd.web.active_project.v1';
  const COMPACT_MODE_KEY = 'agentd.web.compact_mode.v1';
  const SCOPES = ['host:read', 'project:read', 'project:write', 'task:write', 'run:control', 'terminal:operate', 'file:read', 'file:write'];
  const MAX_WORKTREE_DIFF_BYTES = 256 * 1024;

  const $ = (id) => document.getElementById(id);
  const state = {
    hosts: loadHosts(),
    activeHostId: localStorage.getItem(ACTIVE_HOST_KEY) || 'local',
    activeProjectId: localStorage.getItem(ACTIVE_PROJECT_KEY) || null,
    compactMode: localStorage.getItem(COMPACT_MODE_KEY) === 'true',
    data: null,
    hello: null,
    adapterProbe: null,
    adapterProbeHostId: null,
    adapterProbeLoading: false,
    adapterProbeRequest: 0,
    adapterProbeError: '',
    hostLoadRequest: 0,
    loading: false,
    timer: null,
    eventSocket: null,
    eventHostId: null,
    eventReconnectTimer: null,
    eventCursor: 0,
    eventReconnectAttempts: 0,
    eventSeenKeys: [],
    eventRecoveryStatus: '',
    eventRecoveryRequest: 0,
    eventRecoveryPromise: null,
    eventStreamGeneration: 0,
    eventEnsureRequest: 0,
    refreshTimer: null,
    terminalSocket: null,
    terminalRunId: null,
    terminalAfter: 0,
    terminalShouldReconnect: false,
    terminalReconnectTimer: null,
    terminalDecoder: new TextDecoder(),
    chatRunId: null,
    chatMessageIds: new Set(),
    chatSourceSequences: new Set(),
    chatLiveAgent: null,
    chatHistoryCursor: null,
    chatHistoryHasMore: false,
    chatSearch: '',
    chatHistoryLoading: false,
    chatUnreadCount: 0,
    filesPath: '',
    filesProjectId: null,
    filesEntries: [],
    activeFilePath: null,
    activeFileHash: null,
    selectedFilePaths: new Set(),
    projectMessagesHostId: null,
    projectMessagesProjectId: null,
    projectMessages: [],
    projectMessagesFilterTaskId: '',
    projectMessagesLoading: false,
    projectMessagesError: '',
    projectMessagesRequest: 0,
    projectDeliveries: [],
    projectDeliveriesHostId: null,
    projectDeliveriesProjectId: null,
    projectDeliveriesLoading: false,
    projectDeliveriesError: '',
    projectDeliveriesRequest: 0,
    deliveryRetryPending: {},
    collaborationState: {
      deliveries: {},
      decisions: {},
      operations: {},
      taskDeliveries: {},
      deliveryTransitions: [],
      seenEventKeys: [],
      lastSequence: 0,
    },
    decisionRecords: [],
    decisionHostId: null,
    decisionProjectId: null,
    decisionLoading: false,
    decisionError: '',
    decisionRequest: 0,
    decisionActionErrors: {},
    decisionMutationPending: {},
    decisionMutationRequests: {},
    operationRetryIntents: {},
    operationRetryLoading: {},
    taskFilterStatus: 'all',
    taskFilterQuery: '',
    taskFilterBotId: '',
    taskDependencies: {},
    taskDependenciesLoading: {},
    taskDependenciesErrors: {},
    taskDependenciesRequestIds: {},
    taskDependenciesRequest: 0,
    scheduleResult: null,
    scheduleError: '',
    scheduleLoading: false,
    scheduleRequest: 0,
    projectPolicySaving: false,
    projectPolicyRequest: 0,
    projectTools: [],
    toolsProjectId: null,
    toolsHostId: null,
    toolsLoading: false,
    toolsError: '',
    toolsRequest: 0,
    mergeEvaluations: {},
    mergeEvaluationLoading: {},
    mergePolicySelections: {},
    mergeEvaluationRequest: 0,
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
    diffHostId: null,
    diffProjectId: null,
    diffWorktreeId: null,
    diffData: null,
    diffLoading: false,
    diffError: '',
    diffRequest: 0,
    botMemoryHostId: null,
    botMemoryProjectId: null,
    selectedBotId: null,
    botMemoryPanelOpen: false,
    botMemoryLoading: false,
    botMemoryError: '',
    botMemoryConflict: false,
    botMemoryRequest: 0,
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
    botMemorySearchRequest: 0,
    botMemoryNoteTopic: '',
    botMemoryNoteContent: '',
    botMemoryNoteVersion: null,
    botMemoryNoteExists: false,
    botMemoryNoteLoading: false,
    botMemoryNoteError: '',
    botMemoryNoteRequest: 0,
    mcpConfig: null,
    mcpConfigHostId: null,
    mcpConfigProjectId: null,
    mcpConfigRunId: null,
    mcpConfigLoading: false,
    mcpConfigError: '',
    mcpConfigRequest: 0,
    commandPaletteOpen: false,
    commandPaletteQuery: '',
    commandPaletteSelected: 0,
    commandPaletteItems: [],
    commandPaletteReturnFocus: null,
    taskRetryPending: false,
    noticeLockUntil: 0,
  };

  function defaultHost() {
    return { id: 'local', name: '本机 Host', url: window.location.origin, token: '', clientId: '', online: false };
  }

  function loadHosts() {
    try {
      const stored = JSON.parse(localStorage.getItem(STORAGE_KEY) || '[]');
      const hosts = Array.isArray(stored) ? stored.filter((host) => host && host.id && host.url) : [];
      if (!hosts.some((host) => host.id === 'local')) hosts.unshift(defaultHost());
      return hosts;
    } catch (_) {
      return [defaultHost()];
    }
  }

  function saveState() {
    localStorage.setItem(STORAGE_KEY, JSON.stringify(state.hosts));
    localStorage.setItem(ACTIVE_HOST_KEY, state.activeHostId);
    if (state.activeProjectId) localStorage.setItem(ACTIVE_PROJECT_KEY, state.activeProjectId);
  }

  function normalizeBaseUrl(raw) {
    const url = new URL(raw.trim());
    if (url.protocol !== 'http:' && url.protocol !== 'https:') throw new Error('主机地址必须使用 HTTP 或 HTTPS');
    url.hash = '';
    url.search = '';
    let value = url.toString().replace(/\/$/, '');
    if (value.endsWith('/api/v1')) value = value.slice(0, -7);
    return value;
  }

  function parseInvitation(raw) {
    const url = new URL(raw.trim());
    const token = url.hash ? url.hash.slice(1) : '';
    url.hash = '';
    return { baseUrl: normalizeBaseUrl(url.toString()), bootstrapToken: token };
  }

  function apiUrl(host, path) {
    return `${host.url.replace(/\/$/, '')}/api/v1${path}`;
  }

  async function request(host, path, options = {}) {
    const headers = new Headers(options.headers || {});
    if (host.token) headers.set('Authorization', `Bearer ${host.token}`);
    if (options.body !== undefined && !headers.has('content-type')) headers.set('content-type', 'application/json');
    const response = await fetch(apiUrl(host, path), { ...options, headers });
    const text = await response.text();
    let body = null;
    if (text) {
      try { body = JSON.parse(text); } catch (_) { body = text; }
    }
    if (!response.ok) {
      const message = body && typeof body === 'object' && body.error ? body.error : `${response.status} ${response.statusText}`;
      const error = new Error(message);
      error.status = response.status;
      throw error;
    }
    return body;
  }

  async function exchangePairing(baseUrl, bootstrapToken, name) {
    const response = await fetch(`${baseUrl.replace(/\/$/, '')}/api/v1/pair/exchange`, {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ protocol: 1, bootstrap_token: bootstrapToken, client_name: name, requested_scopes: SCOPES }),
    });
    const body = await response.json().catch(() => ({}));
    if (!response.ok) throw new Error(body.error || '配对失败');
    return body;
  }

  async function pairLocal(host) {
    const previousToken = host.token;
    const response = await fetch(apiUrl(host, '/pair/create'), {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ client_name: 'agentd-web', requested_scopes: SCOPES, expires_in_secs: 300 }),
    });
    const body = await response.json().catch(() => ({}));
    if (!response.ok) throw new Error(body.error || '本机配对失败，请手动填写 Bearer Token');
    const invitation = parseInvitation(body.invitation);
    const exchanged = await exchangePairing(invitation.baseUrl, invitation.bootstrapToken, 'agentd-web');
    host.url = invitation.baseUrl;
    host.token = exchanged.refresh_token;
    host.clientId = exchanged.client_id;
    host.grantedScopes = exchanged.granted_scopes || [];
    if (previousToken !== host.token) clearAdapterProbe('Host 已重新配对，正在重新探测适配器。');
    saveState();
  }

  function activeHost() {
    return state.hosts.find((host) => host.id === state.activeHostId) || state.hosts[0];
  }

  function hasGrantedScope(scope) {
    const scopes = activeHost()?.grantedScopes;
    return !Array.isArray(scopes) || scopes.includes(scope);
  }

  function canWriteFiles() {
    return hasGrantedScope('file:write');
  }

  function showNotice(message, error = false) {
    if (!message && Number(state.noticeLockUntil || 0) > Date.now()) return;
    state.noticeLockUntil = 0;
    const notice = $('notice');
    notice.hidden = !message;
    notice.textContent = message || '';
    notice.classList.toggle('error', error);
  }

  function setConnection(status, error = false) {
    const element = $('connection-state');
    element.textContent = status;
    element.className = `status-pill ${error ? 'error' : status === '已连接' ? 'ok' : ''}`;
    renderTopStatus();
  }

  function globalUnreadRunCount() {
    return Object.values(state.data?.unread_counts || {}).reduce((total, count) => total + Math.max(0, Number(count) || 0), 0);
  }

  function renderTopStatus() {
    const hostBadge = $('host-status');
    const unreadBadge = $('global-unread');
    const host = activeHost();
    if (hostBadge) {
      const online = Boolean(host?.online && $('connection-state')?.textContent === '已连接');
      hostBadge.className = `status-pill ${online ? 'ok' : host?.error ? 'error' : ''}`;
      hostBadge.textContent = host ? `${host.name} · ${online ? '在线' : '离线'}` : 'Host 未选择';
    }
    if (unreadBadge) {
      const count = globalUnreadRunCount();
      unreadBadge.hidden = count === 0;
      unreadBadge.className = `status-pill${count ? ' error' : ''}`;
      unreadBadge.textContent = count ? `Run 未读 ${count}` : '';
    }
    renderCompactMode();
  }

  function renderCompactMode() {
    document.body.classList.toggle('compact-mode', Boolean(state.compactMode));
    const button = $('compact-mode-toggle');
    if (!button) return;
    button.setAttribute('aria-pressed', String(Boolean(state.compactMode)));
    button.textContent = state.compactMode ? '紧凑视图：开' : '紧凑视图：关';
  }

  function toggleCompactMode() {
    state.compactMode = !state.compactMode;
    localStorage.setItem(COMPACT_MODE_KEY, String(state.compactMode));
    renderCompactMode();
  }

  function escapeHtml(value) {
    return String(value ?? '').replace(/[&<>'"]/g, (character) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', "'": '&#39;', '"': '&quot;' }[character]));
  }

  function chatStateApi() {
    return globalThis.AgentdChatState || {};
  }

  function eventRecoveryMessage(signal = 'snapshot') {
    if (signal === 'stale') return '事件游标已过期，正在从 Host 快照恢复。';
    if (signal === 'future') return '事件游标超出 Host 当前范围，正在从 Host 快照恢复。';
    return '事件流需要恢复，正在从 Host 快照重新同步。';
  }

  function setEventRecoveryStatus(message = '', error = false) {
    state.eventRecoveryStatus = String(message || '');
    if (message) showNotice(state.eventRecoveryStatus, error);
    else if (!state.loading) showNotice('');
  }

  function snapshotCursor(snapshot = {}) {
    const formatter = chatStateApi();
    if (typeof formatter.snapshotEventCursor === 'function') return formatter.snapshotEventCursor(snapshot);
    const value = Number(snapshot?.last_event_seq ?? snapshot?.snapshot_seq ?? 0);
    return Number.isFinite(value) ? Math.max(0, Math.floor(value)) : 0;
  }

  function rebuildStateFromHostSnapshot(snapshot = {}) {
    const formatter = chatStateApi();
    const source = snapshot && typeof snapshot === 'object' ? snapshot : {};
    const cursor = snapshotCursor(source);
    const stream = typeof formatter.seedEventStreamState === 'function'
      ? formatter.seedEventStreamState(source.events, 0)
      : { events: Array.isArray(source.events) ? source.events.slice() : [], seenEventKeys: [] };
    state.data = { ...source, events: stream.events };
    state.eventCursor = cursor;
    state.eventSeenKeys = Array.isArray(stream.seenEventKeys) ? stream.seenEventKeys.slice() : [];
    const snapshotLast = Number(source.last_event_seq);
    state.data.last_event_seq = Number.isFinite(snapshotLast)
      ? Math.max(0, Math.floor(snapshotLast), cursor)
      : cursor;
    if (typeof formatter.seedCollaborationState === 'function') {
      state.collaborationState = formatter.seedCollaborationState(
        state.data.events,
        state.data.tasks || [],
        state.projectDeliveries || [],
        Object.values(state.collaborationState?.deliveryReceipts || {}),
      );
    }
    return state.data;
  }

  function appendEventFromStream(event) {
    if (!state.data || !event) return false;
    const formatter = chatStateApi();
    const previous = {
      events: state.data.events || [],
      cursor: state.eventCursor || 0,
      seenEventKeys: state.eventSeenKeys || [],
    };
    const merged = typeof formatter.mergeEventStreamState === 'function'
      ? formatter.mergeEventStreamState(previous, event)
      : { ...previous, events: [...previous.events, event], cursor: Number(event.sequence || previous.cursor), accepted: true };
    state.eventSeenKeys = Array.isArray(merged.seenEventKeys) ? merged.seenEventKeys.slice() : state.eventSeenKeys;
    if (!merged.accepted) return false;
    state.data.events = merged.events;
    state.eventCursor = Math.max(Number(state.eventCursor || 0), Number(merged.cursor || 0));
    state.data.last_event_seq = Math.max(Number(state.data.last_event_seq || 0), state.eventCursor);
    return true;
  }

  function eventCursorSignal(packet = {}, currentCursor = 0) {
    const value = packet && typeof packet === 'object' ? packet : {};
    const type = String(value.type || '').trim().toLowerCase();
    const knownType = {
      'events.cursor_stale': 'stale',
      'events.cursor_too_old': 'stale',
      'events.cursor_future': 'future',
      'events.cursor_ahead': 'future',
    }[type];
    if (knownType) return knownType;
    const status = String(value.cursor_status || value.cursorStatus || value.cursor?.status || '').trim().toLowerCase();
    if (status === 'stale' || status === 'expired' || status === 'too_old') return 'stale';
    if (status === 'future' || status === 'ahead') return 'future';
    const reason = String(value.snapshot_reason || value.snapshotReason || value.cursor_reason || value.reason || '').trim().toLowerCase();
    if (reason.includes('too_old') || reason.includes('stale') || reason.includes('expired')) return 'stale';
    if (reason.includes('ahead') || reason.includes('future')) return 'future';
    if (value.snapshot_required === true || type === 'events.snapshot_required') {
      const formatter = chatStateApi();
      if (typeof formatter.classifyEventCursor === 'function') {
        const hasBounds = ['oldest_event_seq', 'oldestEventSeq', 'event_floor', 'eventFloor', 'last_event_seq', 'lastEventSeq', 'event_ceiling', 'eventCeiling']
          .some((key) => value[key] !== undefined && value[key] !== null);
        const after = value.after ?? value.cursor?.value ?? value.cursor ?? (hasBounds ? currentCursor : null);
        if (hasBounds && after !== undefined && after !== null) {
          const classification = formatter.classifyEventCursor(after, value);
          if (classification === 'stale' || classification === 'future') return classification;
        }
      }
      return 'snapshot';
    }
    const errorCode = String(value.error?.code || value.code || '').trim().toLowerCase();
    const errorText = typeof value.error === 'string' ? value.error.trim().toLowerCase() : '';
    if (errorCode.includes('cursor_too_old') || errorCode.includes('cursor_stale')
      || errorText.includes('cursor_too_old') || errorText.includes('cursor_stale')) return 'stale';
    if (errorCode.includes('cursor_ahead') || errorCode.includes('cursor_future')
      || errorText.includes('cursor_ahead') || errorText.includes('cursor_future')) return 'future';
    return '';
  }

  const MERGE_POLICY_VALUES = [
    ['manual', 'manual · 手动'],
    ['auto_after_tests', 'auto_after_tests · 测试通过后自动'],
    ['auto_after_review', 'auto_after_review · 审阅通过后自动'],
    ['coordinator_decides', 'coordinator_decides · Coordinator 决定'],
  ];

  function mergePolicyOptions(selected, includeInherited = false, inheritedLabel = '继承项目默认') {
    const options = includeInherited
      ? [[ '', inheritedLabel ], ...MERGE_POLICY_VALUES]
      : MERGE_POLICY_VALUES;
    return options.map(([value, label]) => `<option value="${escapeHtml(value)}" ${selected === value ? 'selected' : ''}>${escapeHtml(label)}</option>`).join('');
  }

  function effectiveMergePolicyDetails(project, task) {
    const formatter = chatStateApi().formatEffectiveMergePolicy;
    if (formatter) return formatter(project, task);
    const override = task?.merge_policy_override;
    const policy = override || project?.merge_policy || 'manual';
    return { policy, label: policy, inherited: !override };
  }

  function adapterProbePermissionMessage(error) {
    if (error?.status === 401) return '无法探测适配器：当前 Host 凭据无效或已过期，请重新配对。';
    if (error?.status === 403) return '无法探测适配器：当前凭据缺少 host:read 权限。请使用包含 host:read 的配对邀请。';
    return `适配器探测失败：${error?.message || '未知错误'}`;
  }

  function clearAdapterProbe(message = '连接 Host 后探测适配器。') {
    state.adapterProbe = null;
    state.adapterProbeHostId = null;
    state.adapterProbeError = message;
    state.adapterProbeLoading = false;
    renderAdapterProbe();
  }

  function renderAdapterProbe() {
    const panel = $('adapter-panel');
    const status = $('adapter-probe-state');
    const list = $('adapter-probe-list');
    if (!panel || !status || !list) return;
    const host = activeHost();
    panel.dataset.hostId = state.adapterProbeHostId === host?.id ? host.id : '';
    if (state.adapterProbeLoading && state.adapterProbeHostId === host?.id) {
      status.className = 'adapter-probe-state';
      status.textContent = '正在探测当前 Host 的适配器…';
      list.innerHTML = '';
      return;
    }
    if (state.adapterProbeHostId !== host?.id || !Array.isArray(state.adapterProbe)) {
      status.className = `adapter-probe-state${state.adapterProbeError ? ' error' : ''}`;
      status.textContent = state.adapterProbeError || '连接 Host 后探测适配器。';
      list.innerHTML = '';
      return;
    }
    status.className = 'adapter-probe-state';
    status.textContent = `已加载 ${state.adapterProbe.length} 类适配器 · ${host.name}`;
    list.innerHTML = state.adapterProbe.map((report) => {
      const capability = (enabled, label) => `<span class="adapter-capability ${enabled ? 'ok' : 'muted'}">${enabled ? '✓' : '—'} ${label}</span>`;
      const command = report.requestedProgram || report.resolvedPath
        ? `命令 ${escapeHtml(report.requestedProgram || report.resolvedPath)}`
        : '未配置命令';
      const resolved = report.resolvedPath && report.resolvedPath !== report.requestedProgram
        ? ` · ${escapeHtml(report.resolvedPath)}`
        : '';
      return `<article class="adapter-card" data-adapter-kind="${escapeHtml(report.kind)}" data-adapter-status="${escapeHtml(report.status)}">
        <div class="adapter-card-heading"><strong>${escapeHtml(report.displayName)}</strong><span class="adapter-status ${escapeHtml(report.status)}">${escapeHtml(report.statusLabel)} · ${escapeHtml(report.status)}</span></div>
        <div class="adapter-card-meta">${command}${resolved} · 版本 ${escapeHtml(report.versionLabel)}</div>
        <div class="adapter-card-capabilities">${capability(report.supportsPty, 'PTY')}${capability(report.supportsCliPrompt, 'CLI prompt')}${capability(report.supportsStdinPrompt, 'stdin prompt')}${capability(report.supportsResize, '调整大小')}</div>
        <div class="adapter-card-diagnostic">${escapeHtml(report.diagnostic)}</div>
      </article>`;
    }).join('');
  }

  async function loadAdapterProbe(checkVersion = false) {
    const host = activeHost();
    if (!host) {
      clearAdapterProbe('没有选中的 Host。');
      return;
    }
    if (!hasGrantedScope('host:read')) {
      clearAdapterProbe('无法探测适配器：当前凭据缺少 host:read 权限。请重新配对。');
      return;
    }
    const requestId = (state.adapterProbeRequest || 0) + 1;
    state.adapterProbeRequest = requestId;
    state.adapterProbeLoading = true;
    state.adapterProbeError = '';
    renderAdapterProbe();
    try {
      const query = new URLSearchParams({ check_version: checkVersion ? 'true' : 'false' });
      const response = await request(host, `/agents/probe?${query}`);
      if (activeHost()?.id !== host.id || state.adapterProbeRequest !== requestId) return;
      const formatter = chatStateApi().formatAdapterProbe;
      state.adapterProbe = formatter ? formatter(response) : (response?.agents || []);
      state.adapterProbeHostId = host.id;
      state.adapterProbeError = '';
    } catch (error) {
      if (activeHost()?.id !== host.id || state.adapterProbeRequest !== requestId) return;
      state.adapterProbe = null;
      state.adapterProbeHostId = null;
      state.adapterProbeError = adapterProbePermissionMessage(error);
    } finally {
      if (state.adapterProbeRequest === requestId) {
        state.adapterProbeLoading = false;
        renderAdapterProbe();
      }
    }
  }

  function renderHosts() {
    const select = $('host-select');
    const list = $('host-list');
    select.innerHTML = state.hosts.map((host) => `<option value="${escapeHtml(host.id)}">${escapeHtml(host.name)}</option>`).join('');
    select.value = state.activeHostId;
    list.innerHTML = state.hosts.map((host) => `<div class="host-item ${host.id === state.activeHostId ? 'active' : ''}" data-host-id="${escapeHtml(host.id)}"><div><strong>${escapeHtml(host.name)}</strong><small>${escapeHtml(host.url)}</small></div><span class="host-actions"><span class="host-dot ${host.online ? 'ok' : host.error ? 'error' : ''}"></span>${host.id !== 'local' ? `<button class="host-action" data-host-action="retry" data-host-id="${escapeHtml(host.id)}" title="重新连接" type="button">↻</button><button class="host-action danger" data-host-action="remove" data-host-id="${escapeHtml(host.id)}" title="从浏览器移除" type="button">×</button>` : ''}</span></div>`).join('');
    list.querySelectorAll('.host-item').forEach((item) => item.addEventListener('click', (event) => {
      const action = event.target.closest('[data-host-action]');
      if (action) {
        event.stopPropagation();
        if (action.dataset.hostAction === 'retry') retryHost(action.dataset.hostId);
        if (action.dataset.hostAction === 'remove') removeHost(action.dataset.hostId);
        return;
      }
      switchHost(item.dataset.hostId);
    }));
    renderTopStatus();
  }

  function renderHostSummary() {
    const host = state.hello || state.data?.host;
    $('host-summary').innerHTML = host ? `<span class="eyebrow">主机信息</span><h3>${escapeHtml(host.name)}</h3><p>${escapeHtml(host.hostname)} · ${escapeHtml(host.platform)}</p><p class="muted">ID ${escapeHtml(host.id)}</p>` : '<p class="no-data">连接主机后显示主机信息。</p>';
    renderTopStatus();
  }

  function selectedProject() {
    return state.data?.projects?.find((project) => project.id === state.activeProjectId) || state.data?.projects?.[0] || null;
  }

  function clearProjectScopedState() {
    const collaborationClearer = chatStateApi().clearProjectMessagesState;
    if (collaborationClearer) Object.assign(state, collaborationClearer(state));
    else {
      state.projectMessagesHostId = null;
      state.projectMessagesProjectId = null;
      state.projectMessages = [];
      state.projectMessagesFilterTaskId = '';
      state.projectMessagesLoading = false;
      state.projectMessagesError = '';
      state.projectMessagesRequest = Number(state.projectMessagesRequest || 0) + 1;
      state.projectDeliveries = [];
      state.projectDeliveriesHostId = null;
      state.projectDeliveriesProjectId = null;
      state.projectDeliveriesLoading = false;
      state.projectDeliveriesError = '';
      state.projectDeliveriesRequest = Number(state.projectDeliveriesRequest || 0) + 1;
      state.deliveryRetryPending = {};
      state.decisionRecords = [];
      state.decisionHostId = null;
      state.decisionProjectId = null;
      state.decisionLoading = false;
      state.decisionError = '';
      state.decisionRequest = Number(state.decisionRequest || 0) + 1;
      state.decisionActionErrors = {};
      state.decisionMutationPending = {};
      state.decisionMutationRequests = {};
      state.taskDependencies = {};
      state.taskDependenciesLoading = {};
      state.taskDependenciesErrors = {};
      state.taskDependenciesRequestIds = {};
      state.taskDependenciesRequest = Number(state.taskDependenciesRequest || 0) + 1;
      state.scheduleResult = null;
      state.scheduleError = '';
      state.scheduleLoading = false;
      state.scheduleRequest = Number(state.scheduleRequest || 0) + 1;
      state.projectPolicySaving = false;
      state.projectPolicyRequest = Number(state.projectPolicyRequest || 0) + 1;
      state.taskFilterStatus = 'all';
      state.taskFilterQuery = '';
      state.taskFilterBotId = '';
    }
    state.projectTools = [];
    state.toolsProjectId = null;
    state.toolsHostId = null;
    state.toolsLoading = false;
    state.toolsError = '';
    state.toolsRequest = Number(state.toolsRequest || 0) + 1;
    state.mergeEvaluations = {};
    state.mergeEvaluationLoading = {};
    state.mergePolicySelections = {};
    state.mergeEvaluationRequest = Number(state.mergeEvaluationRequest || 0) + 1;
    const launchWizardClearer = chatStateApi().clearLaunchWizardState;
    if (launchWizardClearer) Object.assign(state, launchWizardClearer(state));
    else {
      state.launchWizardRunId = null;
      state.launchWizardModel = '';
      state.launchWizardCommandOverride = '';
      state.launchWizardAutoAttachMcp = false;
      state.launchWizardReadiness = null;
      state.launchWizardResult = null;
      state.launchWizardError = '';
      state.launchWizardSubmitting = false;
    }
    closeLaunchWizard();
    if ($('coordinator-auto-worktree')) $('coordinator-auto-worktree').checked = true;
    if ($('coordinator-base-branch')) $('coordinator-base-branch').value = '';
    clearMcpConfigState();
    clearBotMemoryState();
    renderProjectTools();
    renderNeedsYou(null);
    renderProjectMessages();
  }

  function clearBotMemoryState() {
    const clearer = chatStateApi().clearBotMemoryState;
    if (clearer) Object.assign(state, clearer(state));
    else {
      state.botMemoryHostId = null;
      state.botMemoryProjectId = null;
      state.selectedBotId = null;
      state.botMemoryPanelOpen = false;
      state.botMemoryLoading = false;
      state.botMemoryError = '';
      state.botMemoryConflict = false;
      state.botMemoryRequest = Number(state.botMemoryRequest || 0) + 1;
      state.botSoulMarkdown = '';
      state.botSoulVersion = null;
      state.botMemoryMarkdown = '';
      state.botMemoryVersion = null;
      state.botMemoryNotes = [];
      state.botMemoryNotesLoading = false;
      state.botMemoryNotesError = '';
      state.botMemorySearch = '';
      state.botMemorySearchHits = [];
      state.botMemorySearchLoading = false;
      state.botMemorySearchError = '';
      state.botMemorySearchRequest = Number(state.botMemorySearchRequest || 0) + 1;
      state.botMemoryNoteTopic = '';
      state.botMemoryNoteContent = '';
      state.botMemoryNoteVersion = null;
      state.botMemoryNoteExists = false;
      state.botMemoryNoteLoading = false;
      state.botMemoryNoteError = '';
      state.botMemoryNoteRequest = Number(state.botMemoryNoteRequest || 0) + 1;
    }
    renderBotMemoryPanel();
  }

  function clearMcpConfigState() {
    state.mcpConfig = null;
    state.mcpConfigHostId = null;
    state.mcpConfigProjectId = null;
    state.mcpConfigRunId = null;
    state.mcpConfigLoading = false;
    state.mcpConfigError = '';
    state.mcpConfigRequest = Number(state.mcpConfigRequest || 0) + 1;
    renderMcpConfig();
  }

  function mcpConfigIsCurrent(host, project, runId, requestId = state.mcpConfigRequest) {
    return state.mcpConfigRequest === requestId
      && state.mcpConfigHostId === host?.id
      && state.mcpConfigProjectId === project?.id
      && state.mcpConfigRunId === runId
      && activeHost()?.id === host?.id
      && selectedProject()?.id === project?.id;
  }

  function runMcpConfigErrorMessage(error) {
    if (error?.status === 401) return '无法读取 MCP 配置：当前 Host 凭据无效或已过期。';
    if (error?.status === 403) return '无法读取 MCP 配置：当前凭据缺少 run:control 权限。';
    return error?.message || '未知错误';
  }

  function renderMcpConfig() {
    const dialog = $('mcp-config-dialog');
    const stateElement = $('mcp-config-state');
    const details = $('mcp-config-details');
    const config = state.mcpConfig;
    if (!dialog || !stateElement || !details) return;
    const host = activeHost();
    const project = selectedProject();
    const scoped = state.mcpConfigHostId === host?.id && state.mcpConfigProjectId === project?.id;
    const visible = Boolean(config && scoped);
    const hasContext = Boolean(scoped && state.mcpConfigRunId);
    if (!hasContext && !state.mcpConfigLoading && dialog.open) dialog.close();
    stateElement.className = `mcp-config-state${state.mcpConfigError ? ' error' : ''}`;
    stateElement.textContent = state.mcpConfigLoading
      ? '正在读取这个 Run 的专属 MCP 配置…'
      : state.mcpConfigError
        ? `加载失败：${state.mcpConfigError}`
        : visible
          ? '配置可安全复制给当前 Run 使用的 Agent CLI。'
          : '选择 Run 后加载配置。';
    details.hidden = !visible;
    const copyJson = $('mcp-config-copy-json');
    const copyCommand = $('mcp-config-copy-command');
    if (!visible) {
      ['mcp-config-run', 'mcp-config-role', 'mcp-config-scopes', 'mcp-config-command', 'mcp-config-args'].forEach((id) => {
        const element = $(id);
        if (element) element.textContent = '';
      });
    } else {
      const formatter = chatStateApi();
      const normalized = formatter.normalizeRunMcpConfig ? formatter.normalizeRunMcpConfig(config) : config;
      $('mcp-config-run').textContent = normalized.runId || state.mcpConfigRunId || '';
      $('mcp-config-role').textContent = normalized.role || '未声明';
      $('mcp-config-scopes').textContent = formatter.formatRunMcpScopeSummary
        ? formatter.formatRunMcpScopeSummary(config)
        : '未声明';
      $('mcp-config-command').textContent = formatter.formatRunMcpCommand
        ? formatter.formatRunMcpCommand(config)
        : [normalized.command, ...(normalized.args || [])].join(' ');
      $('mcp-config-args').textContent = JSON.stringify(normalized.args || [], null, 2);
    }
    const disabled = !visible || state.mcpConfigLoading;
    if (copyJson) copyJson.disabled = disabled;
    if (copyCommand) copyCommand.disabled = disabled;
  }

  async function copyPlainText(value) {
    const text = String(value ?? '');
    if (!text) return false;
    if (navigator.clipboard?.writeText) {
      await navigator.clipboard.writeText(text);
      return true;
    }
    const textarea = document.createElement('textarea');
    textarea.value = text;
    textarea.setAttribute('readonly', '');
    textarea.style.position = 'fixed';
    textarea.style.opacity = '0';
    document.body.appendChild(textarea);
    textarea.select();
    const copied = document.execCommand?.('copy') || false;
    textarea.remove();
    return copied;
  }

  async function copyMcpConfig(kind) {
    const config = state.mcpConfig;
    if (!config) return;
    const formatter = chatStateApi();
    const value = kind === 'json'
      ? (formatter.formatRunMcpJson ? formatter.formatRunMcpJson(config) : JSON.stringify(config, null, 2))
      : (formatter.formatRunMcpCommand ? formatter.formatRunMcpCommand(config) : [config.command, ...(config.args || [])].join(' '));
    try {
      const copied = await copyPlainText(value);
      showNotice(copied ? (kind === 'json' ? 'MCP JSON 已复制' : 'MCP 命令已复制') : '当前浏览器不支持复制，请手动选择文本。', !copied);
    } catch (error) {
      showNotice(`复制失败：${error?.message || '未知错误'}`, true);
    }
  }

  async function loadRunMcpConfig(runId) {
    const host = activeHost();
    const project = selectedProject();
    const run = (state.data?.runs || []).find((item) => item.id === runId && item.project_id === project?.id);
    const dialog = $('mcp-config-dialog');
    if (!host || !project || !run) return showNotice('找不到这个 Run。', true);
    if (!hasGrantedScope('run:control')) {
      state.mcpConfig = null;
      state.mcpConfigHostId = host.id;
      state.mcpConfigProjectId = project.id;
      state.mcpConfigRunId = runId;
      state.mcpConfigLoading = false;
      state.mcpConfigError = '当前凭据缺少 run:control 权限。';
      renderMcpConfig();
      if (dialog && !dialog.open) dialog.showModal();
      return;
    }
    const requestId = Number(state.mcpConfigRequest || 0) + 1;
    state.mcpConfigRequest = requestId;
    state.mcpConfigHostId = host.id;
    state.mcpConfigProjectId = project.id;
    state.mcpConfigRunId = runId;
    state.mcpConfig = null;
    state.mcpConfigLoading = true;
    state.mcpConfigError = '';
    if (dialog && !dialog.open) dialog.showModal();
    renderMcpConfig();
    try {
      const response = await request(host, `/runs/${encodeURIComponent(runId)}/mcp-config`);
      if (!mcpConfigIsCurrent(host, project, runId, requestId)) return;
      state.mcpConfig = response;
      state.mcpConfigError = '';
    } catch (error) {
      if (!mcpConfigIsCurrent(host, project, runId, requestId)) return;
      state.mcpConfig = null;
      state.mcpConfigError = runMcpConfigErrorMessage(error);
    } finally {
      if (mcpConfigIsCurrent(host, project, runId, requestId)) {
        state.mcpConfigLoading = false;
        renderMcpConfig();
      }
    }
  }

  function scrollToElement(element) {
    if (!element) return;
    element.scrollIntoView?.({ behavior: 'smooth', block: 'start' });
  }

  function commandPaletteItemsForCurrentHost() {
    const items = [];
    const projects = Array.isArray(state.data?.projects) ? state.data.projects : [];
    const bots = Array.isArray(state.data?.bots) ? state.data.bots : [];
    const tasks = Array.isArray(state.data?.tasks) ? state.data.tasks : [];
    projects.forEach((project) => items.push({
      label: `项目 · ${String(project.name || project.id)}`,
      detail: String(project.root_path || ''),
      category: '项目',
      searchText: `${project.name || ''} ${project.root_path || ''} ${project.id || ''}`,
      run: () => selectProject(project.id),
    }));
    bots.forEach((bot) => items.push({
      label: `Bot · ${String(bot.name || bot.id)} · 灵魂与记忆`,
      detail: `${String(bot.role || '未声明')} · ${String(bot.agent_kind || '')}`,
      category: 'Bot',
      searchText: `${bot.name || ''} ${bot.role || ''} ${bot.agent_kind || ''} 灵魂 记忆 memory soul`,
      run: () => {
        selectProject(bot.project_id);
        openBotMemory(bot.id);
      },
    }));
    tasks.forEach((task) => items.push({
      label: `任务 · ${String(task.title || task.id)}`,
      detail: String(task.status || ''),
      category: '任务',
      searchText: `${task.title || ''} ${task.description || ''} ${task.status || ''} ${task.id || ''}`,
      run: () => {
        selectProject(task.project_id);
        const row = [...document.querySelectorAll('[data-task-id]')].find((element) => element.dataset.taskId === task.id);
        scrollToElement(row);
      },
    }));
    const panels = [
      ['适配器探测', 'adapter-panel', '适配器 adapter probe'],
      ['群聊', 'project-messages-list', '群聊 项目消息 message chat'],
      ['文件浏览器', 'files-panel', '文件浏览器 files file browser'],
      ['Worktree Diff', 'worktree-diff-panel', 'worktree diff 代码审阅'],
    ];
    panels.forEach(([label, target, searchText]) => items.push({
      label,
      detail: '常用面板',
      category: '面板',
      searchText,
      run: () => {
        const element = $(target);
        if (label === '适配器探测' && element) loadAdapterProbe(false);
        if (label === 'Worktree Diff' && element?.hidden) showNotice('请先从 Worktree 列表选择一个 Diff。', true);
        scrollToElement(element);
      },
    }));
    return items;
  }

  function renderCommandPalette() {
    const dialog = $('command-palette-dialog');
    const input = $('command-palette-input');
    const list = $('command-palette-list');
    if (!dialog || !input || !list) return;
    if (!state.commandPaletteOpen) {
      input.removeAttribute('aria-activedescendant');
      if (dialog.open) dialog.close();
      return;
    }
    const formatter = chatStateApi().filterCommandPaletteItems;
    const allItems = commandPaletteItemsForCurrentHost();
    const items = formatter ? formatter(allItems, state.commandPaletteQuery) : allItems;
    state.commandPaletteItems = items;
    if (state.commandPaletteSelected >= items.length) state.commandPaletteSelected = Math.max(0, items.length - 1);
    if (input.value !== state.commandPaletteQuery) input.value = state.commandPaletteQuery;
    clearElement(list);
    if (!items.length) {
      input.removeAttribute('aria-activedescendant');
      const empty = document.createElement('p');
      empty.className = 'command-palette-empty';
      empty.textContent = '没有匹配的命令。';
      list.appendChild(empty);
      return;
    }
    items.forEach((item, index) => {
      const button = document.createElement('button');
      button.type = 'button';
      button.className = 'command-palette-item';
      button.id = `command-palette-option-${index}`;
      button.tabIndex = -1;
      button.setAttribute('role', 'option');
      button.setAttribute('aria-selected', String(index === state.commandPaletteSelected));
      const content = document.createElement('span');
      const label = document.createElement('strong');
      label.textContent = String(item.label || '未命名命令');
      const detail = document.createElement('small');
      detail.textContent = String(item.detail || '');
      content.append(label, detail);
      const category = document.createElement('span');
      category.textContent = String(item.category || '');
      button.append(content, category);
      button.addEventListener('mouseenter', () => {
        state.commandPaletteSelected = index;
        renderCommandPalette();
      });
      button.addEventListener('click', () => executeCommandPalette(index));
      list.appendChild(button);
    });
    const selected = list.querySelector('[aria-selected="true"]');
    if (selected) input.setAttribute('aria-activedescendant', selected.id);
    else input.removeAttribute('aria-activedescendant');
    selected?.scrollIntoView?.({ block: 'nearest' });
  }

  function openCommandPalette() {
    const dialog = $('command-palette-dialog');
    if (!dialog) return;
    if (!state.commandPaletteOpen) {
      const active = document.activeElement;
      state.commandPaletteReturnFocus = active && active !== document.body ? active : null;
    }
    state.commandPaletteOpen = true;
    state.commandPaletteQuery = '';
    state.commandPaletteSelected = 0;
    if (!dialog.open) dialog.showModal();
    renderCommandPalette();
    $('command-palette-input')?.focus();
  }

  function closeCommandPalette() {
    state.commandPaletteOpen = false;
    state.commandPaletteQuery = '';
    state.commandPaletteSelected = 0;
    state.commandPaletteItems = [];
    const returnFocus = state.commandPaletteReturnFocus;
    state.commandPaletteReturnFocus = null;
    renderCommandPalette();
    if (returnFocus && returnFocus.isConnected && typeof returnFocus.focus === 'function') {
      returnFocus.focus({ preventScroll: true });
    }
  }

  function executeCommandPalette(index = state.commandPaletteSelected) {
    const item = state.commandPaletteItems[index];
    if (!item) return;
    closeCommandPalette();
    item.run?.();
  }

  function handleCommandPaletteKeydown(event) {
    const shortcut = (event.ctrlKey || event.metaKey) && event.key.toLowerCase() === 'k';
    if (shortcut) {
      event.preventDefault();
      if (state.commandPaletteOpen) closeCommandPalette();
      else openCommandPalette();
      return;
    }
    if (!state.commandPaletteOpen) return;
    const itemCount = state.commandPaletteItems.length;
    const moveSelection = (offset) => {
      if (!itemCount) return;
      const current = Math.max(0, Math.min(state.commandPaletteSelected, itemCount - 1));
      const next = (current + offset + itemCount) % itemCount;
      if (next !== state.commandPaletteSelected) {
        state.commandPaletteSelected = next;
        renderCommandPalette();
      }
    };
    if (event.key === 'Escape') {
      event.preventDefault();
      closeCommandPalette();
    } else if (event.key === 'ArrowDown') {
      event.preventDefault();
      moveSelection(1);
    } else if (event.key === 'ArrowUp') {
      event.preventDefault();
      moveSelection(-1);
    } else if (event.key === 'PageDown') {
      event.preventDefault();
      moveSelection(5);
    } else if (event.key === 'PageUp') {
      event.preventDefault();
      moveSelection(-5);
    } else if (event.key === 'Home') {
      event.preventDefault();
      if (itemCount && state.commandPaletteSelected !== 0) {
        state.commandPaletteSelected = 0;
        renderCommandPalette();
      }
    } else if (event.key === 'End') {
      event.preventDefault();
      const last = Math.max(0, itemCount - 1);
      if (itemCount && state.commandPaletteSelected !== last) {
        state.commandPaletteSelected = last;
        renderCommandPalette();
      }
    } else if (event.key === 'Enter') {
      event.preventDefault();
      executeCommandPalette();
    }
  }

  function selectedBotForMemory() {
    const project = selectedProject();
    return state.data?.bots?.find((bot) => bot.id === state.selectedBotId && bot.project_id === project?.id) || null;
  }

  function botMemoryWriteAllowed() {
    return hasGrantedScope('project:write');
  }

  function botMemoryPath(botId, suffix = '') {
    return `/bots/${encodeURIComponent(botId)}/memory${suffix}`;
  }

  function botMemoryNotePath(botId, topic) {
    const encodedTopic = String(topic || '').trim().split('/').map((segment) => encodeURIComponent(segment)).join('/');
    return botMemoryPath(botId, `/notes/${encodedTopic}`);
  }

  function updateBotSnapshot(response, field, value) {
    const botId = response?.bot_id || state.selectedBotId;
    const bot = state.data?.bots?.find((item) => item.id === botId);
    if (!bot) return;
    if (Number.isFinite(Number(response?.version))) bot.version = Number(response.version);
    if (field) bot[field] = value;
  }

  function botMemoryIsCurrent(host, project, bot, requestId = state.botMemoryRequest) {
    return state.botMemoryRequest === requestId
      && state.botMemoryHostId === host?.id
      && state.botMemoryProjectId === project?.id
      && state.selectedBotId === bot?.id
      && activeHost()?.id === host?.id
      && selectedProject()?.id === project?.id;
  }

  function renderBotMemorySearchResults() {
    const list = $('bot-memory-search-results');
    if (!list) return;
    clearElement(list);
    const stateElement = $('bot-memory-search-state');
    if (stateElement) {
      stateElement.textContent = state.botMemorySearchLoading
        ? '正在搜索…'
        : state.botMemorySearchError
          ? `搜索失败：${state.botMemorySearchError}`
          : state.botMemorySearch
            ? `${state.botMemorySearchHits.length} 条命中`
            : '';
    }
    if (!state.botMemorySearch) return;
    if (!state.botMemorySearchLoading && !state.botMemorySearchError && !state.botMemorySearchHits.length) {
      const empty = document.createElement('p');
      empty.className = 'no-data';
      empty.textContent = '没有命中内容。';
      list.appendChild(empty);
      return;
    }
    state.botMemorySearchHits.forEach((hit) => {
      const result = document.createElement('button');
      result.type = 'button';
      result.className = 'bot-memory-search-result';
      result.dataset.botMemorySearchTopic = hit.topic || '';
      const heading = document.createElement('strong');
      heading.textContent = hit.label || `${hit.sourceLabel || '主记忆'} · 第 ${hit.lineNumber || 0} 行`;
      const snippet = document.createElement('span');
      snippet.textContent = hit.snippet || '';
      result.append(heading, snippet);
      result.addEventListener('click', () => {
        if (hit.topic) loadBotMemoryNote(hit.topic);
      });
      list.appendChild(result);
    });
  }

  function renderBotMemoryNotes() {
    const list = $('bot-memory-notes-list');
    if (!list) return;
    clearElement(list);
    if (state.botMemoryNotesLoading) {
      const loading = document.createElement('p');
      loading.className = 'no-data';
      loading.textContent = '正在加载笔记…';
      list.appendChild(loading);
      return;
    }
    if (state.botMemoryNotesError) {
      const error = document.createElement('p');
      error.className = 'no-data';
      error.textContent = `笔记列表加载失败：${state.botMemoryNotesError}`;
      list.appendChild(error);
      return;
    }
    const formatter = chatStateApi().formatBotMemoryNotesSummary;
    const summaries = formatter ? formatter({ notes: state.botMemoryNotes }) : state.botMemoryNotes;
    if (!summaries.length) {
      const empty = document.createElement('p');
      empty.className = 'no-data';
      empty.textContent = '还没有专题笔记。';
      list.appendChild(empty);
      return;
    }
    summaries.forEach((summary) => {
      const item = document.createElement('button');
      item.type = 'button';
      item.className = `bot-memory-note-item${summary.topic === state.botMemoryNoteTopic ? ' active' : ''}`;
      item.dataset.botMemoryNoteTopic = summary.topic;
      const topic = document.createElement('strong');
      topic.textContent = summary.topic;
      const preview = document.createElement('small');
      preview.textContent = `${summary.preview || '空笔记'} · version ${summary.version}`;
      item.append(topic, preview);
      item.addEventListener('click', () => loadBotMemoryNote(summary.topic));
      list.appendChild(item);
    });
  }

  function renderBotMemoryPanel() {
    const panel = $('bot-memory-panel');
    if (!panel) return;
    const bot = selectedBotForMemory();
    const project = selectedProject();
    const host = activeHost();
    const visible = Boolean(state.botMemoryPanelOpen && bot && project && host
      && state.botMemoryHostId === host.id && state.botMemoryProjectId === project.id);
    panel.hidden = !visible;
    if (!visible) {
      ['bot-memory-bot-label', 'bot-memory-state', 'bot-memory-error', 'bot-memory-readonly', 'bot-soul-version', 'bot-memory-version', 'bot-memory-note-version', 'bot-memory-search-state', 'bot-memory-note-state'].forEach((id) => {
        const element = $(id);
        if (element) element.textContent = '';
      });
      ['bot-soul-editor', 'bot-memory-editor', 'bot-memory-fact-input', 'bot-memory-search-input', 'bot-memory-note-topic', 'bot-memory-note-editor'].forEach((id) => {
        const element = $(id);
        if (element) element.value = '';
      });
      clearElement($('bot-memory-search-results'));
      clearElement($('bot-memory-notes-list'));
      return;
    }
    const writable = botMemoryWriteAllowed();
    $('bot-memory-bot-label').textContent = bot.name;
    const stateBadge = $('bot-memory-state');
    stateBadge.className = `status-pill${state.botMemoryLoading ? '' : ' ok'}`;
    stateBadge.textContent = state.botMemoryLoading ? '加载中…' : '已加载';
    const readonly = $('bot-memory-readonly');
    readonly.hidden = writable;
    readonly.textContent = writable ? '' : '当前凭据缺少 project:write，灵魂、主记忆和专题笔记以只读方式显示。';
    const error = $('bot-memory-error');
    error.hidden = !state.botMemoryError && !state.botMemoryConflict;
    error.textContent = state.botMemoryConflict
      ? '版本冲突，内容可能已被其他客户端修改。请点击“刷新最新内容”后再编辑。'
      : state.botMemoryError || '';
    $('bot-soul-version').textContent = state.botSoulVersion === null ? '' : `version ${state.botSoulVersion}`;
    $('bot-memory-version').textContent = state.botMemoryVersion === null ? '' : `version ${state.botMemoryVersion}`;
    $('bot-memory-note-version').textContent = state.botMemoryNoteExists && state.botMemoryNoteVersion !== null
      ? `version ${state.botMemoryNoteVersion}`
      : state.botMemoryNoteTopic ? '新笔记' : '';
    const setValueUnlessFocused = (id, value) => {
      const element = $(id);
      if (element && document.activeElement !== element) element.value = value;
    };
    setValueUnlessFocused('bot-soul-editor', state.botSoulMarkdown);
    setValueUnlessFocused('bot-memory-editor', state.botMemoryMarkdown);
    setValueUnlessFocused('bot-memory-note-topic', state.botMemoryNoteTopic);
    setValueUnlessFocused('bot-memory-note-editor', state.botMemoryNoteContent);
    setValueUnlessFocused('bot-memory-search-input', state.botMemorySearch);
    const disabled = !writable || state.botMemoryLoading;
    $('bot-soul-editor').disabled = disabled;
    $('bot-memory-editor').disabled = disabled;
    $('bot-memory-note-topic').disabled = disabled || state.botMemoryNoteLoading;
    $('bot-memory-note-editor').disabled = disabled || state.botMemoryNoteLoading;
    $('bot-soul-save-button').disabled = disabled;
    $('bot-memory-save-button').disabled = disabled;
    $('bot-memory-fact-input').disabled = disabled;
    $('bot-memory-fact-form').querySelector('button').disabled = disabled;
    $('bot-memory-note-new-button').disabled = disabled;
    $('bot-memory-note-load-button').disabled = state.botMemoryNoteLoading || !state.botMemoryNoteTopic.trim();
    $('bot-memory-note-save-button').disabled = disabled || state.botMemoryNoteLoading || !state.botMemoryNoteTopic.trim();
    $('bot-memory-note-delete-button').disabled = disabled || state.botMemoryNoteLoading || !state.botMemoryNoteExists;
    document.querySelectorAll('[data-soul-template]').forEach((button) => { button.disabled = disabled; });
    renderBotMemorySearchResults();
    renderBotMemoryNotes();
    const noteState = $('bot-memory-note-state');
    noteState.textContent = state.botMemoryNoteLoading
      ? '正在加载笔记…'
      : state.botMemoryNoteError || (state.botMemoryNoteExists ? '已加载，可编辑后保存。' : state.botMemoryNoteTopic ? '新笔记，保存后创建。' : '输入 Topic 后加载或新建。');
  }

  async function loadBotMemoryNotes() {
    const bot = selectedBotForMemory();
    const project = selectedProject();
    const host = activeHost();
    if (!bot || !project || !host || !state.botMemoryPanelOpen) return;
    state.botMemoryNotesLoading = true;
    state.botMemoryNotesError = '';
    renderBotMemoryPanel();
    try {
      const response = await request(host, botMemoryPath(bot.id, '/notes'));
      if (!botMemoryIsCurrent(host, project, bot)) return;
      state.botMemoryNotes = Array.isArray(response?.notes) ? response.notes : [];
    } catch (error) {
      if (!botMemoryIsCurrent(host, project, bot)) return;
      state.botMemoryNotes = [];
      state.botMemoryNotesError = error?.message || '未知错误';
    } finally {
      if (botMemoryIsCurrent(host, project, bot)) {
        state.botMemoryNotesLoading = false;
        renderBotMemoryPanel();
      }
    }
  }

  async function searchBotMemory(query = state.botMemorySearch) {
    const bot = selectedBotForMemory();
    const project = selectedProject();
    const host = activeHost();
    const value = String(query || '').trim();
    state.botMemorySearch = value;
    state.botMemorySearchHits = [];
    state.botMemorySearchError = '';
    const requestId = Number(state.botMemorySearchRequest || 0) + 1;
    state.botMemorySearchRequest = requestId;
    if (!bot || !project || !host || !value) {
      state.botMemorySearchLoading = false;
      renderBotMemoryPanel();
      return;
    }
    state.botMemorySearchLoading = true;
    renderBotMemoryPanel();
    try {
      const queryString = new URLSearchParams({ q: value, limit: '50' });
      const response = await request(host, `${botMemoryPath(bot.id, '/notes')}?${queryString}`);
      if (!botMemoryIsCurrent(host, project, bot) || state.botMemorySearchRequest !== requestId) return;
      const formatter = chatStateApi().formatBotMemorySearchResults;
      state.botMemorySearchHits = formatter ? formatter(response) : (response?.hits || []);
    } catch (error) {
      if (!botMemoryIsCurrent(host, project, bot) || state.botMemorySearchRequest !== requestId) return;
      state.botMemorySearchError = error?.message || '未知错误';
    } finally {
      if (botMemoryIsCurrent(host, project, bot) && state.botMemorySearchRequest === requestId) {
        state.botMemorySearchLoading = false;
        renderBotMemoryPanel();
      }
    }
  }

  async function openBotMemory(botId) {
    const project = selectedProject();
    const host = activeHost();
    const bot = state.data?.bots?.find((item) => item.id === botId && item.project_id === project?.id);
    if (!project || !host || !bot) return;
    const clearer = chatStateApi().clearBotMemoryState;
    if (clearer) Object.assign(state, clearer(state));
    state.botMemoryHostId = host.id;
    state.botMemoryProjectId = project.id;
    state.selectedBotId = bot.id;
    state.botMemoryPanelOpen = true;
    state.botMemoryLoading = true;
    state.botMemoryError = '';
    state.botMemoryConflict = false;
    const requestId = state.botMemoryRequest;
    renderBotMemoryPanel();
    try {
      const [soul, memory, notes] = await Promise.all([
        request(host, `/bots/${encodeURIComponent(bot.id)}/soul`),
        request(host, botMemoryPath(bot.id)),
        request(host, botMemoryPath(bot.id, '/notes')),
      ]);
      if (!botMemoryIsCurrent(host, project, bot, requestId)) return;
      state.botSoulMarkdown = String(soul?.soul_markdown || '');
      state.botSoulVersion = Number(soul?.version);
      state.botMemoryMarkdown = String(memory?.memory_markdown || '');
      state.botMemoryVersion = Number(memory?.version);
      state.botMemoryNotes = Array.isArray(notes?.notes) ? notes.notes : [];
      state.botMemoryNotesError = '';
      state.botMemoryError = '';
      state.botMemoryConflict = false;
    } catch (error) {
      if (!botMemoryIsCurrent(host, project, bot, requestId)) return;
      state.botMemoryError = error?.message || 'Bot 灵魂与记忆加载失败';
    } finally {
      if (botMemoryIsCurrent(host, project, bot, requestId)) {
        state.botMemoryLoading = false;
        renderBotMemoryPanel();
        $('bot-memory-panel').scrollIntoView({ behavior: 'smooth', block: 'start' });
      }
    }
  }

  async function refreshBotMemory() {
    const bot = selectedBotForMemory();
    if (bot) await openBotMemory(bot.id);
  }

  function applySoulTemplate(role) {
    const editor = $('bot-soul-editor');
    const template = chatStateApi().buildSoulTemplate?.(role) || '';
    if (!editor || !template || editor.disabled) return;
    const current = String(editor.value || '');
    const saved = String(state.botSoulMarkdown || '');
    if (current !== saved && !window.confirm('SOUL.md 有未保存内容，应用模板会替换当前输入。继续吗？')) return;
    editor.value = template;
    editor.focus();
    showNotice(`已填充 ${String(role || '').toUpperCase()} SOUL.md 模板，请检查后保存。`);
  }

  function memoryConflict(error) {
    if (error?.status !== 409) return false;
    state.botMemoryConflict = true;
    state.botMemoryError = '';
    renderBotMemoryPanel();
    showNotice('版本冲突，请刷新最新内容后重试。', true);
    return true;
  }

  async function saveBotSoul() {
    const bot = selectedBotForMemory();
    if (!bot || !botMemoryWriteAllowed()) return;
    try {
      const value = $('bot-soul-editor').value;
      const response = await request(activeHost(), `/bots/${encodeURIComponent(bot.id)}/soul`, {
        method: 'PUT',
        body: JSON.stringify({ protocol: 1, expected_version: Number(state.botSoulVersion ?? bot.version), soul_markdown: value }),
      });
      state.botSoulMarkdown = String(response?.soul_markdown || '');
      state.botSoulVersion = Number(response?.version);
      state.botMemoryVersion = state.botSoulVersion;
      state.botMemoryConflict = false;
      updateBotSnapshot(response, 'soul_markdown', state.botSoulMarkdown);
      renderBotMemoryPanel();
      showNotice('Bot 灵魂已保存');
    } catch (error) {
      if (!memoryConflict(error)) showNotice(`灵魂保存失败：${error.message}`, true);
    }
  }

  async function saveBotMemory() {
    const bot = selectedBotForMemory();
    if (!bot || !botMemoryWriteAllowed()) return;
    try {
      const value = $('bot-memory-editor').value;
      const response = await request(activeHost(), botMemoryPath(bot.id), {
        method: 'PUT',
        body: JSON.stringify({ protocol: 1, expected_version: Number(state.botMemoryVersion ?? bot.version), memory_markdown: value }),
      });
      state.botMemoryMarkdown = String(response?.memory_markdown || '');
      state.botMemoryVersion = Number(response?.version);
      state.botSoulVersion = state.botMemoryVersion;
      state.botMemoryConflict = false;
      updateBotSnapshot(response, 'memory_markdown', state.botMemoryMarkdown);
      renderBotMemoryPanel();
      showNotice('Bot 主记忆已保存');
    } catch (error) {
      if (!memoryConflict(error)) showNotice(`主记忆保存失败：${error.message}`, true);
    }
  }

  async function appendBotMemoryFact(event) {
    event.preventDefault();
    const bot = selectedBotForMemory();
    const input = $('bot-memory-fact-input');
    const fact = input.value.trim();
    if (!bot || !fact) return;
    if (/[\r\n]/.test(fact)) return showNotice('事实必须是单行文本。', true);
    if (!botMemoryWriteAllowed()) return;
    try {
      const response = await request(activeHost(), botMemoryPath(bot.id, '/facts'), {
        method: 'POST',
        body: JSON.stringify({ protocol: 1, expected_version: Number(state.botMemoryVersion ?? bot.version), fact }),
      });
      state.botMemoryMarkdown = String(response?.memory_markdown || '');
      state.botMemoryVersion = Number(response?.version);
      state.botSoulVersion = state.botMemoryVersion;
      state.botMemoryConflict = false;
      updateBotSnapshot(response, 'memory_markdown', state.botMemoryMarkdown);
      input.value = '';
      renderBotMemoryPanel();
      showNotice('事实已追加到主记忆');
    } catch (error) {
      if (!memoryConflict(error)) showNotice(`事实追加失败：${error.message}`, true);
    }
  }

  async function loadBotMemoryNote(topic = $('bot-memory-note-topic').value) {
    const bot = selectedBotForMemory();
    const project = selectedProject();
    const host = activeHost();
    const value = String(topic || '').trim();
    state.botMemoryNoteTopic = value;
    state.botMemoryNoteContent = '';
    state.botMemoryNoteVersion = null;
    state.botMemoryNoteExists = false;
    state.botMemoryNoteError = '';
    if (!bot || !project || !host || !value) {
      renderBotMemoryPanel();
      return;
    }
    const requestId = Number(state.botMemoryNoteRequest || 0) + 1;
    state.botMemoryNoteRequest = requestId;
    state.botMemoryNoteLoading = true;
    renderBotMemoryPanel();
    try {
      const response = await request(host, botMemoryNotePath(bot.id, value));
      if (!botMemoryIsCurrent(host, project, bot) || state.botMemoryNoteRequest !== requestId) return;
      const note = response?.note || {};
      state.botMemoryNoteTopic = String(note.topic || value);
      state.botMemoryNoteContent = String(note.content || '');
      state.botMemoryNoteVersion = Number(note.version);
      state.botMemoryNoteExists = true;
    } catch (error) {
      if (!botMemoryIsCurrent(host, project, bot) || state.botMemoryNoteRequest !== requestId) return;
      if (error?.status === 404) {
        state.botMemoryNoteError = '没有找到此笔记，保存后将创建新笔记。';
      } else {
        state.botMemoryNoteError = error?.message || '笔记加载失败';
      }
    } finally {
      if (botMemoryIsCurrent(host, project, bot) && state.botMemoryNoteRequest === requestId) {
        state.botMemoryNoteLoading = false;
        renderBotMemoryPanel();
      }
    }
  }

  function newBotMemoryNote() {
    state.botMemoryNoteRequest = Number(state.botMemoryNoteRequest || 0) + 1;
    state.botMemoryNoteTopic = '';
    state.botMemoryNoteContent = '';
    state.botMemoryNoteVersion = null;
    state.botMemoryNoteExists = false;
    state.botMemoryNoteError = '';
    state.botMemoryNoteLoading = false;
    renderBotMemoryPanel();
    $('bot-memory-note-topic').focus();
  }

  async function saveBotMemoryNote() {
    const bot = selectedBotForMemory();
    const topic = String($('bot-memory-note-topic').value || state.botMemoryNoteTopic || '').trim();
    state.botMemoryNoteTopic = topic;
    if (!bot || !topic || !botMemoryWriteAllowed()) return;
    try {
      const response = await request(activeHost(), botMemoryNotePath(bot.id, topic), {
        method: 'PUT',
        body: JSON.stringify({
          protocol: 1,
          expected_version: state.botMemoryNoteExists ? Number(state.botMemoryNoteVersion) : null,
          content: $('bot-memory-note-editor').value,
        }),
      });
      const note = response?.note || {};
      state.botMemoryNoteTopic = String(note.topic || topic);
      state.botMemoryNoteContent = String(note.content || '');
      state.botMemoryNoteVersion = Number(note.version);
      state.botMemoryNoteExists = true;
      state.botMemoryNoteError = '';
      await loadBotMemoryNotes();
      renderBotMemoryPanel();
      showNotice('专题笔记已保存');
    } catch (error) {
      if (!memoryConflict(error)) showNotice(`笔记保存失败：${error.message}`, true);
    }
  }

  async function deleteBotMemoryNote() {
    const bot = selectedBotForMemory();
    if (!bot || !state.botMemoryNoteExists || !botMemoryWriteAllowed()) return;
    if (!window.confirm(`删除专题笔记 ${state.botMemoryNoteTopic}？`)) return;
    try {
      const query = new URLSearchParams({ expected_version: String(state.botMemoryNoteVersion) });
      await request(activeHost(), `${botMemoryNotePath(bot.id, state.botMemoryNoteTopic)}?${query}`, {
        method: 'DELETE',
        body: JSON.stringify({ protocol: 1, expected_version: Number(state.botMemoryNoteVersion) }),
      });
      newBotMemoryNote();
      await loadBotMemoryNotes();
      showNotice('专题笔记已删除');
    } catch (error) {
      if (!memoryConflict(error)) showNotice(`笔记删除失败：${error.message}`, true);
    }
  }

  function renderProjectTools() {
    const status = $('project-tools-state');
    const list = $('project-tools-list');
    if (!status || !list) return;
    const project = selectedProject();
    const host = activeHost();
    clearElement(list);
    status.className = 'status-pill';
    if (!project || !host) {
      status.textContent = '未选择项目';
      return;
    }
    if (state.toolsLoading && state.toolsProjectId === project.id && state.toolsHostId === host.id) {
      status.textContent = '加载中…';
      const loading = document.createElement('p');
      loading.className = 'no-data';
      loading.textContent = '正在加载当前客户端可见的控制工具。';
      list.appendChild(loading);
      return;
    }
    if (state.toolsProjectId !== project.id || state.toolsHostId !== host.id) {
      status.textContent = '未加载';
      const empty = document.createElement('p');
      empty.className = 'no-data';
      empty.textContent = '选择项目后加载工具目录。';
      list.appendChild(empty);
      return;
    }
    if (state.toolsError) {
      status.className = 'status-pill error';
      status.textContent = '加载失败';
      const error = document.createElement('p');
      error.className = 'no-data';
      error.textContent = `工具目录加载失败：${state.toolsError}`;
      list.appendChild(error);
      return;
    }
    const tools = Array.isArray(state.projectTools) ? state.projectTools : [];
    const formatter = chatStateApi().formatProjectToolsSummary || chatStateApi().formatToolsSummary;
    status.textContent = formatter ? formatter({ tools }) : `工具 ${tools.length} 个`;
    if (!tools.length) {
      const empty = document.createElement('p');
      empty.className = 'no-data';
      empty.textContent = '当前客户端没有可见的控制工具。';
      list.appendChild(empty);
      return;
    }
    tools.forEach((tool) => {
      const card = document.createElement('article');
      card.className = 'project-tool-card';
      const heading = document.createElement('div');
      heading.className = 'project-tool-card-heading';
      const name = document.createElement('strong');
      name.textContent = String(tool?.name || '未命名工具');
      heading.appendChild(name);
      if (tool?.high_privilege) {
        const badge = document.createElement('span');
        badge.className = 'tool-privilege-badge';
        badge.textContent = '高权限';
        heading.appendChild(badge);
      }
      card.appendChild(heading);
      const description = document.createElement('p');
      description.className = 'project-tool-description';
      description.textContent = String(tool?.description || '没有描述');
      card.appendChild(description);
      const scopes = document.createElement('div');
      scopes.className = 'project-tool-scopes';
      const requiredScopes = Array.isArray(tool?.required_scopes) ? tool.required_scopes : [];
      scopes.textContent = `所需 scope：${requiredScopes.length ? requiredScopes.join(', ') : '无'}`;
      card.appendChild(scopes);
      if (tool?.requires_coordinator_or_user) {
        const role = document.createElement('div');
        role.className = 'project-tool-role';
        role.textContent = '需要 Coordinator 或授权用户';
        card.appendChild(role);
      }
      list.appendChild(card);
    });
  }

  async function loadProjectTools(project = selectedProject()) {
    const host = activeHost();
    if (!project || !host) {
      renderProjectTools();
      return;
    }
    if (state.toolsProjectId === project.id && state.toolsHostId === host.id
      && !state.toolsLoading && (Array.isArray(state.projectTools) || state.toolsError)) {
      renderProjectTools();
      return;
    }
    const requestId = Number(state.toolsRequest || 0) + 1;
    state.toolsRequest = requestId;
    state.toolsProjectId = project.id;
    state.toolsHostId = host.id;
    state.toolsLoading = true;
    state.toolsError = '';
    state.projectTools = [];
    renderProjectTools();
    try {
      const response = await request(host, `/projects/${encodeURIComponent(project.id)}/tools`);
      if (state.toolsRequest !== requestId || activeHost()?.id !== host.id || selectedProject()?.id !== project.id) return;
      state.projectTools = Array.isArray(response?.tools) ? response.tools : [];
      state.toolsError = '';
    } catch (error) {
      if (state.toolsRequest !== requestId || activeHost()?.id !== host.id || selectedProject()?.id !== project.id) return;
      state.projectTools = [];
      state.toolsError = error?.message || '未知错误';
    } finally {
      if (state.toolsRequest === requestId) {
        state.toolsLoading = false;
        renderProjectTools();
      }
    }
  }

  function projectBots(project = selectedProject()) {
    return (state.data?.bots || []).filter((bot) => bot.project_id === project?.id);
  }

  function projectTasks(project = selectedProject()) {
    return (state.data?.tasks || []).filter((task) => task.project_id === project?.id);
  }

  function taskNameMap(tasks = projectTasks()) {
    return Object.fromEntries(tasks.map((task) => [task.id, task.title]));
  }

  function botNameMap(bots = projectBots()) {
    return Object.fromEntries(bots.map((bot) => [bot.id, bot.name]));
  }

  function projectMessagesAreCurrent(host, project, filter = state.projectMessagesFilterTaskId, requestId = state.projectMessagesRequest) {
    return state.projectMessagesRequest === requestId
      && state.projectMessagesHostId === host?.id
      && state.projectMessagesProjectId === project?.id
      && state.projectMessagesFilterTaskId === String(filter || '')
      && activeHost()?.id === host?.id
      && selectedProject()?.id === project?.id;
  }

  function renderProjectMessageMentions(bots = projectBots()) {
    const container = $('project-message-mentions');
    if (!container) return;
    clearElement(container);
    bots.forEach((bot) => {
      const button = document.createElement('button');
      button.type = 'button';
      button.className = 'project-message-mention-button';
      button.dataset.mentionBotId = String(bot.id || '');
      button.textContent = `@${String(bot.name || bot.id || 'Bot')}`;
      button.title = `提及 ${String(bot.name || bot.id || 'Bot')}`;
      container.appendChild(button);
    });
    if (!bots.length) {
      const empty = document.createElement('span');
      empty.className = 'muted';
      empty.textContent = '项目内暂无 Bot';
      container.appendChild(empty);
    }
  }

  function insertProjectBotMention(botId) {
    const bot = projectBots().find((item) => item.id === botId);
    const body = $('project-message-body');
    const recipient = $('project-message-recipient');
    if (!bot || !body || !recipient) return;
    recipient.value = bot.id;
    const mention = `@${String(bot.name || bot.id)} `;
    const start = Number.isFinite(body.selectionStart) ? body.selectionStart : body.value.length;
    const end = Number.isFinite(body.selectionEnd) ? body.selectionEnd : start;
    body.value = `${body.value.slice(0, start)}${mention}${body.value.slice(end)}`;
    const caret = start + mention.length;
    body.focus();
    body.setSelectionRange(caret, caret);
    renderProjectMessages();
  }

  function appendProjectMessageBody(content, body, botNames) {
    const formatter = chatStateApi();
    const parseMentions = formatter.parseBotMentionSegments || formatter.parseMentions;
    if (!parseMentions) {
      content.textContent = body;
      return;
    }
    const segments = parseMentions(body, botNames);
    segments.forEach((segment) => {
      if (segment.type !== 'mention') {
        content.appendChild(document.createTextNode(segment.text));
        return;
      }
      const badge = document.createElement('span');
      badge.className = 'project-message-mention';
      badge.dataset.mentionBotId = String(segment.botId || '');
      badge.textContent = segment.text;
      badge.title = `提及 ${segment.name}`;
      content.appendChild(badge);
    });
  }

  function collaborationCardStatusClass(status) {
    return String(status || '').trim().toLowerCase().replace(/[^a-z0-9_-]/g, '') || 'unknown';
  }

  function appendCollaborationTaskLink(parent, card) {
    if (!card?.taskId) return;
    const link = document.createElement('button');
    link.type = 'button';
    link.className = 'collaboration-task-link';
    link.dataset.taskId = String(card.taskId);
    link.textContent = card.title || card.taskId;
    link.title = '定位到任务';
    parent.appendChild(link);
  }

  function renderCollaborationCards(project = selectedProject(), tasks = projectTasks(project)) {
    const container = $('project-collaboration-cards');
    if (!container) return;
    const formatter = chatStateApi();
    const cards = formatter.buildCollaborationCards
      ? formatter.buildCollaborationCards(state.collaborationState, { projectId: project?.id || '', tasks })
      : [];
    clearElement(container);
    // Needs You has an authoritative project-scoped endpoint and actionable
    // controls. Keep the generic activity strip focused on delivery/operation
    // progress so the same decision is never rendered twice.
    const visibleCards = cards.filter((card) => card.type !== 'decision');
    container.hidden = !visibleCards.length;
    if (!visibleCards.length) return;
    visibleCards.slice(-12).forEach((card) => {
      const article = document.createElement('article');
      article.className = `collaboration-card collaboration-card-${card.type}`;
      article.dataset.collaborationCard = card.type;
      article.dataset.collaborationId = card.id;
      const heading = document.createElement('div');
      heading.className = 'collaboration-card-heading';
      const title = document.createElement('strong');
      title.textContent = card.type === 'delivery'
        ? '交付状态'
        : card.type === 'decision' ? '人工决策'
          : card.type === 'operation' ? '操作进度'
            : card.type === 'delivery_receipt' ? '提及投递回执' : '消息投递';
      const status = document.createElement('span');
      status.className = `collaboration-card-status ${collaborationCardStatusClass(card.status)}`;
      status.textContent = card.statusLabel || card.status || '未知状态';
      status.setAttribute('aria-label', `状态：${status.textContent}`);
      heading.append(title, status);
      article.appendChild(heading);
      const subject = document.createElement('div');
      subject.className = 'collaboration-card-subject';
      appendCollaborationTaskLink(subject, card);
      if (!card.taskId) subject.textContent = card.title || '';
      article.appendChild(subject);

      if (card.type === 'delivery') {
        const detail = document.createElement('p');
        detail.className = 'collaboration-card-detail';
        const from = card.from ? formatter.formatDeliveryStatus?.(card.from) || card.from : '';
        const to = card.to ? formatter.formatDeliveryStatus?.(card.to) || card.to : card.statusLabel;
        detail.textContent = from ? `${from} → ${to}` : `当前状态：${to}`;
        article.appendChild(detail);
        const transitions = Array.isArray(card.transitions) ? card.transitions : [];
        if (transitions.length > 1) {
          const history = document.createElement('small');
          history.className = 'collaboration-card-history';
          history.textContent = `已记录 ${transitions.length} 次交付状态变化`;
          article.appendChild(history);
        }
      } else if (card.type === 'message_delivery' || card.type === 'delivery_receipt') {
        const detail = document.createElement('p');
        detail.className = 'collaboration-card-detail';
        const details = [];
        if (card.receiptCode) details.push(`code ${card.receiptCode}`);
        if (card.receiptCodeLabel && card.receiptCodeLabel !== card.receiptCode) details.push(card.receiptCodeLabel);
        if (card.type === 'message_delivery') details.push(`投递尝试 ${Number(card.attempt || 0)} 次`);
        if (card.persisted) details.push('persisted');
        else details.push('未持久化');
        if (card.reused) details.push('reused');
        if (card.requestIdSummary) details.push(card.requestIdSummary);
        detail.textContent = details.join(' · ');
        article.appendChild(detail);
        if (card.receiptKey && card.persisted && card.requestId) {
          const actions = document.createElement('div');
          actions.className = 'collaboration-card-actions';
          const retry = document.createElement('button');
          retry.type = 'button';
          retry.className = 'button ghost small';
          retry.dataset.action = 'retry-mention-delivery';
          retry.dataset.receiptKey = String(card.receiptKey);
          retry.disabled = Boolean(state.deliveryRetryPending?.[card.receiptKey]);
          retry.textContent = retry.disabled ? '重试中…' : '同 request_id 重试';
          retry.title = '沿用原 request_id，重复点击不会创建第二个投递意图';
          actions.appendChild(retry);
          article.appendChild(actions);
        }
      } else if (card.type === 'decision') {
        if (card.question) {
          const question = document.createElement('p');
          question.className = 'collaboration-card-question';
          question.textContent = card.question;
          article.appendChild(question);
        }
        if (Array.isArray(card.options) && card.options.length) {
          const options = document.createElement('div');
          options.className = 'collaboration-card-options';
          card.options.forEach((option) => {
            const item = document.createElement('span');
            item.className = `collaboration-card-option${card.answer === option ? ' selected' : ''}`;
            item.textContent = option;
            options.appendChild(item);
          });
          article.appendChild(options);
        }
        if (card.answer) {
          const answer = document.createElement('small');
          answer.className = 'collaboration-card-history';
          answer.textContent = `已选择：${card.answer}`;
          article.appendChild(answer);
        }
      } else if (card.type === 'operation') {
        const detail = document.createElement('p');
        detail.className = 'collaboration-card-detail';
        const details = [];
        if (card.phase) details.push(`阶段：${card.phase}`);
        details.push(`尝试 ${Number(card.attempt || 0)}`);
        if (card.errorCode) details.push(`错误：${card.errorCode}`);
        detail.textContent = details.join(' · ');
        article.appendChild(detail);
        const intent = card.requestId ? state.operationRetryIntents?.[card.requestId] : null;
        const canRetry = Boolean(intent && ['failed', 'needs_reconcile'].includes(card.status));
        if (canRetry) {
          const actions = document.createElement('div');
          actions.className = 'collaboration-card-actions';
          const retry = document.createElement('button');
          retry.type = 'button';
          retry.className = 'button ghost small';
          retry.dataset.action = 'retry-collaboration-operation';
          retry.dataset.operationId = String(card.operationId || '');
          retry.disabled = Boolean(state.operationRetryLoading?.[card.operationId]);
          retry.textContent = retry.disabled ? '重试中…' : '安全重试';
          retry.title = '沿用原 request_id，重复点击不会创建第二个操作';
          actions.appendChild(retry);
          article.appendChild(actions);
        } else if (['failed', 'needs_reconcile'].includes(card.status)) {
          const hint = document.createElement('small');
          hint.className = 'collaboration-card-history';
          hint.textContent = '原操作入口不在当前浏览器，未提供自动重试。';
          article.appendChild(hint);
        }
      }
      container.appendChild(article);
    });
  }

  function renderProjectMessages() {
    const list = $('project-messages-list');
    const status = $('project-messages-state');
    const taskFilter = $('project-message-task-filter');
    const sender = $('project-message-sender');
    const recipient = $('project-message-recipient');
    const body = $('project-message-body');
    const sendButton = $('project-message-send-button');
    if (!list || !status || !taskFilter || !sender || !recipient) return;
    const project = selectedProject();
    const host = activeHost();
    const tasks = projectTasks(project);
    const bots = projectBots(project);
    renderCollaborationCards(project, tasks);
    renderProjectMessageMentions(bots);
    const selectedTask = state.projectMessagesFilterTaskId || '';
    const selectedSender = sender.value;
    const selectedRecipient = recipient.value;
    taskFilter.replaceChildren();
    const allTasks = document.createElement('option');
    allTasks.value = '';
    allTasks.textContent = '全部项目消息';
    taskFilter.appendChild(allTasks);
    tasks.forEach((task) => {
      const option = document.createElement('option');
      option.value = task.id;
      option.textContent = `Task · ${task.title}`;
      taskFilter.appendChild(option);
    });
    taskFilter.value = tasks.some((task) => task.id === selectedTask) ? selectedTask : '';
    sender.replaceChildren();
    const userOption = document.createElement('option');
    userOption.value = '';
    userOption.textContent = '用户';
    sender.appendChild(userOption);
    bots.forEach((bot) => {
      const option = document.createElement('option');
      option.value = bot.id;
      option.textContent = `${bot.name} · ${bot.role}`;
      sender.appendChild(option);
    });
    sender.value = bots.some((bot) => bot.id === selectedSender) ? selectedSender : '';
    recipient.replaceChildren();
    const everyoneOption = document.createElement('option');
    everyoneOption.value = '';
    everyoneOption.textContent = '全体成员';
    recipient.appendChild(everyoneOption);
    bots.forEach((bot) => {
      const option = document.createElement('option');
      option.value = bot.id;
      option.textContent = `${bot.name} · ${bot.role}`;
      recipient.appendChild(option);
    });
    recipient.value = bots.some((bot) => bot.id === selectedRecipient) ? selectedRecipient : '';
    const scoped = Boolean(project && host && state.projectMessagesHostId === host.id && state.projectMessagesProjectId === project.id);
    status.className = `status-pill${state.projectMessagesError || state.projectDeliveriesError ? ' error' : state.projectMessagesLoading ? '' : ' ok'}`;
    status.textContent = state.projectMessagesLoading
      ? '加载中…'
      : state.projectMessagesError
        ? '加载失败'
        : scoped
          ? `${state.projectMessages.length} 条消息${state.projectDeliveriesError ? ' · 回执不可用' : ''}`
          : '未加载';
    clearElement(list);
    if (state.projectMessagesError) {
      const error = document.createElement('p');
      error.className = 'no-data';
      error.textContent = `项目群消息加载失败：${state.projectMessagesError}`;
      list.appendChild(error);
    } else {
      const formatter = chatStateApi().formatProjectMessage;
      const botNames = botNameMap(bots);
      const taskNames = taskNameMap(tasks);
      const messages = formatter
        ? state.projectMessages.map((message) => formatter(message, botNames, taskNames))
        : state.projectMessages;
      if (!messages.length) {
        const empty = document.createElement('p');
        empty.className = 'no-data';
        empty.textContent = state.projectMessagesLoading ? '正在加载项目群消息。' : '暂无项目群消息。';
        list.appendChild(empty);
      } else {
        messages.forEach((message) => {
          const row = document.createElement('article');
          row.className = 'project-message-row';
          const heading = document.createElement('div');
          heading.className = 'project-message-heading';
          const identity = document.createElement('strong');
          identity.textContent = `${message.senderName} → ${message.recipientName}`;
          const metadata = document.createElement('span');
          metadata.className = 'project-message-metadata muted';
          if (message.taskId) {
            const taskLink = document.createElement('button');
            taskLink.type = 'button';
            taskLink.className = 'project-message-task-link';
            taskLink.dataset.taskId = message.taskId;
            taskLink.textContent = message.taskName;
            metadata.appendChild(taskLink);
          } else {
            const taskLabel = document.createElement('span');
            taskLabel.textContent = message.taskName;
            metadata.appendChild(taskLabel);
          }
          metadata.appendChild(document.createTextNode(` · ${message.timeLabel}`));
          heading.append(identity, metadata);
          const content = document.createElement('p');
          content.className = 'project-message-body';
          appendProjectMessageBody(content, message.body, botNames);
          row.append(heading, content);
          list.appendChild(row);
        });
      }
    }
    const writable = hasGrantedScope('task:write');
    taskFilter.disabled = !project || !host;
    sender.disabled = !project || !host || !writable;
    recipient.disabled = !project || !host || !writable;
    if (body) body.disabled = !project || !host || !writable;
    if (sendButton) sendButton.disabled = !project || !host || !writable || !String(body?.value || '').trim();
  }

  function projectDeliveriesAreCurrent(host, project, requestId = state.projectDeliveriesRequest) {
    return state.projectDeliveriesRequest === requestId
      && state.projectDeliveriesHostId === host?.id
      && state.projectDeliveriesProjectId === project?.id
      && activeHost()?.id === host?.id
      && selectedProject()?.id === project?.id;
  }

  function mergeProjectDeliveryProjection(deliveries = [], receipts = []) {
    const formatter = chatStateApi();
    const rows = Array.isArray(deliveries) ? deliveries : [];
    const safeReceipts = Array.isArray(receipts) ? receipts : [];
    state.projectDeliveries = rows;
    if (typeof formatter.mergeCollaborationDeliveries === 'function') {
      state.collaborationState = formatter.mergeCollaborationDeliveries(
        state.collaborationState,
        rows,
        safeReceipts,
      );
    }
  }

  async function loadProjectDeliveries(force = false) {
    const project = selectedProject();
    const host = activeHost();
    if (!project || !host) {
      renderProjectMessages();
      return;
    }
    if (!force && state.projectDeliveriesHostId === host.id
      && state.projectDeliveriesProjectId === project.id && !state.projectDeliveriesLoading) {
      renderCollaborationCards(project, projectTasks(project));
      return;
    }
    const requestId = Number(state.projectDeliveriesRequest || 0) + 1;
    state.projectDeliveriesRequest = requestId;
    state.projectDeliveriesHostId = host.id;
    state.projectDeliveriesProjectId = project.id;
    state.projectDeliveriesLoading = true;
    state.projectDeliveriesError = '';
    renderCollaborationCards(project, projectTasks(project));
    try {
      const response = await request(host, `/projects/${encodeURIComponent(project.id)}/deliveries`);
      if (!projectDeliveriesAreCurrent(host, project, requestId)) return;
      mergeProjectDeliveryProjection(response?.deliveries, response?.receipts || response?.dispatch_receipts);
      state.projectDeliveriesError = '';
    } catch (error) {
      if (!projectDeliveriesAreCurrent(host, project, requestId)) return;
      // Delivery reads are additive to the existing message view. Keep
      // already-replayed event cards visible when a Host briefly rejects a
      // delivery projection read.
      state.projectDeliveriesError = error?.status === 403 ? '当前凭据无法读取投递回执。' : '投递回执暂时无法加载。';
    } finally {
      if (projectDeliveriesAreCurrent(host, project, requestId)) {
        state.projectDeliveriesLoading = false;
        renderProjectMessages();
      }
    }
  }

  async function loadProjectMessages(taskId = state.projectMessagesFilterTaskId, force = false) {
    const project = selectedProject();
    const host = activeHost();
    const filter = String(taskId || '').trim();
    if (!project || !host) {
      renderProjectMessages();
      return;
    }
    if (!force && state.projectMessagesHostId === host.id && state.projectMessagesProjectId === project.id
      && state.projectMessagesFilterTaskId === filter && !state.projectMessagesLoading) {
      renderProjectMessages();
      return;
    }
    const requestId = Number(state.projectMessagesRequest || 0) + 1;
    state.projectMessagesRequest = requestId;
    state.projectMessagesHostId = host.id;
    state.projectMessagesProjectId = project.id;
    state.projectMessagesFilterTaskId = filter;
    state.projectMessagesLoading = true;
    state.projectMessagesError = '';
    renderProjectMessages();
    try {
      const query = filter ? `?task_id=${encodeURIComponent(filter)}` : '';
      const response = await request(host, `/projects/${encodeURIComponent(project.id)}/messages${query}`);
      if (!projectMessagesAreCurrent(host, project, filter, requestId)) return;
      state.projectMessages = Array.isArray(response?.messages) ? response.messages : [];
      // Message delivery rows are a separate scoped read. Fetch them after
      // the message list so reconnects rebuild cards from the authoritative
      // persisted projection instead of making assumptions from local timers.
      loadProjectDeliveries(force).catch(() => {});
    } catch (error) {
      if (!projectMessagesAreCurrent(host, project, filter, requestId)) return;
      state.projectMessages = [];
      state.projectMessagesError = error?.message || '未知错误';
    } finally {
      if (projectMessagesAreCurrent(host, project, filter, requestId)) {
        state.projectMessagesLoading = false;
        renderProjectMessages();
      }
    }
  }

  function decisionRecordsForProject(project = selectedProject()) {
    const records = Array.isArray(state.decisionRecords) ? state.decisionRecords : [];
    if (!project) return [];
    return records.filter((decision) => !decision.projectId || decision.projectId === project.id);
  }

  function decisionsAreCurrent(host, project, requestId = state.decisionRequest) {
    return state.decisionRequest === requestId
      && state.decisionHostId === host?.id
      && state.decisionProjectId === project?.id
      && activeHost()?.id === host?.id
      && selectedProject()?.id === project?.id;
  }

  function decisionPermissionAllowed(host = activeHost()) {
    const scopes = host?.grantedScopes;
    if (!Array.isArray(scopes)) return true;
    return ['decision:answer', 'decision:write', 'task:write', 'project:write'].some((scope) => scopes.includes(scope));
  }

  function safeDecisionStatusMessage(error) {
    if (error?.status === 401) return '当前 Host 凭据无效或已过期。';
    if (error?.status === 403) return '当前凭据没有 Needs You 权限。';
    if (error?.status === 404) return '决策已不存在，正在刷新当前项目。';
    if (error?.status === 409) return '决策版本已变化，正在刷新权威状态。';
    return 'Needs You 状态暂时无法加载，请稍后重试。';
  }

  function decisionActionLabel(action) {
    return ({ answer: '回答', cancel: '取消决策', expire: '标记过期' })[action] || '更新决策';
  }

  function decisionContextText(decision, project = selectedProject()) {
    const tasks = projectTasks(project);
    const runs = (state.data?.runs || []).filter((run) => !project || run.project_id === project.id);
    const bots = projectBots(project);
    const task = tasks.find((item) => item.id === decision?.taskId);
    const run = runs.find((item) => item.id === decision?.runId);
    const bot = bots.find((item) => item.id === decision?.botId);
    const formatter = chatStateApi();
    const safe = (value, max = 180) => formatter.sanitizeDecisionText
      ? formatter.sanitizeDecisionText(value, max)
      : String(value || '').replace(/[\u0000-\u001f\u007f]/g, ' ').trim().slice(0, max);
    return {
      bot: bot ? `${safe(bot.name || bot.id)}${bot.role ? ` · ${safe(bot.role, 80)}` : ''}` : (decision?.botId ? safe(decision.botId) : '未关联 Bot'),
      task: task ? safe(task.title || task.id) : (decision?.taskId ? safe(decision.taskId) : '未关联 Task'),
      run: run ? `${safe(run.id, 120)}${run.status ? ` · ${safe(run.status, 40)}` : ''}` : (decision?.runId ? safe(decision.runId, 120) : '未关联 Run'),
    };
  }

  function renderNeedsYou(project = selectedProject()) {
    const panel = $('needs-you-panel');
    const list = $('needs-you-list');
    const status = $('needs-you-state');
    const count = $('needs-you-count');
    const refresh = $('needs-you-refresh-button');
    if (!panel || !list || !status || !count) return;
    const host = activeHost();
    const records = decisionRecordsForProject(project);
    const pendingCount = records.filter((decision) => decision.status === 'pending').length;
    panel.hidden = !project;
    count.textContent = pendingCount ? `待处理 ${pendingCount}` : '无待处理';
    count.className = `status-pill${pendingCount ? ' error' : ' ok'}`;
    status.className = `status-pill${state.decisionError ? ' error' : state.decisionLoading ? '' : ' ok'}`;
    status.textContent = state.decisionLoading
      ? '加载中…'
      : state.decisionError
        ? '加载失败'
        : state.decisionProjectId === project?.id && state.decisionHostId === host?.id
          ? `${records.length} 条记录`
          : '未加载';
    if (refresh) refresh.disabled = !project || state.decisionLoading;
    clearElement(list);
    if (state.decisionError && !records.length) {
      const message = document.createElement('p');
      message.className = 'no-data';
      message.textContent = state.decisionError;
      list.appendChild(message);
      return;
    }
    if (!records.length) {
      const empty = document.createElement('p');
      empty.className = 'no-data';
      empty.textContent = state.decisionLoading ? '正在读取 Needs You 决策。' : '当前项目没有 Needs You 决策。';
      list.appendChild(empty);
      return;
    }
    const formatter = chatStateApi();
    records.forEach((decision) => {
      const article = document.createElement('article');
      article.className = `needs-you-card needs-you-card-${String(decision.status || 'unknown').replace(/[^a-z0-9_-]/gi, '')}`;
      article.dataset.decisionId = decision.id;
      article.dataset.decisionStatus = decision.status;
      article.dataset.decisionVersion = String(Number(decision.version || 0));
      const heading = document.createElement('div');
      heading.className = 'needs-you-card-heading';
      const title = document.createElement('strong');
      title.textContent = '需要你决定';
      const stateBadge = document.createElement('span');
      stateBadge.className = `collaboration-card-status ${collaborationCardStatusClass(decision.status)}`;
      stateBadge.textContent = formatter.formatHumanDecisionStatus
        ? formatter.formatHumanDecisionStatus(decision.status)
        : decision.status;
      heading.append(title, stateBadge);
      const version = document.createElement('span');
      version.className = 'needs-you-version muted';
      version.textContent = `版本 ${Number(decision.version || 0)}`;
      heading.appendChild(version);
      article.appendChild(heading);
      const question = document.createElement('p');
      question.className = 'needs-you-question';
      question.textContent = decision.question || '需要确认，但问题内容不可用。';
      article.appendChild(question);
      const context = decisionContextText(decision, project);
      const contextElement = document.createElement('div');
      contextElement.className = 'needs-you-context';
      [['Bot', context.bot], ['Task', context.task], ['Run', context.run]].forEach(([label, value]) => {
        const item = document.createElement('span');
        item.textContent = `${label} · ${value}`;
        contextElement.appendChild(item);
      });
      article.appendChild(contextElement);
      const options = document.createElement('div');
      options.className = 'needs-you-options';
      const pending = decision.status === 'pending';
      const mutationAction = (action, answer = '') => `${decision.id}:${action}:${answer}`;
      (Array.isArray(decision.options) ? decision.options : []).forEach((option) => {
        if (!pending) {
          const item = document.createElement('span');
          item.className = `needs-you-option${decision.answer === option ? ' selected' : ''}`;
          item.textContent = option;
          options.appendChild(item);
          return;
        }
        const button = document.createElement('button');
        button.type = 'button';
        button.className = 'button ghost small needs-you-option';
        button.dataset.action = 'decision-answer';
        button.dataset.decisionId = decision.id;
        button.dataset.decisionOption = option;
        button.textContent = option;
        button.disabled = !decisionPermissionAllowed(host)
          || Boolean(state.decisionMutationPending[mutationAction('answer', option)]);
        options.appendChild(button);
      });
      article.appendChild(options);
      if (!pending && decision.answer) {
        const answer = document.createElement('small');
        answer.className = 'needs-you-answer';
        answer.textContent = `已选择 · ${decision.answer}`;
        article.appendChild(answer);
      }
      if (pending) {
        const actions = document.createElement('div');
        actions.className = 'needs-you-actions';
        ['cancel', 'expire'].forEach((action) => {
          const button = document.createElement('button');
          button.type = 'button';
          button.className = 'button ghost small';
          button.dataset.action = `decision-${action}`;
          button.dataset.decisionId = decision.id;
          button.textContent = action === 'cancel' ? '取消' : '标记过期';
          button.disabled = !decisionPermissionAllowed(host)
            || Boolean(state.decisionMutationPending[mutationAction(action)]);
          actions.appendChild(button);
        });
        article.appendChild(actions);
      }
      const actionKey = decision.id;
      if (state.decisionActionErrors?.[actionKey]) {
        const error = document.createElement('small');
        error.className = 'needs-you-error';
        error.textContent = state.decisionActionErrors[actionKey];
        article.appendChild(error);
      }
      list.appendChild(article);
    });
  }

  async function loadProjectDecisions(project = selectedProject(), force = false) {
    const host = activeHost();
    if (!project || !host) {
      renderNeedsYou(project);
      return;
    }
    if (!force && state.decisionHostId === host.id && state.decisionProjectId === project.id && !state.decisionLoading) {
      renderNeedsYou(project);
      return;
    }
    const requestId = Number(state.decisionRequest || 0) + 1;
    state.decisionRequest = requestId;
    state.decisionHostId = host.id;
    state.decisionProjectId = project.id;
    state.decisionLoading = true;
    state.decisionError = '';
    renderNeedsYou(project);
    try {
      const response = await request(host, `/projects/${encodeURIComponent(project.id)}/decisions`);
      if (!decisionsAreCurrent(host, project, requestId)) return;
      const formatter = chatStateApi();
      const incoming = Array.isArray(response?.decisions) ? response.decisions : [];
      state.decisionRecords = formatter.mergeHumanDecisions
        ? formatter.mergeHumanDecisions(state.decisionRecords, incoming, { projectId: project.id })
        : incoming;
      state.decisionError = '';
    } catch (error) {
      if (!decisionsAreCurrent(host, project, requestId)) return;
      state.decisionError = safeDecisionStatusMessage(error);
    } finally {
      if (decisionsAreCurrent(host, project, requestId)) {
        state.decisionLoading = false;
        renderNeedsYou(project);
        renderRuns(project, projectTasks(project), projectBots(project));
      }
    }
  }

  async function refreshHumanDecision(decisionId) {
    const project = selectedProject();
    const host = activeHost();
    if (!project || !host || !decisionId) return;
    try {
      const response = await request(host, `/decisions/${encodeURIComponent(decisionId)}`);
      if (activeHost()?.id !== host.id || selectedProject()?.id !== project.id) return;
      const formatter = chatStateApi();
      state.decisionRecords = formatter.mergeHumanDecisions
        ? formatter.mergeHumanDecisions(state.decisionRecords, [response?.decision || response], { projectId: project.id })
        : state.decisionRecords;
      state.decisionError = '';
      renderNeedsYou(project);
      renderRuns(project, projectTasks(project), projectBots(project));
    } catch (error) {
      if (activeHost()?.id !== host.id || selectedProject()?.id !== project.id) return;
      state.decisionError = safeDecisionStatusMessage(error);
      renderNeedsYou(project);
    }
  }

  async function mutateHumanDecision(decisionId, action, answer = '') {
    const host = activeHost();
    const project = selectedProject();
    const formatter = chatStateApi();
    const decision = state.decisionRecords.find((item) => item.id === decisionId);
    if (!host || !project || !decision || decision.status !== 'pending') return;
    if (!decisionPermissionAllowed(host)) {
      state.decisionActionErrors[decisionId] = '当前凭据没有 Needs You 权限。';
      renderNeedsYou(project);
      return;
    }
    const safeAnswer = formatter.sanitizeDecisionText ? formatter.sanitizeDecisionText(answer, 256) : String(answer || '').trim();
    const mutationKey = `${decisionId}:${action}:${safeAnswer}`;
    const requestId = state.decisionMutationRequests[mutationKey] || createRequestId();
    state.decisionMutationRequests[mutationKey] = requestId;
    if (state.decisionMutationPending[mutationKey]) return;
    state.decisionMutationPending[mutationKey] = true;
    delete state.decisionActionErrors[decisionId];
    renderNeedsYou(project);
    const intent = formatter.buildDecisionMutationRequest
      ? formatter.buildDecisionMutationRequest(decision, action, safeAnswer, requestId, host.clientId)
      : null;
    if (!intent) {
      state.decisionMutationPending[mutationKey] = false;
      state.decisionActionErrors[decisionId] = '决策选项无效，未发送请求。';
      renderNeedsYou(project);
      return;
    }
    try {
      const response = await request(host, intent.path, { method: intent.method, body: JSON.stringify(intent.body) });
      if (activeHost()?.id !== host.id || selectedProject()?.id !== project.id) return;
      state.decisionRecords = formatter.mergeHumanDecisions
        ? formatter.mergeHumanDecisions(state.decisionRecords, [response?.decision || response], { projectId: project.id })
        : state.decisionRecords;
      delete state.decisionActionErrors[decisionId];
      renderRuns(project, projectTasks(project), projectBots(project));
      showNotice(`Needs You · ${decisionActionLabel(action)}已提交`);
    } catch (error) {
      if (activeHost()?.id !== host.id || selectedProject()?.id !== project.id) return;
      if (error?.status === 409) {
        state.decisionActionErrors[decisionId] = '版本已变化，已刷新权威状态。请确认后重试。';
        await refreshHumanDecision(decisionId);
      } else {
        state.decisionActionErrors[decisionId] = safeDecisionStatusMessage(error);
      }
    } finally {
      delete state.decisionMutationPending[mutationKey];
      if (activeHost()?.id === host.id && selectedProject()?.id === project.id) renderNeedsYou(project);
    }
  }

  async function sendProjectMessage(event) {
    event.preventDefault();
    const project = selectedProject();
    const host = activeHost();
    const bodyElement = $('project-message-body');
    const body = String(bodyElement?.value || '').trim();
    if (!project || !host || !body) return;
    const taskId = $('project-message-task-filter')?.value || null;
    const senderBotId = $('project-message-sender')?.value || null;
    const recipientBotId = $('project-message-recipient')?.value || null;
    const button = $('project-message-send-button');
    if (button) button.disabled = true;
    try {
      const response = await request(host, `/projects/${encodeURIComponent(project.id)}/messages`, {
        method: 'POST',
        body: JSON.stringify({
          task_id: taskId,
          sender_bot_id: senderBotId,
          recipient_bot_id: recipientBotId,
          body,
        }),
      });
      if (activeHost()?.id !== host.id || selectedProject()?.id !== project.id) return;
      if (response?.message) {
        state.projectMessages = [...state.projectMessages, response.message];
      }
      const formatter = chatStateApi();
      const receipts = formatter.normalizeDispatchReceipts
        ? formatter.normalizeDispatchReceipts(response, {
          projectId: project.id,
          messageId: response?.message?.id,
        })
        : [];
      if (receipts.length) {
        mergeProjectDeliveryProjection(state.projectDeliveries, receipts, receipts);
      }
      bodyElement.value = '';
      state.projectMessagesError = '';
      renderProjectMessages();
      await loadProjectDeliveries(true);
    } catch (error) {
      if (error?.status === 409) {
        await loadProjectMessages(state.projectMessagesFilterTaskId, true);
        await loadProjectDeliveries(true);
        showNotice('项目群消息或投递版本已变化，已刷新权威状态。', true);
      } else {
        showNotice(`项目群消息发送失败：${error.message}`, true);
      }
      renderProjectMessages();
    }
  }

  function taskDependenciesAreCurrent(host, project, taskId, requestId) {
    return state.taskDependenciesRequestIds?.[taskId] === requestId
      && activeHost()?.id === host?.id
      && selectedProject()?.id === project?.id
      && projectTasks(project).some((task) => task.id === taskId);
  }

  async function loadTaskDependencies(taskId, force = false) {
    const project = selectedProject();
    const host = activeHost();
    if (!project || !host || !projectTasks(project).some((task) => task.id === taskId)) return;
    if (!force && Object.prototype.hasOwnProperty.call(state.taskDependencies, taskId)
      && !state.taskDependenciesLoading[taskId]) return;
    const requestId = Number(state.taskDependenciesRequest || 0) + 1;
    state.taskDependenciesRequest = requestId;
    state.taskDependenciesRequestIds[taskId] = requestId;
    state.taskDependenciesLoading[taskId] = true;
    delete state.taskDependenciesErrors[taskId];
    renderTaskList(project, projectTasks(project));
    try {
      const response = await request(host, `/tasks/${encodeURIComponent(taskId)}/dependencies`);
      if (!taskDependenciesAreCurrent(host, project, taskId, requestId)) return;
      state.taskDependencies[taskId] = Array.isArray(response?.dependencies) ? response.dependencies : [];
    } catch (error) {
      if (!taskDependenciesAreCurrent(host, project, taskId, requestId)) return;
      state.taskDependencies[taskId] = [];
      state.taskDependenciesErrors[taskId] = error?.message || '未知错误';
    } finally {
      if (taskDependenciesAreCurrent(host, project, taskId, requestId)) {
        state.taskDependenciesLoading[taskId] = false;
        renderTaskList(project, projectTasks(project));
      }
    }
  }

  function dependencyErrorMessage(error) {
    const message = String(error?.message || '未知错误');
    return /self|cycle|loop|自身|环路|循环/i.test(message)
      ? '依赖添加失败：不能依赖自身或形成依赖环路。'
      : `依赖添加失败：${message}`;
  }

  async function addTaskDependency(taskId) {
    const project = selectedProject();
    const host = activeHost();
    const dependsOn = $(`task-dependency-${taskId}`)?.value || '';
    if (!project || !host || !dependsOn) return showNotice('请选择一个前置任务。', true);
    if (dependsOn === taskId) return showNotice('依赖添加失败：任务不能依赖自身。', true);
    try {
      await request(host, `/tasks/${encodeURIComponent(taskId)}/dependencies`, {
        method: 'POST',
        body: JSON.stringify({ depends_on_task_id: dependsOn }),
      });
      await loadTaskDependencies(taskId, true);
      showNotice('前置依赖已添加');
    } catch (error) {
      showNotice(dependencyErrorMessage(error), true);
    }
  }

  async function assignTask(taskId, assigneeBotId) {
    const task = state.data?.tasks?.find((item) => item.id === taskId);
    const host = activeHost();
    if (!task || !host) return;
    try {
      const response = await request(host, `/tasks/${encodeURIComponent(taskId)}/assignee`, {
        method: 'PATCH',
        body: JSON.stringify({ expected_version: task.version, assignee_bot_id: assigneeBotId || null }),
      });
      if (response?.task && Array.isArray(state.data?.tasks)) {
        state.data.tasks = state.data.tasks.map((item) => item.id === taskId ? response.task : item);
      }
      const project = selectedProject();
      if (project) renderWorkspace(project);
      showNotice(assigneeBotId ? 'Worker Bot 指派已更新' : 'Worker Bot 指派已清除');
    } catch (error) {
      showNotice(`Worker Bot 指派失败：${error.message}`, true);
      await loadHost();
    }
  }

  async function updateTaskPolicy(taskId, overrideValue) {
    const task = state.data?.tasks?.find((item) => item.id === taskId);
    const project = selectedProject();
    const host = activeHost();
    if (!task || !project || !host) return;
    if (!hasGrantedScope('task:write')) {
      showNotice('保存任务策略需要 task:write 权限。', true);
      renderWorkspace(project);
      return;
    }
    const override = String(overrideValue || '').trim() || null;
    try {
      const response = await request(host, `/tasks/${encodeURIComponent(taskId)}/policy`, {
        method: 'PATCH',
        body: JSON.stringify({ expected_version: task.version, merge_policy_override: override }),
      });
      if (activeHost()?.id !== host.id || selectedProject()?.id !== project.id) return;
      if (response?.task && Array.isArray(state.data?.tasks)) {
        state.data.tasks = state.data.tasks.map((item) => item.id === taskId ? response.task : item);
      }
      delete state.mergePolicySelections[taskId];
      renderWorkspace(project);
      showNotice(override ? '任务策略覆盖已保存' : '任务策略覆盖已清除，已继承项目默认');
    } catch (error) {
      showNotice(`任务策略保存失败：${error?.message || '未知错误'}`, true);
      if (error?.status === 409) await loadHost();
    }
  }

  function createRequestId() {
    if (globalThis.crypto?.randomUUID) return globalThis.crypto.randomUUID();
    const random = Math.floor(Math.random() * Number.MAX_SAFE_INTEGER).toString(16).padStart(13, '0');
    return `00000000-0000-4000-8000-${random.slice(-12)}`;
  }

  function rememberOperationRetryIntent(requestId, intent) {
    const id = String(requestId || '').trim();
    if (!id || !intent || typeof intent !== 'object') return;
    state.operationRetryIntents[id] = {
      method: String(intent.method || 'POST').toUpperCase(),
      path: String(intent.path || ''),
      body: intent.body && typeof intent.body === 'object' ? { ...intent.body, request_id: id } : { request_id: id },
    };
  }

  async function retryCollaborationOperation(operationId) {
    const formatter = chatStateApi();
    const operation = state.collaborationState?.operations?.[operationId];
    const requestId = String(operation?.requestId || '').trim();
    const intent = requestId ? state.operationRetryIntents?.[requestId] : null;
    if (!operation || !intent || !requestId) {
      showNotice('这个操作没有可安全复用的 request_id，请从原操作入口重新发起。', true);
      return;
    }
    const retry = formatter.buildRetryRequest
      ? formatter.buildRetryRequest(intent, requestId)
      : { method: intent.method || 'POST', path: intent.path, body: { ...(intent.body || {}), request_id: requestId }, requestId };
    if (!retry?.path) {
      showNotice('无法定位原操作入口，未执行重试。', true);
      return;
    }
    if (state.operationRetryLoading[operationId]) return;
    const host = activeHost();
    const project = selectedProject();
    state.operationRetryLoading[operationId] = true;
    renderProjectMessages();
    try {
      await request(host, retry.path, {
        method: retry.method,
        body: JSON.stringify(retry.body),
      });
      if (activeHost()?.id === host?.id && selectedProject()?.id === project?.id) {
        await loadHost();
        showNotice('已使用原 request_id 安全重试操作');
      }
    } catch (error) {
      if (activeHost()?.id === host?.id && selectedProject()?.id === project?.id) {
        showNotice(`操作重试失败：${error?.message || '未知错误'}`, true);
      }
    } finally {
      delete state.operationRetryLoading[operationId];
      if (activeHost()?.id === host?.id && selectedProject()?.id === project?.id) renderProjectMessages();
    }
  }

  async function retryMentionDelivery(receiptKey) {
    const project = selectedProject();
    const host = activeHost();
    const formatter = chatStateApi();
    const receipt = state.collaborationState?.deliveryReceipts?.[receiptKey];
    if (!project || !host || !receipt) return;
    if (state.deliveryRetryPending?.[receiptKey]) return;
    const delivery = receipt.deliveryId ? state.collaborationState?.deliveries?.[receipt.deliveryId] : null;
    const retry = formatter.buildDeliveryRetryRequest
      ? formatter.buildDeliveryRetryRequest(receipt, project.id, delivery)
      : null;
    if (!retry?.path) {
      showNotice('这个回执缺少可安全复用的 request_id 或目标 ID。', true);
      return;
    }
    state.deliveryRetryPending[receiptKey] = true;
    renderProjectMessages();
    try {
      const response = await request(host, retry.path, {
        method: retry.method,
        body: JSON.stringify(retry.body),
      });
      if (activeHost()?.id !== host.id || selectedProject()?.id !== project.id) return;
      const returned = response?.delivery || response?.receipt || response;
      // The create-or-reuse API intentionally returns only the safe delivery
      // identity. Mark the local receipt as reused after a successful retry so
      // the operator can see the idempotency outcome without another field
      // carrying provider or filesystem details.
      receipt.reused = true;
      if (returned && formatter.mergeCollaborationDeliveries) {
        mergeProjectDeliveryProjection(state.projectDeliveries, [returned], [returned]);
      }
      await loadProjectDeliveries(true);
      showNotice('已使用原 request_id 重试投递回执');
    } catch (error) {
      if (activeHost()?.id !== host.id || selectedProject()?.id !== project.id) return;
      if (error?.status === 409) {
        // Keep the original request identity and refresh the authoritative
        // version before the operator decides whether to retry again.
        await loadProjectDeliveries(true);
        showNotice('投递版本已变化，已刷新权威回执。请确认后重试。', true);
      } else {
        showNotice('投递重试失败，回执仍保留在当前视图。', true);
      }
    } finally {
      delete state.deliveryRetryPending[receiptKey];
      if (activeHost()?.id === host.id && selectedProject()?.id === project.id) renderProjectMessages();
    }
  }

  function renderCoordinatorSchedule(project, bots, tasks) {
    const select = $('coordinator-select');
    const button = $('coordinator-schedule-button');
    const stateBadge = $('coordinator-schedule-state');
    const summaryElement = $('coordinator-schedule-summary');
    const autoWorktree = $('coordinator-auto-worktree');
    const baseBranch = $('coordinator-base-branch');
    if (!select || !button || !stateBadge || !summaryElement) return;
    const coordinators = bots.filter((bot) => String(bot.role || '').trim().toLowerCase() === 'coordinator');
    const previous = select.value;
    select.replaceChildren();
    const placeholder = document.createElement('option');
    placeholder.value = '';
    placeholder.textContent = coordinators.length ? '选择 Coordinator' : '没有 Coordinator Bot';
    select.appendChild(placeholder);
    coordinators.forEach((bot) => {
      const option = document.createElement('option');
      option.value = bot.id;
      option.textContent = `${bot.name} · ${bot.role}`;
      select.appendChild(option);
    });
    select.value = coordinators.some((bot) => bot.id === previous) ? previous : coordinators[0]?.id || '';
    select.disabled = !coordinators.length || state.scheduleLoading;
    const autoCreateWorktree = autoWorktree ? autoWorktree.checked : true;
    const canSchedule = hasGrantedScope('task:write') && (!autoCreateWorktree || hasGrantedScope('project:write'));
    button.disabled = !project || !select.value || state.scheduleLoading || !canSchedule;
    if (autoWorktree) autoWorktree.disabled = !project || state.scheduleLoading || !hasGrantedScope('task:write');
    if (baseBranch) baseBranch.disabled = !project || state.scheduleLoading || !autoCreateWorktree || !hasGrantedScope('project:write');
    stateBadge.className = `status-pill${state.scheduleError ? ' error' : state.scheduleLoading ? '' : state.scheduleResult ? ' ok' : ''}`;
    stateBadge.textContent = state.scheduleLoading ? '调度中…' : state.scheduleError ? '调度失败' : state.scheduleResult ? '已返回结果' : '等待调度';
    summaryElement.textContent = '';
    if (state.scheduleError) {
      summaryElement.textContent = state.scheduleError;
      return;
    }
    if (state.scheduleResult) {
      const formatter = chatStateApi().formatScheduleResultSummary;
      const worktrees = (state.data?.worktrees || []).filter((worktree) => worktree.project_id === project?.id);
      const summary = formatter ? formatter(state.scheduleResult, taskNameMap(tasks), worktrees) : null;
      summaryElement.textContent = summary?.text || '调度结果已返回。';
    }
  }

  async function scheduleReadyTasks() {
    const project = selectedProject();
    const host = activeHost();
    const coordinator = $('coordinator-select')?.value || '';
    if (!project || !host || !coordinator) return showNotice('请选择 Coordinator Bot。', true);
    const autoCreateWorktree = $('coordinator-auto-worktree')?.checked !== false;
    const baseBranch = String($('coordinator-base-branch')?.value || '').trim();
    if (autoCreateWorktree && !hasGrantedScope('project:write')) {
      return showNotice('自动创建并绑定 Worktree 需要 project:write 权限，请取消勾选后调度。', true);
    }
    const requestId = createRequestId();
    if (!autoCreateWorktree) {
      rememberOperationRetryIntent(requestId, {
        method: 'POST',
        path: '/commands',
        body: {
          request_id: requestId,
          command: 'project.schedule',
          payload: { project_id: project.id, coordinator_bot_id: coordinator },
        },
      });
    }
    const scheduleRequest = Number(state.scheduleRequest || 0) + 1;
    state.scheduleRequest = scheduleRequest;
    state.scheduleLoading = true;
    state.scheduleError = '';
    renderCoordinatorSchedule(project, projectBots(project), projectTasks(project));
    try {
      const response = autoCreateWorktree
        ? await request(host, `/projects/${encodeURIComponent(project.id)}/schedule-provision`, {
          method: 'POST',
          body: JSON.stringify({
            coordinator_bot_id: coordinator,
            ...(baseBranch ? { base_branch: baseBranch } : {}),
            auto_create_worktree: true,
          }),
        })
        : await request(host, '/commands', {
          method: 'POST',
          body: JSON.stringify({
            request_id: requestId,
            command: 'project.schedule',
            payload: { project_id: project.id, coordinator_bot_id: coordinator },
          }),
        });
      if (activeHost()?.id !== host.id || selectedProject()?.id !== project.id || state.scheduleRequest !== scheduleRequest) return;
      state.scheduleResult = autoCreateWorktree ? response || {} : response?.result || {};
      await loadHost();
      if (activeHost()?.id === host.id && selectedProject()?.id === project.id) {
        showNotice('Coordinator 调度完成');
      }
    } catch (error) {
      if (activeHost()?.id !== host.id || selectedProject()?.id !== project.id || state.scheduleRequest !== scheduleRequest) return;
      state.scheduleError = error?.message || '未知错误';
      showNotice(`Coordinator 调度失败：${state.scheduleError}`, true);
    } finally {
      if (state.scheduleRequest === scheduleRequest && activeHost()?.id === host.id && selectedProject()?.id === project.id) {
        state.scheduleLoading = false;
        renderCoordinatorSchedule(project, projectBots(project), projectTasks(project));
      }
    }
  }

  function renderProjectPolicy(project = selectedProject()) {
    const select = $('project-merge-policy');
    const button = $('project-policy-save-button');
    const stateBadge = $('project-policy-state');
    const description = $('project-policy-description');
    if (!select || !button || !stateBadge || !description) return;
    const formatter = chatStateApi().normalizeMergePolicy;
    const policy = formatter ? formatter(project?.merge_policy, 'manual') : (project?.merge_policy || 'manual');
    select.innerHTML = mergePolicyOptions(policy);
    select.value = policy;
    const writable = Boolean(project && hasGrantedScope('project:write'));
    select.disabled = !writable || state.projectPolicySaving;
    button.disabled = !writable || state.projectPolicySaving;
    stateBadge.className = `status-pill${state.projectPolicySaving ? '' : writable ? ' ok' : ' error'}`;
    stateBadge.textContent = state.projectPolicySaving ? '保存中…' : writable ? '已加载' : '无写权限';
    description.textContent = project
      ? `当前持久化策略：${policy} · ${chatStateApi().formatMergePolicy?.(policy) || policy}。任务未设置覆盖策略时继承这里的默认值。`
      : '选择项目后加载持久化策略。';
  }

  async function saveProjectPolicy() {
    const project = selectedProject();
    const host = activeHost();
    const policy = $('project-merge-policy')?.value || '';
    if (!project || !host) return;
    if (!hasGrantedScope('project:write')) {
      showNotice('保存项目策略需要 project:write 权限。', true);
      return;
    }
    const requestId = Number(state.projectPolicyRequest || 0) + 1;
    state.projectPolicyRequest = requestId;
    state.projectPolicySaving = true;
    renderProjectPolicy(project);
    const isCurrent = () => state.projectPolicyRequest === requestId
      && activeHost()?.id === host.id
      && selectedProject()?.id === project.id;
    try {
      const response = await request(host, `/projects/${encodeURIComponent(project.id)}/policy`, {
        method: 'PATCH',
        body: JSON.stringify({ expected_version: project.version, merge_policy: policy }),
      });
      if (!isCurrent()) return;
      if (response?.project && Array.isArray(state.data?.projects)) {
        state.data.projects = state.data.projects.map((item) => item.id === project.id ? response.project : item);
      }
      state.mergePolicySelections = {};
      renderProjects();
      showNotice('项目合并策略已保存');
    } catch (error) {
      if (!isCurrent()) return;
      showNotice(`项目策略保存失败：${error?.message || '未知错误'}`, true);
      if (error?.status === 409) await loadHost();
    } finally {
      if (isCurrent()) {
        state.projectPolicySaving = false;
        renderProjectPolicy(selectedProject());
      }
    }
  }

  function renderProjects() {
    const projects = state.data?.projects || [];
    const select = $('project-select');
    select.innerHTML = projects.map((project) => `<option value="${escapeHtml(project.id)}">${escapeHtml(project.name)}</option>`).join('');
    $('project-list').innerHTML = projects.length ? projects.map((project) => `<div class="project-item ${project.id === state.activeProjectId ? 'active' : ''}" data-project-id="${escapeHtml(project.id)}"><strong>${escapeHtml(project.name)}</strong><small>${escapeHtml(project.root_path)}</small></div>`).join('') : '<p class="no-data">暂无项目</p>';
    $('project-list').querySelectorAll('[data-project-id]').forEach((item) => item.addEventListener('click', () => selectProject(item.dataset.projectId)));
    const project = selectedProject();
    state.activeProjectId = project?.id || null;
    select.value = state.activeProjectId || '';
    $('empty-state').hidden = projects.length > 0;
    $('workspace').hidden = projects.length === 0;
    if (project) renderWorkspace(project);
    renderProjectPolicy(project);
    saveState();
    renderCommandPalette();
  }

  function renderProjectHomeSummary(project) {
    const container = $('project-home-summary');
    if (!container || !project) return;
    const formatter = chatStateApi();
    const summary = formatter.buildProjectHomeSummary?.({
      ...state.data,
      collaborationState: state.collaborationState,
      project,
    }, { hostId: activeHost()?.id || '', projectId: project.id }) || {};
    const entries = [
      ['host-qualified project', summary.hostQualifiedProjectId || project.id],
      ['active runs', summary.activeRuns || 0],
      ['pending deliveries', summary.pendingDeliveries || 0],
      ['Needs You', summary.needsYou || 0],
      ['needs_reconcile', summary.needsReconcile || 0],
    ];
    container.replaceChildren(...entries.map(([label, value]) => {
      const item = document.createElement('div'); item.className = 'project-home-summary-item';
      const strong = document.createElement('strong'); strong.textContent = String(value); item.appendChild(strong);
      const small = document.createElement('small'); small.textContent = label; item.appendChild(small); return item;
    }));
    container.hidden = false;
  }

  function selectProject(projectId) {
    if (state.activeProjectId !== projectId) {
      clearWorktreeDiff();
      clearProjectScopedState();
    }
    state.activeProjectId = projectId;
    saveState();
    renderProjects();
  }

  function renderWorkspace(project) {
    if (state.diffProjectId && state.diffProjectId !== project.id) clearWorktreeDiff();
    const bots = projectBots(project);
    const tasks = projectTasks(project);
    const formatter = chatStateApi();
    if (formatter.seedCollaborationState) {
      state.collaborationState = formatter.seedCollaborationState(
        state.data?.events || [],
        state.data?.tasks || [],
        state.projectDeliveries || [],
        Object.values(state.collaborationState?.deliveryReceipts || {}),
      );
    }
    if (state.botMemoryProjectId && (state.botMemoryProjectId !== project.id
      || !bots.some((bot) => bot.id === state.selectedBotId))) clearBotMemoryState();
    $('project-name').textContent = project.name;
    $('project-path').textContent = project.root_path;
    $('project-stats').innerHTML = `<div><strong>${bots.length}</strong><small>Bots</small></div><div><strong>${tasks.length}</strong><small>任务</small></div><div><strong>${(state.data.runs || []).filter((run) => run.project_id === project.id).length}</strong><small>Runs</small></div>`;
    renderProjectHomeSummary(project);
    $('bots-list').innerHTML = bots.length ? bots.map((bot) => `<article class="resource-card" data-bot-id="${escapeHtml(bot.id)}"><strong>${escapeHtml(bot.name)}</strong><small>${escapeHtml(bot.role)}</small><span class="tag">${escapeHtml(bot.agent_kind)}</span><div class="resource-card-actions"><button class="button ghost small" type="button" data-action="bot-memory" data-id="${escapeHtml(bot.id)}">灵魂与记忆</button></div></article>`).join('') : '<p class="no-data">还没有 Bot，先添加一个角色。</p>';
    $('task-assignee').innerHTML = `<option value="">未分配</option>${bots.map((bot) => `<option value="${escapeHtml(bot.id)}">${escapeHtml(bot.name)} · ${escapeHtml(bot.role)}</option>`).join('')}`;
    renderTaskList(project, tasks);
    renderCoordinatorSchedule(project, bots, tasks);
    renderNeedsYou(project);
    loadProjectDecisions(project, false);
    if (state.projectMessagesProjectId !== project.id || state.projectMessagesHostId !== activeHost()?.id) {
      loadProjectMessages(state.projectMessagesFilterTaskId, false);
    } else {
      renderProjectMessages();
      loadProjectDeliveries(false);
    }
    tasks.forEach((task) => loadTaskDependencies(task.id));
    renderWorktrees(project, tasks);
    renderRuns(project, tasks, bots);
    renderArtifacts(project, tasks);
    renderBotMemoryPanel();
    renderEvents();
    renderAdapterProbe();
    renderProjectTools();
    loadProjectTools(project);
    if (state.filesProjectId !== project.id) {
      state.filesProjectId = project.id;
      state.filesPath = '';
      state.activeFilePath = null;
      state.activeFileHash = null;
      state.selectedFilePaths = new Set();
      $('file-editor').value = '';
      $('file-editor').disabled = true;
      $('file-save-button').disabled = true;
      $('file-delete-button').disabled = true;
      $('file-editor-meta').textContent = '选择文件后可以查看和保存。';
    }
    loadProjectFiles();
  }

  function filePathJoin(directory, name) {
    return directory ? `${directory}/${name}` : name;
  }

  function filePathFromInput(rawPath) {
    const trimmed = rawPath.trim();
    if (trimmed.startsWith('/') || !state.filesPath) return trimmed;
    const prefix = `${state.filesPath}/`;
    return trimmed === state.filesPath || trimmed.startsWith(prefix) ? trimmed : filePathJoin(state.filesPath, trimmed);
  }

  function renderFiles() {
    const list = $('files-list');
    const entries = state.filesEntries || [];
    const parent = state.filesPath.includes('/') ? state.filesPath.slice(0, state.filesPath.lastIndexOf('/')) : '';
    const rows = [];
    if (state.filesPath) rows.push(`<button class="file-entry directory" data-file-kind="directory" data-file-path="${escapeHtml(parent)}"><strong>↩ ..</strong><small>返回上级目录</small></button>`);
    rows.push(...entries.map((entry) => {
      const path = filePathJoin(state.filesPath, entry.name);
      const icon = entry.kind === 'directory' ? '▣' : '□';
      const checkbox = entry.kind === 'file' ? `<input type="checkbox" data-file-select="${escapeHtml(path)}" ${state.selectedFilePaths.has(path) ? 'checked' : ''} aria-label="选择 ${escapeHtml(entry.name)}" />` : '';
      return `<div class="file-entry ${entry.kind}" data-file-kind="${escapeHtml(entry.kind)}" data-file-path="${escapeHtml(path)}">${checkbox}<span><strong>${icon} ${escapeHtml(entry.name)}</strong><small>${entry.kind === 'directory' ? '目录' : formatBytes(entry.size_bytes)}</small></span></div>`;
    }));
    list.innerHTML = rows.length ? rows.join('') : '<p class="no-data">这个目录为空。</p>';
    $('files-path').value = state.filesPath;
    updateFileBatchControls();
  }

  function updateFileBatchControls() {
    const disabled = state.selectedFilePaths.size === 0;
    $('files-batch-delete-button').disabled = disabled || !canWriteFiles();
    $('files-batch-copy-button').disabled = disabled || !canWriteFiles();
    $('files-batch-move-button').disabled = disabled || !canWriteFiles();
    $('directory-new-button').disabled = !canWriteFiles();
    $('file-new-button').disabled = !canWriteFiles();
    $('file-save-button').disabled = !state.activeFilePath || !canWriteFiles();
    $('file-delete-button').disabled = !state.activeFilePath || !canWriteFiles();
  }

  async function loadProjectFiles(path = state.filesPath) {
    const project = selectedProject();
    if (!project) return;
    try {
      const requestedPath = path || '';
      const query = new URLSearchParams();
      if (requestedPath) query.set('path', requestedPath);
      const suffix = query.toString() ? `?${query}` : '';
      const response = await request(activeHost(), `/projects/${project.id}/files${suffix}`);
      const nextPath = response.path || '';
      if (state.filesPath !== nextPath) state.selectedFilePaths = new Set();
      state.filesPath = nextPath;
      state.filesEntries = response.entries || [];
      renderFiles();
    } catch (error) {
      $('files-list').innerHTML = `<p class="no-data">文件加载失败：${escapeHtml(error.message)}</p>`;
    }
  }

  async function openProjectFile(path) {
    const project = selectedProject();
    if (!project) return;
    try {
      const encodedPath = path.split('/').map(encodeURIComponent).join('/');
      const response = await request(activeHost(), `/projects/${project.id}/files/${encodedPath}`);
      state.activeFilePath = response.path;
      state.activeFileHash = response.sha256;
      $('file-editor').value = response.content;
      $('file-editor').disabled = !canWriteFiles();
      $('file-save-button').disabled = !canWriteFiles();
      $('file-delete-button').disabled = !canWriteFiles();
      $('file-editor-meta').textContent = `${response.path} · ${formatBytes(response.size_bytes)} · ${response.sha256.slice(0, 12)}`;
    } catch (error) { showNotice(`文件读取失败：${error.message}`, true); }
  }

  async function saveProjectFile() {
    const project = selectedProject();
    if (!project || !state.activeFilePath) return;
    try {
      const encodedPath = state.activeFilePath.split('/').map(encodeURIComponent).join('/');
      const response = await request(activeHost(), `/projects/${project.id}/files/${encodedPath}`, {
        method: 'PUT',
        body: JSON.stringify({ content: $('file-editor').value, expected_hash: state.activeFileHash }),
      });
      state.activeFileHash = response.sha256;
      $('file-editor-meta').textContent = `${response.path} · ${formatBytes(response.size_bytes)} · ${response.sha256.slice(0, 12)}`;
      await loadProjectFiles(state.filesPath);
      showNotice('文件已保存');
    } catch (error) { showNotice(`文件保存失败：${error.message}`, true); }
  }

  async function createProjectFile() {
    const project = selectedProject();
    if (!project) return;
    const suggested = state.filesPath ? `${state.filesPath}/` : '';
    const rawPath = window.prompt('输入项目内相对文件路径', suggested);
    if (!rawPath || !rawPath.trim()) return;
    const path = filePathFromInput(rawPath);
    try {
      const encodedPath = path.split('/').map(encodeURIComponent).join('/');
      await request(activeHost(), `/projects/${project.id}/files/${encodedPath}`, {
        method: 'PUT',
        body: JSON.stringify({ content: '', expected_hash: null }),
      });
      state.filesPath = path.includes('/') ? path.slice(0, path.lastIndexOf('/')) : '';
      await loadProjectFiles(state.filesPath);
      await openProjectFile(path);
      showNotice('文件已创建');
    } catch (error) { showNotice(`文件创建失败：${error.message}`, true); }
  }

  async function createProjectDirectory() {
    const project = selectedProject();
    if (!project) return;
    const suggested = state.filesPath ? `${state.filesPath}/` : '';
    const rawPath = window.prompt('输入项目内相对目录路径', suggested);
    if (!rawPath || !rawPath.trim()) return;
    const path = filePathFromInput(rawPath);
    try {
      await request(activeHost(), `/projects/${project.id}/directories`, {
        method: 'POST',
        body: JSON.stringify({ path }),
      });
      await loadProjectFiles(state.filesPath);
      showNotice('目录已创建');
    } catch (error) { showNotice(`目录创建失败：${error.message}`, true); }
  }

  async function batchDeleteProjectFiles() {
    const project = selectedProject();
    const paths = [...state.selectedFilePaths];
    if (!project || !paths.length || !window.confirm(`删除选中的 ${paths.length} 个文件？`)) return;
    try {
      await request(activeHost(), `/projects/${project.id}/files/batch-delete`, {
        method: 'POST',
        body: JSON.stringify({ files: paths.map((path) => ({ path, expected_hash: null })) }),
      });
      state.selectedFilePaths = new Set();
      await loadProjectFiles(state.filesPath);
      showNotice('文件已批量删除');
    } catch (error) { showNotice(`批量删除失败：${error.message}`, true); }
  }

  async function batchTransferProjectFiles(moveFiles) {
    const project = selectedProject();
    const paths = [...state.selectedFilePaths];
    if (!project || !paths.length) return;
    const operation = moveFiles ? '移动' : '复制';
    const rawDirectory = window.prompt(`输入批量${operation}的目标目录，留空表示项目根目录`, state.filesPath);
    if (rawDirectory === null) return;
    const destinationDirectory = rawDirectory.trim() ? filePathFromInput(rawDirectory) : '';
    const files = paths.map((source) => {
      const name = source.slice(source.lastIndexOf('/') + 1);
      return { source, destination: filePathJoin(destinationDirectory, name), expected_hash: null };
    });
    if (!window.confirm(`${operation}选中的 ${paths.length} 个文件到 ${destinationDirectory || '项目根目录'}？`)) return;
    try {
      await request(activeHost(), `/projects/${project.id}/files/${moveFiles ? 'batch-move' : 'batch-copy'}`, {
        method: 'POST',
        body: JSON.stringify({ files }),
      });
      state.selectedFilePaths = new Set();
      await loadProjectFiles(state.filesPath);
      showNotice(`文件已批量${operation}`);
    } catch (error) { showNotice(`批量${operation}失败：${error.message}`, true); }
  }

  async function deleteProjectFile() {
    const project = selectedProject();
    if (!project || !state.activeFilePath || !window.confirm(`删除 ${state.activeFilePath}？`)) return;
    try {
      const encodedPath = state.activeFilePath.split('/').map(encodeURIComponent).join('/');
      await request(activeHost(), `/projects/${project.id}/files/${encodedPath}`, {
        method: 'DELETE',
        body: JSON.stringify({ expected_hash: state.activeFileHash }),
      });
      const directory = state.activeFilePath.includes('/') ? state.activeFilePath.slice(0, state.activeFilePath.lastIndexOf('/')) : '';
      state.activeFilePath = null;
      state.activeFileHash = null;
      $('file-editor').value = '';
      $('file-editor').disabled = true;
      $('file-save-button').disabled = true;
      $('file-delete-button').disabled = true;
      $('file-editor-meta').textContent = '选择文件后可以查看和保存。';
      await loadProjectFiles(directory);
      showNotice('文件已删除');
    } catch (error) { showNotice(`文件删除失败：${error.message}`, true); }
  }

  function mergeEvaluationControls(task) {
    const eligible = ['review', 'completed'].includes(task.status) && task.delivery_status === 'proposed';
    if (!eligible) return '';
    const taskId = escapeHtml(task.id);
    const project = selectedProject();
    const effective = effectiveMergePolicyDetails(project, task);
    const selectedPolicy = state.mergePolicySelections?.[task.id] || effective.policy;
    const response = state.mergeEvaluations?.[task.id];
    const loading = Boolean(state.mergeEvaluationLoading?.[task.id]);
    const formatter = chatStateApi().formatMergeEvaluation;
    const formatted = response && formatter ? formatter(response) : null;
    const decisionValue = typeof formatted?.decision === 'string' ? formatted.decision : formatted?.decision?.deny ? 'deny' : '';
    const result = formatted
      ? `<div class="merge-evaluation-result" data-merge-result="${taskId}"><span>effective_policy：${escapeHtml(formatted.effectivePolicy || 'unknown')} · ${escapeHtml(formatted.effectivePolicyLabel)}</span><span>decision：${escapeHtml(decisionValue || 'unknown')} · ${escapeHtml(formatted.decisionLabel)}</span>${formatted.applied ? '<span class="merge-applied">applied：true · 已推进为 approved</span>' : '<span>applied：false</span>'}</div>`
      : '';
    const options = mergePolicyOptions(selectedPolicy);
    return `<div class="merge-evaluation" data-merge-form="${taskId}">
      <div class="merge-evaluation-heading"><strong>交付策略评估</strong><span class="muted">仅限 review / completed 且 delivery 为 proposed</span></div>
      <div class="merge-effective-policy">当前生效策略：${escapeHtml(effective.policy)} · ${escapeHtml(effective.label)}${effective.inherited ? ' · 继承项目默认' : ' · 任务覆盖'}</div>
      <label class="merge-policy-field">策略<select id="merge-policy-${taskId}" data-merge-policy="${taskId}">${options}</select></label>
      <div class="merge-condition-grid">
        <label><input type="checkbox" data-merge-condition="tests_passed" data-merge-task-id="${taskId}" />tests_passed</label>
        <label><input type="checkbox" data-merge-condition="review_approved" data-merge-task-id="${taskId}" />review_approved</label>
        <label><input type="checkbox" data-merge-condition="coordinator_recommends_approval" data-merge-task-id="${taskId}" />coordinator_recommends_approval</label>
        <label><input type="checkbox" data-merge-condition="apply_if_approved" data-merge-task-id="${taskId}" />apply_if_approved</label>
      </div>
      <button class="button primary small" data-action="evaluate-delivery" data-id="${taskId}" ${loading ? 'disabled' : ''}>${loading ? '评估中…' : '评估策略'}</button>
      ${result}
    </div>`;
  }

  function renderTaskFilters(project = selectedProject(), tasks = projectTasks(project)) {
    const toolbar = $('task-filters');
    const statusList = $('task-status-filters');
    const search = $('task-search-input');
    const botFilter = $('task-bot-filter');
    if (!toolbar || !statusList || !search || !botFilter) return;
    const formatter = chatStateApi();
    const groups = formatter.taskStatusFilterCounts
      ? formatter.taskStatusFilterCounts(tasks)
      : [{ id: 'all', label: '全部', count: tasks.length, statuses: null }];
    clearElement(statusList);
    groups.forEach((group) => {
      const button = document.createElement('button');
      button.type = 'button';
      button.className = `task-filter-chip${state.taskFilterStatus === group.id ? ' active' : ''}`;
      button.dataset.taskStatusFilter = group.id;
      button.setAttribute('aria-pressed', String(state.taskFilterStatus === group.id));
      button.textContent = `${group.label} ${group.count}`;
      statusList.appendChild(button);
    });
    search.value = state.taskFilterQuery;
    const selectedBotId = state.taskFilterBotId;
    clearElement(botFilter);
    const allBots = document.createElement('option');
    allBots.value = '';
    allBots.textContent = '全部指派 Bot';
    botFilter.appendChild(allBots);
    projectBots(project).forEach((bot) => {
      const option = document.createElement('option');
      option.value = bot.id;
      option.textContent = bot.name || bot.id;
      botFilter.appendChild(option);
    });
    botFilter.value = projectBots(project).some((bot) => bot.id === selectedBotId) ? selectedBotId : '';
    toolbar.hidden = !project;
  }

  function filteredTaskList(tasks) {
    const formatter = chatStateApi();
    if (formatter.filterTasks) {
      return formatter.filterTasks(tasks, {
        status: state.taskFilterStatus,
        query: state.taskFilterQuery,
        botId: state.taskFilterBotId,
      });
    }
    return tasks;
  }

  function renderTask(task) {
    const project = selectedProject();
    const bots = projectBots(project);
    const tasks = projectTasks(project);
    const bot = bots.find((item) => item.id === task.assignee_bot_id);
    const taskId = escapeHtml(task.id);
    const dependencies = Array.isArray(state.taskDependencies?.[task.id]) ? state.taskDependencies[task.id] : [];
    const dependencyIds = new Set(dependencies.map((dependency) => dependency?.depends_on_task_id));
    const dependencyLabels = dependencies.map((dependency) => {
      const dependencyTask = tasks.find((item) => item.id === dependency?.depends_on_task_id);
      return dependencyTask?.title || dependency?.depends_on_task_id || '未知任务';
    });
    const dependencyError = state.taskDependenciesErrors?.[task.id] || '';
    const dependencyLoading = Boolean(state.taskDependenciesLoading?.[task.id]);
    const taskWritable = hasGrantedScope('task:write');
    const effective = effectiveMergePolicyDetails(project, task);
    const taskOverride = String(task.merge_policy_override || '').trim();
    const taskPolicyOptions = mergePolicyOptions(taskOverride, true, `继承项目默认（${effective.label}）`);
    const assigneeOptions = [`<option value="">未分配</option>`, ...bots.map((candidate) => `<option value="${escapeHtml(candidate.id)}" ${candidate.id === task.assignee_bot_id ? 'selected' : ''}>${escapeHtml(candidate.name)} · ${escapeHtml(candidate.role)}</option>`)].join('');
    const dependencyOptions = [`<option value="">添加前置任务</option>`, ...tasks.filter((candidate) => candidate.id !== task.id && !dependencyIds.has(candidate.id)).map((candidate) => `<option value="${escapeHtml(candidate.id)}">${escapeHtml(candidate.title)}</option>`)].join('');
    const dependencyText = dependencyLoading
      ? '正在加载依赖…'
      : dependencyError
        ? `依赖加载失败：${dependencyError}`
        : dependencyLabels.length
          ? `前置依赖：${dependencyLabels.join('、')}`
          : '暂无前置依赖';
    const workflowNext = { backlog: 'ready', ready: 'dispatching', running: 'review', review: 'completed', failed: 'ready', completed: 'archived' }[task.status];
    const deliveryNext = { none: 'proposed', proposed: 'approved', merge_failed: 'merging' }[task.delivery_status];
    const retryButton = task.status === 'failed'
      ? `<button class="button ghost small retry-task-button" data-action="retry-task" data-id="${taskId}" ${taskWritable ? '' : 'disabled'}>重试（重置为 Ready）</button>`
      : '';
    return `<article class="task-row" data-task-id="${taskId}"><div class="task-row-main"><strong>${escapeHtml(task.title)}</strong><small>${escapeHtml(task.description || '没有描述')} · ${bot ? `分配给 ${escapeHtml(bot.name)}` : '未分配'}</small><div class="task-policy-panel"><div class="task-policy-effective">生效策略：${escapeHtml(effective.policy)} · ${escapeHtml(effective.label)}${effective.inherited ? ' · 继承项目默认' : ' · 任务覆盖'}</div><label class="task-policy-field">任务策略覆盖<select id="task-policy-${taskId}" data-task-policy="${taskId}" ${taskWritable ? '' : 'disabled'}>${taskPolicyOptions}</select></label></div><label class="task-assignee-field">Worker Bot<select id="task-assignee-${taskId}" data-task-assignee="${taskId}" ${taskWritable ? '' : 'disabled'}>${assigneeOptions}</select></label><div class="task-dependency-panel"><span class="task-dependency-summary">${escapeHtml(dependencyText)}</span><div class="task-dependency-controls"><select id="task-dependency-${taskId}" data-dependency-select="${taskId}" ${taskWritable ? '' : 'disabled'}>${dependencyOptions}</select><button class="button ghost small" type="button" data-action="add-dependency" data-id="${taskId}" ${taskWritable ? '' : 'disabled'}>添加依赖</button></div></div>${mergeEvaluationControls(task)}</div><div class="task-row-actions"><span class="task-status ${escapeHtml(task.status)}">${escapeHtml(task.status)}</span><span class="delivery-status ${escapeHtml(task.delivery_status)}">${escapeHtml(task.delivery_status)}</span>${retryButton}${workflowNext ? `<button class="button ghost small" data-action="task-status" data-id="${taskId}" data-next="${workflowNext}">${escapeHtml(workflowNext)}</button>` : ''}${deliveryNext ? `<button class="button ghost small" data-action="delivery-status" data-id="${taskId}" data-next="${deliveryNext}">${escapeHtml(deliveryNext)}</button>` : ''}</div></article>`;
  }

  function renderTaskList(project = selectedProject(), tasks = projectTasks(project)) {
    if (!$('tasks-list')) return;
    renderTaskFilters(project, tasks);
    const visibleTasks = filteredTaskList(tasks);
    $('tasks-list').innerHTML = visibleTasks.length
      ? visibleTasks.map(renderTask).join('')
      : `<p class="no-data">${tasks.length ? '没有匹配当前筛选条件的任务。' : '还没有任务，创建一个任务开始协作。'}</p>`;
  }

  function renderEvents() {
    const events = state.data?.events || [];
    const filter = ($('event-filter')?.value || '').trim().toLowerCase();
    const visibleEvents = filter
      ? events.filter((event) => `${event.name} ${event.entity_type} ${event.entity_id} ${chatStateApi().formatEventReason?.(event) || ''}`.toLowerCase().includes(filter))
      : events;
    $('event-cursor').textContent = `序列 ${state.data?.last_event_seq || 0}`;
    $('events-list').innerHTML = visibleEvents.length ? visibleEvents.slice(-30).reverse().map((event) => {
      const reason = chatStateApi().formatEventReason?.(event) || '';
      return `<div class="event-row"><div><strong>${escapeHtml(event.name)}</strong><div class="muted">${escapeHtml(event.entity_type)} · ${escapeHtml(event.entity_id)}</div>${reason ? `<div class="event-reason">${escapeHtml(reason)}</div>` : ''}</div><small>#${escapeHtml(event.sequence)}</small></div>`;
    }).join('') : `<p class="no-data">${filter ? '没有匹配的事件。' : '暂无事件。'}</p>`;
  }

  function clearElement(element) {
    while (element?.firstChild) element.removeChild(element.firstChild);
  }

  function appendDiffPatch(pre, patch) {
    clearElement(pre);
    const lines = String(patch || '').split('\n');
    lines.forEach((rawLine, index) => {
      const line = rawLine.endsWith('\r') ? rawLine.slice(0, -1) : rawLine;
      const row = document.createElement('span');
      if (line.startsWith('@@')) row.className = 'diff-line-hunk';
      else if (line.startsWith('+++') || line.startsWith('---') || line.startsWith('diff ') || line.startsWith('index ')) row.className = 'diff-line-meta';
      else if (line.startsWith('+')) row.className = 'diff-line-add';
      else if (line.startsWith('-')) row.className = 'diff-line-delete';
      else row.className = 'diff-line-context';
      row.textContent = line;
      pre.appendChild(row);
      if (index < lines.length - 1) pre.appendChild(document.createTextNode('\n'));
    });
  }

  function renderDiffFileList(container, files) {
    clearElement(container);
    if (!files.length) return;
    const heading = document.createElement('div');
    heading.className = 'worktree-diff-files-heading';
    heading.textContent = `变更文件（${files.length}）`;
    container.appendChild(heading);
    files.forEach((file) => {
      const row = document.createElement('div');
      row.className = 'worktree-diff-file-row';
      const path = document.createElement('code');
      path.className = 'worktree-diff-file-path';
      path.textContent = String(file?.path || '未知路径');
      const status = document.createElement('span');
      status.className = 'worktree-diff-file-status';
      status.textContent = String(file?.status || '未知');
      const stats = document.createElement('span');
      stats.className = 'worktree-diff-file-stats';
      const formatter = chatStateApi().formatWorktreeDiffFileStats || chatStateApi().formatDiffFileStats;
      stats.textContent = formatter ? formatter(file) : `+${Number(file?.insertions || 0)} / -${Number(file?.deletions || 0)}`;
      row.append(path, status, stats);
      container.appendChild(row);
    });
  }

  function renderWorktreeDiff() {
    const panel = $('worktree-diff-panel');
    if (!panel) return;
    const summary = $('worktree-diff-summary');
    const stateBadge = $('worktree-diff-state');
    const truncated = $('worktree-diff-truncated');
    const files = $('worktree-diff-files');
    const empty = $('worktree-diff-empty');
    const patch = $('worktree-diff-patch');
    const host = activeHost();
    const visible = Boolean(state.diffWorktreeId)
      && (!state.diffHostId || state.diffHostId === host?.id)
      && (!state.diffProjectId || state.diffProjectId === selectedProject()?.id);
    panel.hidden = !visible;
    if (!visible) {
      summary.textContent = '';
      stateBadge.hidden = true;
      truncated.hidden = true;
      truncated.textContent = '';
      clearElement(files);
      empty.hidden = true;
      empty.textContent = '';
      patch.hidden = true;
      clearElement(patch);
      return;
    }

    clearElement(files);
    clearElement(patch);
    truncated.hidden = true;
    truncated.textContent = '';
    empty.hidden = true;
    empty.textContent = '';
    patch.hidden = true;
    stateBadge.hidden = true;
    if (state.diffLoading && !state.diffData) {
      summary.textContent = '正在加载 Worktree Diff…';
      return;
    }
    if (state.diffError) {
      summary.textContent = `Diff 加载失败：${state.diffError}`;
      empty.hidden = false;
      empty.textContent = '请刷新 Diff 重试。';
      return;
    }
    const diff = state.diffData;
    if (!diff) {
      summary.textContent = state.diffLoading ? '正在刷新 Worktree Diff…' : '暂无 Diff 数据。';
      return;
    }
    const formatter = chatStateApi().formatWorktreeDiffSummary || chatStateApi().formatDiffSummary;
    const totals = chatStateApi().worktreeDiffTotals
      ? chatStateApi().worktreeDiffTotals(diff)
      : { fileCount: (diff.files || []).length, insertions: 0, deletions: 0 };
    const branch = document.createElement('strong');
    branch.textContent = String(diff.branch || '未知分支');
    summary.appendChild(branch);
    const dirtyBadge = document.createElement('span');
    dirtyBadge.className = `status-pill ${diff.dirty ? 'error' : 'ok'}`;
    dirtyBadge.textContent = diff.dirty ? '有未提交修改' : '干净';
    summary.appendChild(dirtyBadge);
    const details = document.createElement('span');
    details.className = 'worktree-diff-summary-details';
    details.textContent = formatter
      ? formatter(diff).replace(`${diff.branch || '未知分支'} · `, '').replace(`${diff.dirty ? '有未提交修改' : '干净'} · `, '')
      : `${totals.fileCount} 个文件 · +${totals.insertions} / -${totals.deletions}`;
    summary.appendChild(details);
    stateBadge.hidden = false;
    stateBadge.className = `status-pill ${diff.dirty ? 'error' : 'ok'}`;
    stateBadge.textContent = diff.dirty ? 'Dirty' : 'Clean';
    const truncationFormatter = chatStateApi().formatWorktreeDiffTruncation || chatStateApi().formatDiffTruncation;
    const truncationMessage = truncationFormatter ? truncationFormatter(diff) : '';
    if (truncationMessage) {
      truncated.hidden = false;
      truncated.textContent = truncationMessage;
    }
    const diffFiles = Array.isArray(diff.files) ? diff.files : [];
    renderDiffFileList(files, diffFiles);
    if (!diff.dirty && !diffFiles.length && !diff.patch) {
      empty.hidden = false;
      empty.textContent = 'Worktree 干净，没有未提交修改。';
      return;
    }
    if (!diffFiles.length && !diff.patch) {
      empty.hidden = false;
      empty.textContent = '没有可显示的文件变更。';
      return;
    }
    if (diff.patch) {
      patch.hidden = false;
      appendDiffPatch(patch, diff.patch);
    }
  }

  function clearWorktreeDiff() {
    const clearer = chatStateApi().clearWorktreeDiffState;
    if (clearer) Object.assign(state, clearer(state));
    else {
      state.diffHostId = null;
      state.diffProjectId = null;
      state.diffWorktreeId = null;
      state.diffData = null;
      state.diffLoading = false;
      state.diffError = '';
      state.diffRequest = Number(state.diffRequest || 0) + 1;
    }
    renderWorktreeDiff();
  }

  async function loadWorktreeDiff(id) {
    const host = activeHost();
    const project = selectedProject();
    const worktree = state.data?.worktrees?.find((item) => item.id === id);
    if (!host || !project || !worktree || worktree.project_id !== project.id || worktree.status === 'removed') {
      clearWorktreeDiff();
      return;
    }
    const requestId = Number(state.diffRequest || 0) + 1;
    const sameWorktree = state.diffWorktreeId === id && state.diffHostId === host.id && state.diffProjectId === project.id;
    state.diffRequest = requestId;
    state.diffHostId = host.id;
    state.diffProjectId = project.id;
    state.diffWorktreeId = id;
    state.diffData = sameWorktree ? state.diffData : null;
    state.diffLoading = true;
    state.diffError = '';
    renderWorktreeDiff();
    const isCurrent = () => state.diffRequest === requestId
      && state.diffWorktreeId === id
      && state.diffHostId === host.id
      && state.diffProjectId === project.id
      && activeHost()?.id === host.id
      && selectedProject()?.id === project.id;
    try {
      const query = new URLSearchParams({ max_bytes: String(MAX_WORKTREE_DIFF_BYTES) });
      const response = await request(host, `/worktrees/${encodeURIComponent(id)}/diff?${query}`);
      if (!isCurrent()) return;
      state.diffData = response;
      state.diffError = '';
    } catch (error) {
      if (!isCurrent()) return;
      state.diffError = error?.message || '未知错误';
    } finally {
      if (isCurrent()) {
        state.diffLoading = false;
        renderWorktreeDiff();
      }
    }
  }

  function refreshWorktreeDiff() {
    if (state.diffWorktreeId) loadWorktreeDiff(state.diffWorktreeId);
  }

  function renderWorktrees(project, tasks) {
    const worktrees = (state.data.worktrees || []).filter((worktree) => worktree.project_id === project.id);
    if (state.diffWorktreeId && (!worktrees.some((worktree) => worktree.id === state.diffWorktreeId)
      || worktrees.find((worktree) => worktree.id === state.diffWorktreeId)?.status === 'removed')) {
      clearWorktreeDiff();
    }
    $('worktree-task').innerHTML = `<option value="">不关联任务</option>${tasks.map((task) => `<option value="${escapeHtml(task.id)}">${escapeHtml(task.title)}</option>`).join('')}`;
    $('run-worktree').innerHTML = `<option value="">使用项目目录</option>${worktrees.filter((worktree) => !['removed', 'removing', 'provisioning'].includes(worktree.status)).map((worktree) => `<option value="${escapeHtml(worktree.id)}">${escapeHtml(worktree.branch)} · ${escapeHtml(worktree.status)}</option>`).join('')}`;
    $('worktrees-list').innerHTML = worktrees.length ? worktrees.map((worktree) => `<article class="resource-card"><strong>${escapeHtml(worktree.branch)}</strong><small>${escapeHtml(worktree.status)} · version ${escapeHtml(worktree.version)}</small><div class="artifact-meta">${escapeHtml(worktree.path)}</div><div class="resource-card-actions"><button class="button ghost" data-action="worktree-status" data-id="${escapeHtml(worktree.id)}">检查状态</button>${worktree.status !== 'removed' ? `<button class="button ghost" data-action="worktree-diff" data-id="${escapeHtml(worktree.id)}">查看 Diff</button>` : ''}${!['removed', 'removing'].includes(worktree.status) ? `<button class="button ghost" data-action="cleanup-worktree" data-id="${escapeHtml(worktree.id)}" data-force="false">清理</button><button class="button ghost" data-action="cleanup-worktree" data-id="${escapeHtml(worktree.id)}" data-force="true">强制清理</button>` : ''}</div></article>`).join('') : '<p class="no-data">还没有 Worktree。</p>';
    renderWorktreeDiff();
  }

  function runRecoveryReason(runId) {
    const event = (state.data?.events || []).slice().reverse().find((item) => item
      && item.name === 'run.status_changed'
      && item.entity_id === runId
      && item.payload?.reason === 'host_restarted');
    return event ? (chatStateApi().formatEventReason?.(event) || 'Host 重启恢复（reason: host_restarted）') : '';
  }

  function renderRunLaunchWarnings() {
    const element = $('run-launch-warnings');
    if (!element) return;
    if (!state.launchWarnings.length) {
      element.hidden = true;
      element.innerHTML = '';
      return;
    }
    const runLabel = state.launchWarningRunId ? `Run ${escapeHtml(state.launchWarningRunId)}` : 'Run';
    element.hidden = false;
    element.innerHTML = `<strong>${runLabel} 启动提示</strong><ul>${state.launchWarnings.map((warning) => `<li>${escapeHtml(warning)}</li>`).join('')}</ul>`;
  }

  function launchWizardRuns(project = selectedProject()) {
    if (!project) return [];
    return (state.data?.runs || []).filter((run) => run.project_id === project.id
      && ['queued', 'completed', 'failed', 'cancelled'].includes(String(run.status || '').toLowerCase()));
  }

  function launchWizardRun(runId = state.launchWizardRunId) {
    return (state.data?.runs || []).find((run) => run.id === runId) || null;
  }

  function launchWizardBot(run) {
    return run ? (state.data?.bots || []).find((bot) => bot.id === run.bot_id) || null : null;
  }

  function launchWizardRequiredScopes() {
    const scopes = (state.projectTools || []).flatMap((tool) => Array.isArray(tool?.required_scopes)
      ? tool.required_scopes
      : []);
    return [...new Set(scopes.map((scope) => String(scope || '').trim()).filter(Boolean))];
  }

  function launchWizardAdapter(run) {
    if (!run || !Array.isArray(state.adapterProbe)) return null;
    return state.adapterProbe.find((report) => report.kind === run.agent_kind) || null;
  }

  function launchWizardAction(run) {
    return run && run.status === 'queued' ? 'start' : 'restart';
  }

  function renderLaunchWizardRunOptions(project = selectedProject(), tasks = projectTasks(project), bots = projectBots(project)) {
    const select = $('launch-wizard-run');
    if (!select) return;
    const runs = launchWizardRuns(project);
    const previous = state.launchWizardRunId;
    select.innerHTML = runs.length ? runs.slice().reverse().map((run) => {
      const task = tasks.find((item) => item.id === run.task_id);
      const bot = bots.find((item) => item.id === run.bot_id);
      const action = launchWizardAction(run) === 'restart' ? '重启' : '启动';
      return `<option value="${escapeHtml(run.id)}">${escapeHtml(task?.title || run.task_id)} · ${escapeHtml(bot?.name || run.bot_id)} · ${escapeHtml(run.status)} · ${action}</option>`;
    }).join('') : '<option value="">没有可启动的 Run</option>';
    const selected = runs.some((run) => run.id === previous) ? previous : runs[0]?.id || '';
    select.value = selected;
    if (selected !== state.launchWizardRunId) {
      state.launchWizardRunId = selected || null;
      state.launchWizardReadiness = null;
      state.launchWizardResult = null;
      state.launchWizardError = '';
    }
  }

  function renderLaunchWizard() {
    const dialog = $('launch-wizard-dialog');
    const select = $('launch-wizard-run');
    const readinessElement = $('launch-wizard-readiness');
    const scopesElement = $('launch-wizard-scopes');
    const resultElement = $('launch-wizard-result');
    const errorElement = $('launch-wizard-error');
    const submit = $('launch-wizard-submit-button');
    const retry = $('launch-wizard-retry-button');
    const modelSelect = $('launch-wizard-model');
    const customModelField = $('launch-wizard-custom-model-field');
    const customModel = $('launch-wizard-custom-model');
    const commandOverride = $('launch-wizard-command-override');
    const autoAttach = $('launch-wizard-auto-attach-mcp');
    if (!dialog || !select || !readinessElement || !scopesElement || !resultElement || !errorElement || !submit || !retry || !modelSelect || !customModelField || !customModel || !commandOverride || !autoAttach) return;
    const run = launchWizardRun();
    const bot = launchWizardBot(run);
    const host = activeHost();
    const requiredScopes = launchWizardRequiredScopes();
    const grantedScopes = Array.isArray(host?.grantedScopes) ? host.grantedScopes : null;
    const adapter = launchWizardAdapter(run);
    const modelChoices = new Set([...modelSelect.options].map((option) => option.value).filter(Boolean));
    const selectedCustomModel = modelSelect.value === 'custom';
    if (state.launchWizardModel && !modelChoices.has(state.launchWizardModel)) {
      modelSelect.value = 'custom';
      customModel.value = state.launchWizardModel;
    } else if (!state.launchWizardModel && selectedCustomModel) {
      modelSelect.value = 'custom';
    } else {
      modelSelect.value = state.launchWizardModel || '';
      if (modelSelect.value === 'custom') customModel.value = state.launchWizardModel === 'custom' ? '' : state.launchWizardModel;
    }
    customModelField.hidden = modelSelect.value !== 'custom';
    commandOverride.value = state.launchWizardCommandOverride;
    autoAttach.checked = Boolean(state.launchWizardAutoAttachMcp);
    scopesElement.textContent = chatStateApi().formatLaunchWizardScopeSummary
      ? chatStateApi().formatLaunchWizardScopeSummary(grantedScopes, requiredScopes)
      : `当前 Host scope：${grantedScopes?.join(', ') || '未读取'}`;

    const readiness = chatStateApi().assessLaunchReadiness
      ? chatStateApi().assessLaunchReadiness({
        run,
        bot,
        adapter,
        model: state.launchWizardModel,
        autoAttachMcp: state.launchWizardAutoAttachMcp,
        commandOverride: state.launchWizardCommandOverride,
        grantedScopes,
        requiredScopes,
      })
      : { status: 'ready', ready: true, warnings: [], errors: [] };
    state.launchWizardReadiness = readiness;
    const statusLabel = readiness.status === 'blocked'
      ? '需要处理安全检查'
      : readiness.status === 'ready_with_warnings' ? '可以启动，但有提示' : '已通过安全检查';
    const messages = [...(readiness.errors || []), ...(readiness.warnings || [])];
    readinessElement.className = `launch-wizard-readiness ${readiness.status === 'blocked' ? 'blocked' : readiness.status === 'ready_with_warnings' ? 'warning' : ''}`;
    readinessElement.innerHTML = `<strong>Readiness · ${escapeHtml(statusLabel)}</strong>${messages.length ? `<ul>${messages.map((message) => `<li>${escapeHtml(message)}</li>`).join('')}</ul>` : '<p>适配器、Run 状态和 scope 选择可以交给 Host 执行。</p>'}`;
    const result = state.launchWizardResult;
    resultElement.hidden = !result;
    if (result) {
      const warningList = result.warnings?.length ? `<ul>${result.warnings.map((warning) => `<li>${escapeHtml(warning)}</li>`).join('')}</ul>` : '';
      resultElement.className = `launch-wizard-result${result.warnings?.length ? ' warning' : ''}`;
      resultElement.innerHTML = `<strong>${escapeHtml(result.label || 'Run 已更新')}</strong><p>状态：${escapeHtml(result.status || 'starting')}${result.processId ? ` · process ${escapeHtml(result.processId)}` : ''}</p>${warningList}`;
    }
    errorElement.hidden = !state.launchWizardError;
    errorElement.textContent = state.launchWizardError || '';
    retry.hidden = !state.launchWizardError;
    submit.disabled = state.launchWizardSubmitting || !readiness.ready || !run;
    submit.textContent = state.launchWizardSubmitting ? '正在启动…' : launchWizardAction(run) === 'restart' ? '重启 Run' : '启动 Run';
  }

  function openLaunchWizard(runId = null) {
    const runs = launchWizardRuns();
    const selected = runs.find((run) => run.id === runId) || runs[0] || null;
    if (!selected) {
      showNotice('没有可启动的 Run，请先创建并调度一个 Run。', true);
      return;
    }
    state.launchWizardRunId = selected.id;
    state.launchWizardModel = '';
    state.launchWizardCommandOverride = '';
    state.launchWizardAutoAttachMcp = false;
    state.launchWizardReadiness = null;
    state.launchWizardResult = null;
    state.launchWizardError = '';
    state.launchWizardSubmitting = false;
    renderLaunchWizardRunOptions();
    renderLaunchWizard();
    const dialog = $('launch-wizard-dialog');
    if (!dialog.open) dialog.showModal();
  }

  function closeLaunchWizard() {
    const dialog = $('launch-wizard-dialog');
    if (dialog?.open) dialog.close();
  }

  function renderTerminalMcpButton(runId = $('terminal-run-select')?.value || '') {
    const button = $('terminal-mcp-button');
    if (!button) return;
    button.disabled = !runId || !hasGrantedScope('run:control');
  }

  function renderRuns(project, tasks, bots) {
    const runs = (state.data.runs || []).filter((run) => run.project_id === project.id);
    $('run-task').innerHTML = tasks.length ? tasks.map((task) => `<option value="${escapeHtml(task.id)}">${escapeHtml(task.title)}</option>`).join('') : '<option value="">先创建任务</option>';
    $('run-bot').innerHTML = bots.length ? bots.map((bot) => `<option value="${escapeHtml(bot.id)}">${escapeHtml(bot.name)} · ${escapeHtml(bot.role)}</option>`).join('') : '<option value="">先创建 Bot</option>';
    const terminalSelect = $('terminal-run-select');
    const currentTerminalRun = terminalSelect.value;
    terminalSelect.innerHTML = `<option value="">选择一个 Run</option>${runs.map((run) => {
      const task = tasks.find((item) => item.id === run.task_id);
      return `<option value="${escapeHtml(run.id)}">${escapeHtml(task?.title || run.task_id)} · ${escapeHtml(run.status)}</option>`;
    }).join('')}`;
    if (runs.some((run) => run.id === currentTerminalRun)) terminalSelect.value = currentTerminalRun;
    renderLaunchWizardRunOptions(project, tasks, bots);
    $('runs-list').innerHTML = runs.length ? runs.slice().reverse().map((run) => {
      const task = tasks.find((item) => item.id === run.task_id);
      const bot = bots.find((item) => item.id === run.bot_id);
      const canStart = run.status === 'queued';
      const canStop = Boolean(run.process_id) && ['starting', 'running', 'waiting_user', 'cancel_requested'].includes(run.status);
      const canRestart = ['completed', 'failed', 'cancelled'].includes(run.status);
      const unread = Number(state.data?.unread_counts?.[run.id] || 0);
      const recoveryReason = runRecoveryReason(run.id);
      const canViewMcp = hasGrantedScope('run:control');
      const canLaunchWizard = canStart || canRestart;
      const pendingDecision = decisionRecordsForProject(project).find((decision) => decision.runId === run.id && decision.status === 'pending');
      return `<article class="task-row" data-run-id="${escapeHtml(run.id)}"><div class="task-row-main"><strong>${escapeHtml(task?.title || run.task_id)}</strong><small>${escapeHtml(bot?.name || run.bot_id)} · ${escapeHtml(run.agent_kind)}${run.worktree_path ? ` · ${escapeHtml(run.worktree_path)}` : ''}</small></div><div class="task-row-actions"><span class="task-status ${escapeHtml(run.status)}">${escapeHtml(run.status)}</span>${pendingDecision ? `<button class="run-needs-you" data-action="run-needs-you" data-id="${escapeHtml(pendingDecision.id)}" type="button">需要你</button>` : ''}${recoveryReason ? `<span class="run-recovery" title="${escapeHtml(recoveryReason)}">${escapeHtml(recoveryReason)}</span>` : ''}${unread ? `<span class="run-unread" title="未读 Agent 消息">未读 ${unread}</span>` : ''}<button class="button ghost small" data-action="mcp-config" data-id="${escapeHtml(run.id)}" ${canViewMcp ? '' : 'disabled'}>MCP 配置</button>${run.process_id ? `<button class="button ghost small" data-action="terminal-run" data-id="${escapeHtml(run.id)}">终端</button><button class="button ghost small" data-action="run-log" data-id="${escapeHtml(run.id)}">日志</button>` : ''}${canLaunchWizard ? `<button class="button primary small" data-action="launch-wizard" data-id="${escapeHtml(run.id)}">启动向导</button>` : ''}${canStart ? `<button class="button ghost small" data-action="start-run" data-id="${escapeHtml(run.id)}">启动</button>` : ''}${canStop ? `<button class="button ghost small" data-action="stop-run" data-id="${escapeHtml(run.id)}">停止</button>` : ''}${canRestart ? `<button class="button ghost small" data-action="restart-run" data-id="${escapeHtml(run.id)}">重启</button>` : ''}</div></article>`;
    }).join('') : '<p class="no-data">还没有 Run。</p>';
    renderRunLaunchWarnings();
    renderLaunchWizard();
    renderTerminalMcpButton(terminalSelect.value);
  }

  function renderArtifacts(project, tasks) {
    const artifacts = (state.data.artifacts || []).filter((artifact) => artifact.project_id === project.id);
    $('artifact-task').innerHTML = `<option value="">不关联任务</option>${tasks.map((task) => `<option value="${escapeHtml(task.id)}">${escapeHtml(task.title)}</option>`).join('')}`;
    $('artifacts-list').innerHTML = artifacts.length ? artifacts.slice().reverse().map((artifact) => `<article class="resource-card"><strong>${escapeHtml(artifact.kind)}</strong><div class="artifact-meta">${escapeHtml(artifact.mime_type || 'application/octet-stream')} · ${escapeHtml(formatBytes(artifact.size_bytes))}</div><div class="artifact-meta">${escapeHtml(artifact.sha256 || '无 hash')}</div><div class="resource-card-actions"><button class="button ghost" data-action="download-artifact" data-id="${escapeHtml(artifact.id)}">下载</button><button class="button ghost" data-action="import-artifact" data-id="${escapeHtml(artifact.id)}">导入项目</button><button class="button ghost" data-action="delete-artifact" data-id="${escapeHtml(artifact.id)}">删除</button></div></article>`).join('') : '<p class="no-data">还没有 Artifact。</p>';
  }

  function formatBytes(bytes) {
    const size = Number(bytes || 0);
    if (size < 1024) return `${size} B`;
    if (size < 1024 * 1024) return `${(size / 1024).toFixed(1)} KiB`;
    return `${(size / (1024 * 1024)).toFixed(1)} MiB`;
  }

  async function loadHost(options = {}) {
    const host = activeHost();
    if (!host) return;
    const recovery = options.recovery === true;
    const throwOnError = options.throwOnError === true;
    const requestId = (state.hostLoadRequest || 0) + 1;
    state.hostLoadRequest = requestId;
    const isCurrent = () => state.hostLoadRequest === requestId && activeHost()?.id === host.id;
    if (state.adapterProbeHostId && state.adapterProbeHostId !== host.id) {
      clearAdapterProbe('正在切换 Host，等待新的适配器探测结果。');
    }
    state.loading = true;
    setConnection('连接中');
    showNotice(state.eventRecoveryStatus || '');
    renderHosts();
    try {
      state.hello = await request(host, '/hello');
      if (!isCurrent()) return;
      if (!host.token && host.id === 'local') await pairLocal(host);
      if (!isCurrent()) return;
      let connection = null;
      if (host.clientId) {
        connection = await request(host, '/connect', {
          method: 'POST',
          body: JSON.stringify({
            protocol: 1,
            client_id: host.clientId,
            last_event_seq: recovery ? 0 : state.eventCursor || 0,
            requested_scopes: [],
          }),
        });
        host.grantedScopes = connection.granted_scopes || [];
      }
      const snapshot = await request(host, '/snapshot');
      if (!isCurrent()) return;
      const replayRequired = String(connection?.event_replay || '').trim().toLowerCase() === 'snapshot_required';
      rebuildStateFromHostSnapshot(snapshot);
      host.online = true;
      host.error = false;
      if (!state.activeProjectId || !(state.data.projects || []).some((project) => project.id === state.activeProjectId)) state.activeProjectId = state.data.projects?.[0]?.id || null;
      setConnection('已连接');
      renderHosts();
      renderHostSummary();
      renderProjects();
      await loadAdapterProbe(false);
      if (!isCurrent()) return;
      if (recovery || replayRequired) {
        state.eventReconnectAttempts = 0;
        setEventRecoveryStatus('事件状态已从 Host 快照恢复。');
      }
      await ensureEventStream();
    } catch (error) {
      if (!isCurrent()) return;
      host.online = false;
      host.error = true;
      setConnection('连接失败', true);
      renderHosts();
      renderHostSummary();
      closeEventStream();
      closeTerminal();
      state.chatRunId = null;
      clearChat('连接主机后加载对话。');
      if (error.status === 401 || error.status === 403) {
        await loadAdapterProbe(false);
        if (!isCurrent()) return;
      }
      if (!state.adapterProbe) {
        clearAdapterProbe(error.status === 403
          ? '无法探测适配器：当前凭据缺少 host:read 权限。请重新配对。'
          : '连接 Host 后探测适配器。');
      }
      if (throwOnError) throw error;
      showNotice(error.message, true);
    } finally {
      if (isCurrent()) state.loading = false;
    }
  }

  async function switchHost(id) {
    if (!state.hosts.some((host) => host.id === id)) return;
    const cleared = chatStateApi().clearHostScopedState?.(state, id);
    if (cleared) Object.assign(state, cleared);
    else {
      state.activeHostId = id;
      state.activeProjectId = null;
      state.data = null;
      state.hello = null;
      clearAdapterProbe('正在切换 Host，等待新的适配器探测结果。');
      clearProjectScopedState();
    }
    state.hostLoadRequest += 1;
    closeEventStream();
    closeTerminal();
    clearChat('选择一个 Run，开始和 Agent 对话。');
    clearAdapterProbe('正在切换 Host，等待新的适配器探测结果。');
    saveState();
    renderHostSummary();
    renderProjects();
    renderProjectTools();
    renderWorktreeDiff();
    renderBotMemoryPanel();
    renderMcpConfig();
    renderCommandPalette();
    await loadHost();
  }

  async function retryHost(id) {
    if (!state.hosts.some((host) => host.id === id)) return;
    if (state.activeHostId !== id) {
      await switchHost(id);
      return;
    }
    await loadHost();
  }

  async function removeHost(id) {
    if (id === 'local' || !state.hosts.some((host) => host.id === id)) return;
    if (!window.confirm('从当前浏览器移除这个 Host？远程 Host 上的凭据不会被撤销。')) return;
    const wasActive = state.activeHostId === id;
    state.hosts = state.hosts.filter((host) => host.id !== id);
    if (wasActive) {
      closeEventStream();
      closeTerminal();
      const cleared = chatStateApi().clearHostScopedState?.(state, 'local');
      if (cleared) Object.assign(state, cleared);
      else {
        state.activeHostId = 'local';
        state.activeProjectId = null;
        state.data = null;
        state.hello = null;
        clearProjectScopedState();
      }
      state.hostLoadRequest += 1;
      clearChat('选择一个 Run，开始和 Agent 对话。');
      clearAdapterProbe('正在切换 Host，等待新的适配器探测结果。');
      renderHostSummary();
      renderProjectTools();
      renderWorktreeDiff();
      renderBotMemoryPanel();
      renderMcpConfig();
      renderCommandPalette();
    }
    saveState();
    renderHosts();
    if (wasActive) await loadHost();
  }

  async function createProject(event) {
    event.preventDefault();
    const form = event.currentTarget;
    const values = Object.fromEntries(new FormData(form));
    try {
      await request(activeHost(), '/projects', { method: 'POST', body: JSON.stringify(values) });
      $('project-dialog').close();
      form.reset();
      await loadHost();
      showNotice('项目已创建');
    } catch (error) { showNotice(error.message, true); }
  }

  async function createBot(event) {
    event.preventDefault();
    const form = event.currentTarget;
    const project = selectedProject();
    if (!project) return;
    const values = Object.fromEntries(new FormData(form));
    try {
      await request(activeHost(), `/projects/${project.id}/bots`, { method: 'POST', body: JSON.stringify(values) });
      form.reset();
      form.hidden = true;
      await loadHost();
      showNotice('Bot 已加入项目群');
    } catch (error) { showNotice(error.message, true); }
  }

  async function createTask(event) {
    event.preventDefault();
    const form = event.currentTarget;
    const project = selectedProject();
    if (!project) return;
    const values = Object.fromEntries(new FormData(form));
    if (!values.assignee_bot_id) values.assignee_bot_id = null;
    try {
      await request(activeHost(), `/projects/${project.id}/tasks`, { method: 'POST', body: JSON.stringify(values) });
      form.reset();
      form.hidden = true;
      await loadHost();
      showNotice('任务已创建');
    } catch (error) { showNotice(error.message, true); }
  }

  async function createWorktree(event) {
    event.preventDefault();
    const form = event.currentTarget;
    const project = selectedProject();
    if (!project) return;
    const values = Object.fromEntries(new FormData(form));
    for (const key of ['task_id', 'branch', 'path', 'base_ref']) if (!values[key]) values[key] = null;
    const requestId = createRequestId();
    values.request_id = requestId;
    rememberOperationRetryIntent(requestId, {
      method: 'POST',
      path: `/projects/${encodeURIComponent(project.id)}/worktrees`,
      body: values,
    });
    try {
      await request(activeHost(), `/projects/${project.id}/worktrees`, { method: 'POST', body: JSON.stringify(values) });
      form.reset();
      form.hidden = true;
      await loadHost();
      showNotice('Worktree 已创建');
    } catch (error) { showNotice(error.message, true); }
  }

  async function createRun(event) {
    event.preventDefault();
    const form = event.currentTarget;
    const project = selectedProject();
    if (!project) return;
    const values = Object.fromEntries(new FormData(form));
    for (const key of ['worktree_id', 'worktree_path']) if (!values[key]) values[key] = null;
    try {
      await request(activeHost(), `/projects/${project.id}/runs`, { method: 'POST', body: JSON.stringify(values) });
      form.reset();
      form.hidden = true;
      await loadHost();
      showNotice('Run 已创建');
    } catch (error) { showNotice(error.message, true); }
  }

  async function uploadArtifact(event) {
    event.preventDefault();
    const form = event.currentTarget;
    const project = selectedProject();
    const values = Object.fromEntries(new FormData(form));
    const file = values.file;
    if (!project || !(file instanceof File) || !file.size) return showNotice('请选择要上传的文件', true);
    const query = new URLSearchParams({ kind: values.kind || 'attachment' });
    if (values.task_id) query.set('task_id', values.task_id);
    try {
      await request(activeHost(), `/projects/${project.id}/artifacts?${query}`, { method: 'POST', headers: { 'content-type': file.type || 'application/octet-stream' }, body: file });
      form.reset();
      await loadHost();
      showNotice('Artifact 已上传');
    } catch (error) { showNotice(error.message, true); }
  }

  async function cleanupWorktree(id, force) {
    const worktree = state.data.worktrees.find((item) => item.id === id);
    if (!worktree) return;
    try {
      await request(activeHost(), `/worktrees/${id}/cleanup`, { method: 'POST', body: JSON.stringify({ expected_version: worktree.version, force }) });
      await loadHost();
      showNotice('Worktree 已清理');
    } catch (error) { showNotice(error.message, true); }
  }

  async function inspectWorktree(id) {
    try {
      const result = await request(activeHost(), `/worktrees/${id}/status`);
      const git = result.git;
      showNotice(git ? `${git.branch} · ${git.dirty ? '有未提交修改' : '干净'}` : 'Worktree 已移除');
    } catch (error) { showNotice(error.message, true); }
  }

  async function launchRunWithOptions(id, action = 'start', options = {}, fromWizard = false) {
    const host = activeHost();
    const buildRequest = chatStateApi().buildLaunchRequest;
    const payload = buildRequest
      ? buildRequest(options)
      : {
        command_override: options.command_override || null,
        args: [],
        task_prompt: null,
        model: options.model || null,
        auto_attach_mcp: options.auto_attach_mcp === true,
      };
    const endpoint = action === 'restart' ? `/runs/${id}/restart` : `/runs/${id}/start-agent`;
    try {
      const response = await request(host, endpoint, { method: 'POST', body: JSON.stringify(payload) });
      if (activeHost()?.id !== host?.id) return null;
      const warnings = chatStateApi().extractLaunchWarnings?.(response) || [];
      state.launchWarnings = warnings;
      state.launchWarningRunId = warnings.length ? id : null;
      if (fromWizard) {
        state.launchWizardResult = chatStateApi().formatLaunchWizardResult
          ? chatStateApi().formatLaunchWizardResult(response, action)
          : { label: action === 'restart' ? 'Run 已重启' : 'Run 已启动', status: response?.run?.status || 'starting', warnings };
        state.launchWizardError = '';
      }
      await loadHost();
      renderRunLaunchWarnings();
      renderLaunchWizard();
      showNotice(warnings.length
        ? `${action === 'restart' ? 'Run 已重启' : 'Run 已启动'}，适配器报告了启动提示。`
        : action === 'restart' ? 'Run 已重启，新的 Run 已加入队列' : 'Run 已启动');
      return response;
    } catch (error) {
      if (activeHost()?.id !== host?.id) return null;
      state.launchWarnings = [];
      state.launchWarningRunId = null;
      renderRunLaunchWarnings();
      if (fromWizard) {
        state.launchWizardError = `Run ${action === 'restart' ? '重启' : '启动'}失败：${error.message}`;
        state.launchWizardResult = null;
        renderLaunchWizard();
      }
      showNotice(`Run ${action === 'restart' ? '重启' : '启动'}失败：${error.message}`, true);
      return null;
    }
  }

  async function startRun(id, options = {}) {
    return launchRunWithOptions(id, 'start', options, false);
  }

  async function stopRun(id) {
    try {
      await request(activeHost(), `/runs/${id}/stop`, { method: 'POST' });
      await loadHost();
      showNotice('Run 已停止');
    } catch (error) { showNotice(error.message, true); }
  }

  async function restartRun(id, options = {}) {
    return launchRunWithOptions(id, 'restart', options, false);
  }

  async function submitLaunchWizard(event) {
    event?.preventDefault();
    const run = launchWizardRun();
    const readiness = state.launchWizardReadiness;
    if (!run || !readiness?.ready) {
      state.launchWizardError = readiness?.errors?.join(' ') || '请先处理 Readiness 检查。';
      renderLaunchWizard();
      return;
    }
    const action = launchWizardAction(run);
    state.launchWizardSubmitting = true;
    state.launchWizardError = '';
    renderLaunchWizard();
    await launchRunWithOptions(run.id, action, {
      model: state.launchWizardModel,
      commandOverride: state.launchWizardCommandOverride,
      autoAttachMcp: state.launchWizardAutoAttachMcp,
    }, true);
    state.launchWizardSubmitting = false;
    renderLaunchWizard();
  }

  async function loadRunLog(id = $('terminal-run-select').value) {
    if (!id) return showNotice('请选择一个 Run', true);
    try {
      const result = await request(activeHost(), `/runs/${id}/output`);
      const decoder = new TextDecoder();
      $('terminal-output').textContent = '';
      appendTerminal(`[历史日志 · ${result.status}]\n`);
      let history = '';
      for (const chunk of result.chunks || []) {
        const output = decoder.decode(new Uint8Array(chunk.data || []), { stream: true });
        history += output;
        appendTerminal(output);
      }
      const remainder = decoder.decode();
      history += remainder;
      appendTerminal(remainder);
      $('terminal-run-select').value = id;
      await loadRunMessages(id);
      if (!state.chatMessageIds.size && history) {
        appendChat('system', '这个 Run 的旧日志尚未转换为聊天消息');
        const limit = 16000;
        const visibleHistory = history.length > limit ? `（仅显示最后 ${limit} 个字符）\n${history.slice(-limit)}` : history;
        appendChat('agent', visibleHistory);
      }
      appendChat('system', `已加载 Run 历史日志（${result.chunks?.length || 0} 个日志块）`);
      showNotice(`已加载 ${result.chunks?.length || 0} 个日志块`);
    } catch (error) { showNotice(`日志加载失败：${error.message}`, true); }
  }

  async function downloadArtifact(id) {
    try {
      const host = activeHost();
      const response = await fetch(apiUrl(host, `/artifacts/${id}`), { headers: host.token ? { Authorization: `Bearer ${host.token}` } : {} });
      if (!response.ok) throw new Error(`下载失败：${response.status}`);
      const blob = await response.blob();
      const artifact = state.data.artifacts.find((item) => item.id === id);
      const anchor = document.createElement('a');
      anchor.href = URL.createObjectURL(blob);
      anchor.download = `${artifact?.kind || 'artifact'}-${id}`;
      anchor.click();
      URL.revokeObjectURL(anchor.href);
    } catch (error) { showNotice(error.message, true); }
  }

  async function importArtifact(id) {
    const relativePath = window.prompt('输入项目内相对路径，例如 reports/result.txt');
    if (!relativePath) return;
    try {
      await request(activeHost(), `/artifacts/${id}/import`, { method: 'POST', body: JSON.stringify({ relative_path: relativePath, overwrite: false }) });
      await loadHost();
      showNotice('Artifact 已导入项目');
    } catch (error) { showNotice(error.message, true); }
  }

  async function deleteArtifact(id) {
    if (!window.confirm('删除这个 Artifact？')) return;
    try {
      await request(activeHost(), `/artifacts/${id}`, { method: 'DELETE' });
      await loadHost();
      showNotice('Artifact 已删除');
    } catch (error) { showNotice(error.message, true); }
  }

  function websocketUrl(host, path) {
    const url = new URL(host.url);
    url.protocol = url.protocol === 'https:' ? 'wss:' : 'ws:';
    return `${url.toString().replace(/\/$/, '')}/api/v1${path}`;
  }

  async function createWebSocketTicket(kind, runId = null) {
    const response = await request(activeHost(), '/ws-tickets', { method: 'POST', body: JSON.stringify({ kind, run_id: runId }) });
    return response.ticket;
  }

  function closeEventStream() {
    if (state.eventReconnectTimer) window.clearTimeout(state.eventReconnectTimer);
    state.eventReconnectTimer = null;
    state.eventStreamGeneration = Number(state.eventStreamGeneration || 0) + 1;
    state.eventEnsureRequest = Number(state.eventEnsureRequest || 0) + 1;
    state.eventHostId = null;
    if (state.eventSocket) state.eventSocket.close();
    state.eventSocket = null;
  }

  function scheduleEventReconnect(host) {
    if (!host || activeHost()?.id !== host.id || state.eventRecoveryPromise) return;
    if (state.eventReconnectTimer) window.clearTimeout(state.eventReconnectTimer);
    const formatter = chatStateApi();
    const backoff = typeof formatter.nextEventReconnectBackoff === 'function'
      ? formatter.nextEventReconnectBackoff(state.eventReconnectAttempts)
      : { attempt: state.eventReconnectAttempts + 1, delay: Math.min(15000, 1000 * (2 ** Math.min(state.eventReconnectAttempts, 4))) };
    const delay = backoff.delay;
    state.eventReconnectAttempts = backoff.attempt;
    state.eventReconnectTimer = window.setTimeout(() => {
      state.eventReconnectTimer = null;
      if (activeHost()?.id === host.id) ensureEventStream();
    }, delay);
  }

  async function recoverEventSnapshot(signal = 'snapshot') {
    const host = activeHost();
    if (!host) return;
    if (state.eventRecoveryPromise) return state.eventRecoveryPromise;
    const requestId = Number(state.eventRecoveryRequest || 0) + 1;
    state.eventRecoveryRequest = requestId;
    state.eventReconnectAttempts = 0;
    setEventRecoveryStatus(eventRecoveryMessage(signal));
    closeEventStream();
    let recoveryPromise;
    recoveryPromise = loadHost({ recovery: true, throwOnError: true }).then(() => {
      if (activeHost()?.id !== host.id || state.eventRecoveryRequest !== requestId) return;
      state.eventReconnectAttempts = 0;
      setEventRecoveryStatus('事件状态已从 Host 快照恢复。');
    }).catch((error) => {
      if (activeHost()?.id !== host.id || state.eventRecoveryRequest !== requestId) return;
      setEventRecoveryStatus('事件状态恢复失败，正在等待重试。', true);
      if (state.eventRecoveryPromise === recoveryPromise) state.eventRecoveryPromise = null;
      scheduleEventReconnect(host);
      // Keep the fixed recovery message above. Server error text may contain
      // paths or other sensitive details and must not be shown in this status.
      return error;
    }).finally(() => {
      if (state.eventRecoveryPromise === recoveryPromise) state.eventRecoveryPromise = null;
    });
    state.eventRecoveryPromise = recoveryPromise;
    return recoveryPromise;
  }

  async function ensureEventStream() {
    const host = activeHost();
    if (!host || !state.data || (state.eventSocket && state.eventHostId === host.id && state.eventSocket.readyState < WebSocket.CLOSING)) return;
    closeEventStream();
    const ensureRequest = Number(state.eventEnsureRequest || 0) + 1;
    state.eventEnsureRequest = ensureRequest;
    const generation = Number(state.eventStreamGeneration || 0);
    try {
      const ticket = await createWebSocketTicket('events');
      if (activeHost()?.id !== host.id || state.eventEnsureRequest !== ensureRequest || state.eventStreamGeneration !== generation) return;
      const formatter = chatStateApi();
      const after = typeof formatter.normalizeEventCursor === 'function'
        ? formatter.normalizeEventCursor(state.eventCursor || 0)
        : Math.max(0, Number(state.eventCursor || 0));
      const socket = new WebSocket(websocketUrl(host, `/events/ws?after=${after}&ticket=${encodeURIComponent(ticket)}`));
      state.eventSocket = socket;
      state.eventHostId = host.id;
      state.eventCursor = after;
      socket.onmessage = (message) => {
        if (state.eventSocket !== socket || state.eventStreamGeneration !== generation) return;
        let packet;
        try { packet = JSON.parse(message.data); } catch (_) { return; }
        if (packet.type === 'event' && packet.event) {
          if (!appendEventFromStream(packet.event)) return;
          const formatter = chatStateApi();
          if (formatter.reduceCollaborationState) {
            state.collaborationState = formatter.reduceCollaborationState(state.collaborationState, packet.event);
            renderCollaborationCards(selectedProject(), projectTasks(selectedProject()));
          }
          if (formatter.mergeHumanDecisionEvent && String(packet.event.name || '').startsWith('human_decision.')) {
            state.decisionRecords = formatter.mergeHumanDecisionEvent(
              state.decisionRecords,
              packet.event,
              { projectId: selectedProject()?.id || '' },
            );
            renderNeedsYou(selectedProject());
            const currentProject = selectedProject();
            if (currentProject) renderRuns(currentProject, projectTasks(currentProject), projectBots(currentProject));
          }
          renderEvents();
          scheduleSnapshotRefresh();
          if (packet.event.name === 'message.created'
            && state.chatRunId
            && packet.event.payload?.run_id === state.chatRunId) {
            loadRunMessages(state.chatRunId);
          }
          if (packet.event.name === 'message.created'
            && packet.event.payload?.project_id === selectedProject()?.id
            && state.projectMessagesHostId === activeHost()?.id) {
            loadProjectMessages(state.projectMessagesFilterTaskId, true);
          }
        } else {
          const signal = eventCursorSignal(packet, state.eventCursor);
          if (signal) recoverEventSnapshot(signal);
        }
      };
      socket.onopen = () => {
        if (state.eventSocket !== socket || state.eventStreamGeneration !== generation) return;
        state.eventReconnectAttempts = 0;
      };
      socket.onclose = () => {
        if (state.eventSocket !== socket || state.eventHostId !== host.id || state.eventStreamGeneration !== generation) return;
        state.eventSocket = null;
        scheduleEventReconnect(host);
      };
      socket.onerror = () => {
        if (state.eventSocket === socket && state.eventStreamGeneration === generation) socket.close();
      };
    } catch (error) {
      if (activeHost()?.id !== host.id || state.eventEnsureRequest !== ensureRequest || state.eventStreamGeneration !== generation) return;
      showNotice('事件流连接失败，正在等待重试。', true);
      scheduleEventReconnect(host);
    }
  }

  function appendTerminal(text) {
    if (!text) return;
    const output = $('terminal-output');
    output.textContent += text;
    output.scrollTop = output.scrollHeight;
  }

  function appendChat(role, text) {
    if (!text) return;
    state.chatLiveAgent = null;
    const messages = $('chat-messages');
    messages.querySelector('.chat-empty')?.remove();
    const message = createChatBubble(role, text);
    messages.appendChild(message);
    messages.scrollTop = messages.scrollHeight;
  }

  function createChatBubble(role, text) {
    const message = document.createElement('div');
    message.className = `chat-message ${role}`;
    message.textContent = text;
    return message;
  }

  function appendAgentOutput(text) {
    if (!text) return;
    const messages = $('chat-messages');
    messages.querySelector('.chat-empty')?.remove();
    if (state.chatLiveAgent?.parentNode === messages) state.chatLiveAgent.textContent += text;
    else {
      appendChat('agent', text);
      state.chatLiveAgent = messages.lastElementChild;
    }
    messages.scrollTop = messages.scrollHeight;
  }

  function clearChat(message = '等待 Agent 连接。') {
    state.chatLiveAgent = null;
    state.chatMessageIds = new Set();
    state.chatSourceSequences = new Set();
    state.chatHistoryCursor = null;
    state.chatHistoryHasMore = false;
    state.chatUnreadCount = 0;
    $('chat-messages').innerHTML = `<div class="chat-empty">${escapeHtml(message)}</div>`;
    updateChatHistoryControls();
  }

  function messageRole(message) {
    return ['user', 'agent', 'system'].includes(message?.role)
      ? message.role
      : (message?.sender_bot_id ? 'agent' : 'user');
  }

  function renderChatMessage(message, prepend = false) {
    if (!message?.body || state.chatMessageIds.has(message.id)) return;
    state.chatMessageIds.add(message.id);
    if (message.source_sequence !== null && message.source_sequence !== undefined) {
      state.chatSourceSequences.add(Number(message.source_sequence));
    }
    if (!prepend) {
      appendChat(messageRole(message), message.body);
      return;
    }
    const messages = $('chat-messages');
    messages.querySelector('.chat-empty')?.remove();
    messages.insertBefore(createChatBubble(messageRole(message), message.body), messages.firstChild);
  }

  function updateChatHistoryControls() {
    const loadMore = $('chat-load-more');
    const unread = $('chat-unread');
    const markRead = $('chat-mark-read');
    loadMore.hidden = !state.chatHistoryHasMore;
    unread.hidden = !state.chatUnreadCount;
    unread.textContent = globalThis.AgentdChatState
      ? AgentdChatState.unreadLabel(state.chatUnreadCount)
      : (state.chatUnreadCount ? `未读 ${state.chatUnreadCount}` : '');
    markRead.hidden = !state.chatUnreadCount;
  }

  function updateRunUnreadBadge(runId, count) {
    if (state.data?.unread_counts) {
      if (count > 0) state.data.unread_counts[runId] = count;
      else delete state.data.unread_counts[runId];
    }
    const row = document.querySelector(`[data-run-id="${runId}"]`);
    renderTopStatus();
    if (!row) return;
    let badge = row.querySelector('.run-unread');
    if (count > 0) {
      if (!badge) {
        badge = document.createElement('span');
        badge.className = 'run-unread';
        row.querySelector('.task-row-actions').prepend(badge);
      }
      badge.textContent = `未读 ${count}`;
    } else badge?.remove();
  }

  async function loadRunMessages(runId, reset = true) {
    if (!runId || state.chatHistoryLoading) return;
    state.chatHistoryLoading = true;
    const messagesElement = $('chat-messages');
    const oldHeight = messagesElement.scrollHeight;
    const oldTop = messagesElement.scrollTop;
    try {
      const query = globalThis.AgentdChatState
        ? AgentdChatState.buildMessageQuery({
          before: reset ? null : state.chatHistoryCursor,
          search: state.chatSearch,
          limit: 50,
        })
        : new URLSearchParams({ limit: '50' }).toString();
      const response = await request(activeHost(), `/runs/${runId}/messages?${query}`);
      if (reset || state.chatRunId !== runId) clearChat('还没有消息，开始和 Agent 对话。');
      state.chatRunId = runId;
      if (reset) {
        const sequences = (response.messages || [])
          .map((message) => Number(message.source_sequence))
          .filter((sequence) => Number.isFinite(sequence));
        if (sequences.length && !state.chatSearch) state.terminalAfter = Math.max(...sequences);
      }
      for (const message of response.messages || []) renderChatMessage(message, !reset);
      if (reset && !(response.messages || []).length) clearChat('还没有消息，开始和 Agent 对话。');
      const pageMeta = globalThis.AgentdChatState
        ? AgentdChatState.applyMessagePage({ messageIds: [...state.chatMessageIds] }, response, reset)
        : { cursor: response.next_cursor || null, hasMore: Boolean(response.next_cursor), unreadCount: Number(response.unread_count || 0) };
      state.chatHistoryCursor = pageMeta.cursor;
      state.chatHistoryHasMore = pageMeta.hasMore;
      state.chatUnreadCount = pageMeta.unreadCount;
      updateRunUnreadBadge(runId, state.chatUnreadCount);
      updateChatHistoryControls();
      if (!reset) {
        messagesElement.scrollTop = globalThis.AgentdChatState
          ? AgentdChatState.preserveScrollAfterPrepend(oldHeight, oldTop, messagesElement.scrollHeight)
          : messagesElement.scrollHeight - oldHeight + oldTop;
      }
    } catch (error) {
      showNotice(`聊天记录加载失败：${error.message}`, true);
    } finally {
      state.chatHistoryLoading = false;
    }
  }

  async function markRunMessagesRead() {
    if (!state.chatRunId) return;
    try {
      const response = await request(activeHost(), `/runs/${state.chatRunId}/read`, {
        method: 'POST',
        body: JSON.stringify({}),
      });
      state.chatUnreadCount = Number(response.unread_count || 0);
      updateRunUnreadBadge(state.chatRunId, state.chatUnreadCount);
      updateChatHistoryControls();
    } catch (error) {
      showNotice(`标记已读失败：${error.message}`, true);
    }
  }

  function setTerminalControls(connected) {
    $('terminal-state').textContent = connected ? '已连接' : '未连接';
    $('terminal-state').className = `status-pill ${connected ? 'ok' : ''}`;
    $('terminal-input').disabled = !connected;
    $('terminal-input-form').querySelector('button').disabled = !connected;
  }

  function closeTerminal() {
    if (state.terminalReconnectTimer) window.clearTimeout(state.terminalReconnectTimer);
    state.terminalReconnectTimer = null;
    state.terminalShouldReconnect = false;
    if (state.terminalSocket) state.terminalSocket.close();
    state.terminalSocket = null;
    state.terminalRunId = null;
    setTerminalControls(false);
  }

  async function connectTerminal(runId = $('terminal-run-select').value, preserveOutput = false) {
    if (!runId) return showNotice('请选择一个 Run', true);
    const sameRun = state.terminalRunId === runId;
    if (!sameRun) {
      state.terminalAfter = 0;
      state.chatSearch = '';
      $('chat-search-input').value = '';
    }
    if (!sameRun) await loadRunMessages(runId);
    closeTerminal();
    const run = (state.data?.runs || []).find((item) => item.id === runId);
    if (!run?.process_id) return showNotice('这个 Run 还没有活动进程', true);
    try {
      const ticket = await createWebSocketTicket('terminal', runId);
      const socket = new WebSocket(websocketUrl(activeHost(), `/runs/${runId}/terminal?after=${state.terminalAfter || 0}&ticket=${encodeURIComponent(ticket)}`));
      state.terminalSocket = socket;
      state.terminalRunId = runId;
      state.terminalShouldReconnect = true;
      state.terminalDecoder = new TextDecoder();
      if (!preserveOutput) {
        $('terminal-output').textContent = '';
      }
      socket.onopen = () => setTerminalControls(true);
      socket.onmessage = (message) => {
        let packet;
        try { packet = JSON.parse(message.data); } catch (_) { return; }
        if (packet.type === 'terminal.ready') {
          appendTerminal(`[terminal ready]\n`);
          appendChat('system', 'Agent 对话已连接');
        }
        if (packet.type === 'error') {
          appendTerminal(`[error] ${packet.error}\n`);
          appendChat('system', `连接错误：${packet.error}`);
        }
        if (packet.type !== 'process_event') return;
        const event = packet.event || {};
        if (event.Output) {
          const chunk = event.Output;
          state.terminalAfter = Math.max(state.terminalAfter, Number(chunk.sequence || 0));
          const output = state.terminalDecoder.decode(new Uint8Array(chunk.data || []), { stream: true });
          appendTerminal(output);
          if (!state.chatSourceSequences.has(Number(chunk.sequence))) {
            state.chatSourceSequences.add(Number(chunk.sequence));
            appendAgentOutput(output);
          }
        } else if (event.Started) {
          appendTerminal('[process started]\n');
          appendChat('system', 'Agent 进程已启动');
        }
        else if (event.Exited) {
          state.terminalShouldReconnect = false;
          const remainder = state.terminalDecoder.decode();
          appendTerminal(remainder);
          if (remainder) appendAgentOutput(remainder);
          const exited = `Agent 进程已结束：${JSON.stringify(event.Exited.status)}`;
          appendTerminal(`\n[${exited}]\n`);
          appendChat('system', exited);
        }
      };
      socket.onclose = () => {
        if (state.terminalSocket !== socket) return;
        state.terminalSocket = null;
        setTerminalControls(false);
        if (state.terminalShouldReconnect && state.terminalRunId === runId) {
          state.terminalReconnectTimer = window.setTimeout(() => connectTerminal(runId, true), 1500);
        }
      };
      socket.onerror = () => socket.close();
    } catch (error) {
      setTerminalControls(false);
      if (state.terminalShouldReconnect && state.terminalRunId === runId) {
        state.terminalReconnectTimer = window.setTimeout(() => connectTerminal(runId, true), 1500);
      } else {
        showNotice(`终端连接失败：${error.message}`, true);
      }
    }
  }

  async function sendTerminalInput(event) {
    event.preventDefault();
    const input = $('terminal-input');
    if (!input.value || !state.terminalSocket || state.terminalSocket.readyState !== WebSocket.OPEN) return;
    const value = input.value;
    try {
      const response = await request(activeHost(), `/runs/${state.terminalRunId}/messages`, {
        method: 'POST',
        body: JSON.stringify({ protocol: 1, body: value }),
      });
      renderChatMessage(response.message);
    } catch (error) {
      showNotice(`消息发送失败：${error.message}`, true);
      return;
    }
    if (!state.terminalSocket || state.terminalSocket.readyState !== WebSocket.OPEN) {
      showNotice('对话连接已断开，消息已保存但未发送给 Agent', true);
      return;
    }
    state.terminalSocket.send(JSON.stringify({ type: 'input', input: `${value}\n` }));
    input.value = '';
  }

  function resizeTerminal() {
    if (!state.terminalSocket || state.terminalSocket.readyState !== WebSocket.OPEN) return showNotice('终端尚未连接', true);
    state.terminalSocket.send(JSON.stringify({
      type: 'resize',
      rows: Number($('terminal-rows').value) || 28,
      cols: Number($('terminal-cols').value) || 100,
      pixel_width: 0,
      pixel_height: 0,
    }));
  }

  function scheduleSnapshotRefresh() {
    if (state.taskRetryPending) return;
    if (state.refreshTimer) return;
    state.refreshTimer = window.setTimeout(() => {
      state.refreshTimer = null;
      if (!state.loading && !state.taskRetryPending) loadHost();
    }, 250);
  }

  async function transitionTask(id, next, delivery = false) {
    const task = state.data.tasks.find((item) => item.id === id);
    if (!task) return;
    try {
      await request(activeHost(), `/tasks/${id}/${delivery ? 'delivery' : 'transition'}`, { method: 'POST', body: JSON.stringify({ expected_version: task.version, [delivery ? 'status' : 'status']: next }) });
      await loadHost();
    } catch (error) { showNotice(error.message, true); }
  }

  async function retryTask(id) {
    const task = state.data?.tasks?.find((item) => item.id === id);
    const host = activeHost();
    const project = selectedProject();
    if (!task || !host || task.status !== 'failed') return;
    if (!hasGrantedScope('task:write')) {
      showNotice('任务重试需要 task:write 权限。', true);
      return;
    }
    state.taskRetryPending = true;
    try {
      const response = await request(host, `/tasks/${encodeURIComponent(id)}/retry`, {
        method: 'POST',
        body: JSON.stringify({ expected_version: task.version }),
      });
      const currentScope = activeHost()?.id === host.id && selectedProject()?.id === project?.id;
      if (currentScope && response?.task && Array.isArray(state.data?.tasks)) {
        state.data.tasks = state.data.tasks.map((item) => item.id === id ? response.task : item);
        renderTaskList(project, projectTasks(project));
      }
      state.noticeLockUntil = Date.now() + 5000;
      showNotice('任务已重置为 ready');
    } catch (error) {
      if (error?.status === 409) {
        showNotice('任务版本冲突，请刷新任务列表后重试。', true);
        return;
      }
      showNotice(`任务重试失败：${error?.message || '未知错误'}`, true);
    } finally {
      state.taskRetryPending = false;
    }
  }

  async function evaluateDelivery(id) {
    const task = state.data?.tasks?.find((item) => item.id === id);
    const project = selectedProject();
    const host = activeHost();
    const form = [...document.querySelectorAll('[data-merge-form]')].find((element) => element.dataset.mergeForm === String(id));
    if (!task || !project || !host || !form) return;
    const policyField = form.querySelector('[data-merge-policy]');
    const readCondition = (name) => Boolean(form.querySelector(`[data-merge-condition="${name}"]`)?.checked);
    const policy = policyField?.value || 'manual';
    const effective = effectiveMergePolicyDetails(project, task);
    const requestId = Number(state.mergeEvaluationRequest || 0) + 1;
    state.mergeEvaluationRequest = requestId;
    state.mergePolicySelections[id] = policy;
    state.mergeEvaluationLoading[id] = true;
    renderWorkspace(project);
    const isCurrent = () => state.mergeEvaluationRequest === requestId
      && activeHost()?.id === host.id
      && selectedProject()?.id === project.id;
    const evaluationPayload = {
      expected_version: task.version,
      project_policy: policy,
      tests_passed: readCondition('tests_passed'),
      review_approved: readCondition('review_approved'),
      coordinator_recommends_approval: readCondition('coordinator_recommends_approval'),
      actor_role: 'authorized_user',
      apply_if_approved: readCondition('apply_if_approved'),
    };
    if (policy === effective.policy) {
      if (task.merge_policy_override) evaluationPayload.task_policy_override = task.merge_policy_override;
    } else {
      evaluationPayload.task_policy_override = null;
    }
    try {
      const response = await request(host, `/tasks/${encodeURIComponent(id)}/delivery/evaluate`, {
        method: 'POST',
        body: JSON.stringify(evaluationPayload),
      });
      if (!isCurrent()) return;
      state.mergeEvaluations[id] = response;
      if (response?.task && Array.isArray(state.data?.tasks)) {
        state.data.tasks = state.data.tasks.map((item) => item.id === id ? response.task : item);
      }
      const formatted = chatStateApi().formatMergeEvaluation?.(response);
      await loadHost();
      if (!isCurrent()) return;
      if (formatted?.applied) showNotice('策略评估已批准，任务交付状态已原子推进为 approved');
      else showNotice(`策略评估完成：${formatted?.decisionLabel || '已返回结果'}`);
    } catch (error) {
      if (isCurrent()) showNotice(`策略评估失败：${error.message}`, true);
    } finally {
      if (!isCurrent()) return;
      delete state.mergeEvaluationLoading[id];
      const currentProject = selectedProject();
      if (currentProject) renderWorkspace(currentProject);
    }
  }

  async function addHost(event) {
    event.preventDefault();
    const form = event.currentTarget;
    const values = Object.fromEntries(new FormData(form));
    try {
      const parsed = parseInvitation(values.url);
      const host = { id: crypto.randomUUID(), name: values.name.trim(), url: parsed.baseUrl, token: values.token.trim(), clientId: '', grantedScopes: null, online: false };
      if (parsed.bootstrapToken) {
        const pair = await exchangePairing(parsed.baseUrl, parsed.bootstrapToken, `agentd-web-${host.name}`);
        host.token = pair.refresh_token;
        host.clientId = pair.client_id;
        host.grantedScopes = pair.granted_scopes || [];
      }
      if (!host.token) throw new Error('请提供 Bearer Token，或粘贴带 #token 的配对邀请');
      state.hosts.push(host);
      state.activeHostId = host.id;
      state.activeProjectId = null;
      saveState();
      form.reset();
      form.closest('details').open = false;
      renderHosts();
      await loadHost();
    } catch (error) { showNotice(error.message, true); }
  }

  async function createInvitation() {
    try {
      const response = await request(activeHost(), '/pair/create', { method: 'POST', body: JSON.stringify({ client_name: 'agentd-web-invite', requested_scopes: SCOPES, expires_in_secs: 300 }) });
      window.prompt('复制这个 5 分钟有效的配对邀请链接', response.invitation);
    } catch (error) { showNotice(`生成邀请失败：${error.message}`, true); }
  }

  function bind() {
    $('host-select').addEventListener('change', (event) => switchHost(event.target.value));
    $('refresh-button').addEventListener('click', loadHost);
    $('adapter-refresh-button').addEventListener('click', () => loadAdapterProbe(false));
    $('adapter-full-probe-button').addEventListener('click', () => loadAdapterProbe(true));
    $('new-project-button').addEventListener('click', () => $('project-dialog').showModal());
    $('empty-create-button').addEventListener('click', () => $('project-dialog').showModal());
    $('cancel-project-button').addEventListener('click', () => $('project-dialog').close());
    $('close-project-button').addEventListener('click', () => $('project-dialog').close());
    $('project-form').addEventListener('submit', createProject);
    $('project-select').addEventListener('change', (event) => selectProject(event.target.value));
    $('project-policy-save-button').addEventListener('click', saveProjectPolicy);
    $('launch-wizard-button').addEventListener('click', () => openLaunchWizard());
    $('launch-wizard-close-button').addEventListener('click', closeLaunchWizard);
    $('launch-wizard-cancel-button').addEventListener('click', closeLaunchWizard);
    $('launch-wizard-retry-button').addEventListener('click', submitLaunchWizard);
    $('launch-wizard-form').addEventListener('submit', submitLaunchWizard);
    $('launch-wizard-run').addEventListener('change', (event) => {
      state.launchWizardRunId = event.target.value || null;
      state.launchWizardResult = null;
      state.launchWizardError = '';
      renderLaunchWizard();
    });
    $('launch-wizard-model').addEventListener('change', (event) => {
      state.launchWizardModel = event.target.value === 'custom' ? $('launch-wizard-custom-model').value.trim() : event.target.value;
      state.launchWizardResult = null;
      state.launchWizardError = '';
      renderLaunchWizard();
    });
    $('launch-wizard-custom-model').addEventListener('input', (event) => {
      if ($('launch-wizard-model').value !== 'custom') return;
      state.launchWizardModel = event.target.value.trim();
      state.launchWizardResult = null;
      renderLaunchWizard();
    });
    $('launch-wizard-command-override').addEventListener('input', (event) => {
      state.launchWizardCommandOverride = event.target.value.trim();
      state.launchWizardResult = null;
      renderLaunchWizard();
    });
    $('launch-wizard-auto-attach-mcp').addEventListener('change', (event) => {
      state.launchWizardAutoAttachMcp = event.target.checked;
      state.launchWizardResult = null;
      state.launchWizardError = '';
      renderLaunchWizard();
    });
    $('new-bot-button').addEventListener('click', () => { $('bot-form').hidden = false; $('bot-form').querySelector('input').focus(); });
    $('cancel-bot-button').addEventListener('click', () => { $('bot-form').reset(); $('bot-form').hidden = true; });
    $('bot-form').addEventListener('submit', createBot);
    $('bots-list').addEventListener('click', (event) => {
      const button = event.target.closest('[data-action="bot-memory"]');
      if (button) openBotMemory(button.dataset.id);
    });
    $('bot-memory-close-button').addEventListener('click', clearBotMemoryState);
    $('bot-memory-refresh-button').addEventListener('click', refreshBotMemory);
    $('bot-soul-save-button').addEventListener('click', saveBotSoul);
    $('bot-memory-save-button').addEventListener('click', saveBotMemory);
    $('bot-memory-fact-form').addEventListener('submit', appendBotMemoryFact);
    $('bot-memory-search-form').addEventListener('submit', (event) => {
      event.preventDefault();
      searchBotMemory($('bot-memory-search-input').value);
    });
    $('bot-memory-note-new-button').addEventListener('click', newBotMemoryNote);
    $('bot-memory-note-topic').addEventListener('input', (event) => {
      const value = event.target.value;
      if (value !== state.botMemoryNoteTopic && state.botMemoryNoteExists) {
        state.botMemoryNoteExists = false;
        state.botMemoryNoteVersion = null;
      }
      state.botMemoryNoteTopic = value;
      renderBotMemoryPanel();
    });
    $('bot-memory-note-load-button').addEventListener('click', () => loadBotMemoryNote());
    $('bot-memory-note-save-button').addEventListener('click', saveBotMemoryNote);
    $('bot-memory-note-delete-button').addEventListener('click', deleteBotMemoryNote);
    document.querySelectorAll('[data-soul-template]').forEach((button) => button.addEventListener('click', () => applySoulTemplate(button.dataset.soulTemplate)));
    $('new-task-button').addEventListener('click', () => { $('task-form').hidden = false; $('task-form').querySelector('input').focus(); });
    $('cancel-task-button').addEventListener('click', () => { $('task-form').reset(); $('task-form').hidden = true; });
    $('task-form').addEventListener('submit', createTask);
    $('coordinator-schedule-button').addEventListener('click', scheduleReadyTasks);
    $('coordinator-auto-worktree').addEventListener('change', () => {
      const project = selectedProject();
      if (project) renderCoordinatorSchedule(project, projectBots(project), projectTasks(project));
    });
    $('project-message-form').addEventListener('submit', sendProjectMessage);
    $('needs-you-refresh-button').addEventListener('click', () => loadProjectDecisions(selectedProject(), true));
    $('needs-you-list').addEventListener('click', (event) => {
      const button = event.target.closest('[data-action^="decision-"]');
      if (!button) return;
      const action = String(button.dataset.action || '').replace(/^decision-/, '');
      if (action === 'answer') mutateHumanDecision(button.dataset.decisionId, action, button.dataset.decisionOption || '');
      else if (action === 'cancel' || action === 'expire') mutateHumanDecision(button.dataset.decisionId, action);
    });
    $('project-message-body').addEventListener('input', renderProjectMessages);
    $('project-message-mentions').addEventListener('click', (event) => {
      const button = event.target.closest('[data-mention-bot-id]');
      if (button) insertProjectBotMention(button.dataset.mentionBotId);
    });
    $('project-messages-list').addEventListener('click', (event) => {
      const taskLink = event.target.closest('[data-task-id]');
      if (!taskLink) return;
      const taskId = taskLink.dataset.taskId;
      if (!projectTasks().some((task) => task.id === taskId)) return;
      state.projectMessagesFilterTaskId = taskId;
      loadProjectMessages(taskId, true);
    });
    $('project-collaboration-cards').addEventListener('click', (event) => {
      const retry = event.target.closest('[data-action="retry-collaboration-operation"]');
      if (retry) {
        retryCollaborationOperation(retry.dataset.operationId);
        return;
      }
      const deliveryRetry = event.target.closest('[data-action="retry-mention-delivery"]');
      if (deliveryRetry) {
        retryMentionDelivery(deliveryRetry.dataset.receiptKey);
        return;
      }
      const taskLink = event.target.closest('[data-task-id]');
      if (!taskLink) return;
      const row = [...document.querySelectorAll('#tasks-list [data-task-id]')]
        .find((element) => element.dataset.taskId === taskLink.dataset.taskId);
      row?.scrollIntoView?.({ behavior: 'smooth', block: 'center' });
      row?.querySelector('button, select')?.focus?.();
    });
    $('project-message-task-filter').addEventListener('change', (event) => {
      state.projectMessagesFilterTaskId = event.target.value;
      loadProjectMessages(state.projectMessagesFilterTaskId, true);
    });
    $('task-status-filters').addEventListener('click', (event) => {
      const button = event.target.closest('[data-task-status-filter]');
      if (!button) return;
      state.taskFilterStatus = button.dataset.taskStatusFilter || 'all';
      renderTaskList(selectedProject(), projectTasks(selectedProject()));
    });
    $('task-search-input').addEventListener('input', (event) => {
      state.taskFilterQuery = event.target.value;
      renderTaskList(selectedProject(), projectTasks(selectedProject()));
    });
    $('task-bot-filter').addEventListener('change', (event) => {
      state.taskFilterBotId = event.target.value;
      renderTaskList(selectedProject(), projectTasks(selectedProject()));
    });
    $('compact-mode-toggle').addEventListener('click', toggleCompactMode);
    $('new-worktree-button').addEventListener('click', () => { $('worktree-form').hidden = false; });
    $('cancel-worktree-button').addEventListener('click', () => { $('worktree-form').reset(); $('worktree-form').hidden = true; });
    $('worktree-form').addEventListener('submit', createWorktree);
    $('new-run-button').addEventListener('click', () => { $('run-form').hidden = false; });
    $('cancel-run-button').addEventListener('click', () => { $('run-form').reset(); $('run-form').hidden = true; });
    $('run-form').addEventListener('submit', createRun);
    $('mcp-config-copy-json').addEventListener('click', () => copyMcpConfig('json'));
    $('mcp-config-copy-command').addEventListener('click', () => copyMcpConfig('command'));
    $('command-palette-close-button').addEventListener('click', closeCommandPalette);
    $('command-palette-dialog').addEventListener('cancel', (event) => {
      event.preventDefault();
      closeCommandPalette();
    });
    $('command-palette-input').addEventListener('input', (event) => {
      state.commandPaletteQuery = event.target.value;
      state.commandPaletteSelected = 0;
      renderCommandPalette();
    });
    document.addEventListener('keydown', handleCommandPaletteKeydown);
    $('artifact-form').addEventListener('submit', uploadArtifact);
    $('file-new-button').addEventListener('click', createProjectFile);
    $('directory-new-button').addEventListener('click', createProjectDirectory);
    $('files-batch-delete-button').addEventListener('click', batchDeleteProjectFiles);
    $('files-batch-copy-button').addEventListener('click', () => batchTransferProjectFiles(false));
    $('files-batch-move-button').addEventListener('click', () => batchTransferProjectFiles(true));
    $('files-refresh-button').addEventListener('click', () => loadProjectFiles($('files-path').value.trim()));
    $('files-path').addEventListener('keydown', (event) => {
      if (event.key === 'Enter') {
        event.preventDefault();
        loadProjectFiles($('files-path').value.trim());
      }
    });
    $('files-list').addEventListener('click', (event) => {
      const checkbox = event.target.closest('[data-file-select]');
      if (checkbox) {
        if (checkbox.checked) state.selectedFilePaths.add(checkbox.dataset.fileSelect);
        else state.selectedFilePaths.delete(checkbox.dataset.fileSelect);
        updateFileBatchControls();
        return;
      }
      const entry = event.target.closest('[data-file-path]');
      if (!entry) return;
      if (entry.dataset.fileKind === 'directory') loadProjectFiles(entry.dataset.filePath);
      else openProjectFile(entry.dataset.filePath);
    });
    $('file-save-button').addEventListener('click', saveProjectFile);
    $('file-delete-button').addEventListener('click', deleteProjectFile);
    $('host-form').addEventListener('submit', addHost);
    $('invite-button').addEventListener('click', createInvitation);
    $('tasks-list').addEventListener('click', (event) => {
      const button = event.target.closest('[data-action]');
      if (!button) return;
      if (button.dataset.action === 'evaluate-delivery') evaluateDelivery(button.dataset.id);
      else if (button.dataset.action === 'add-dependency') addTaskDependency(button.dataset.id);
      else if (button.dataset.action === 'retry-task') retryTask(button.dataset.id);
      else transitionTask(button.dataset.id, button.dataset.next, button.dataset.action === 'delivery-status');
    });
    $('tasks-list').addEventListener('change', (event) => {
      const assignee = event.target.closest('[data-task-assignee]');
      if (assignee) assignTask(assignee.dataset.taskAssignee, assignee.value);
      const policy = event.target.closest('[data-task-policy]');
      if (policy) updateTaskPolicy(policy.dataset.taskPolicy, policy.value);
    });
    $('worktrees-list').addEventListener('click', (event) => { const button = event.target.closest('[data-action]'); if (!button) return; if (button.dataset.action === 'worktree-status') inspectWorktree(button.dataset.id); if (button.dataset.action === 'worktree-diff') loadWorktreeDiff(button.dataset.id); if (button.dataset.action === 'cleanup-worktree') cleanupWorktree(button.dataset.id, button.dataset.force === 'true'); });
    $('worktree-diff-refresh-button').addEventListener('click', refreshWorktreeDiff);
    $('worktree-diff-close-button').addEventListener('click', clearWorktreeDiff);
    $('runs-list').addEventListener('click', (event) => { const button = event.target.closest('[data-action]'); if (!button) return; if (button.dataset.action === 'mcp-config') loadRunMcpConfig(button.dataset.id); if (button.dataset.action === 'launch-wizard') openLaunchWizard(button.dataset.id); if (button.dataset.action === 'start-run') startRun(button.dataset.id); if (button.dataset.action === 'stop-run') stopRun(button.dataset.id); if (button.dataset.action === 'restart-run') restartRun(button.dataset.id); if (button.dataset.action === 'run-log') loadRunLog(button.dataset.id); if (button.dataset.action === 'run-needs-you') { const card = [...document.querySelectorAll('#needs-you-list [data-decision-id]')].find((item) => item.dataset.decisionId === button.dataset.id); scrollToElement(card || $('needs-you-panel')); } });
    $('artifacts-list').addEventListener('click', (event) => { const button = event.target.closest('[data-action]'); if (!button) return; if (button.dataset.action === 'download-artifact') downloadArtifact(button.dataset.id); if (button.dataset.action === 'import-artifact') importArtifact(button.dataset.id); if (button.dataset.action === 'delete-artifact') deleteArtifact(button.dataset.id); });
    $('terminal-connect-button').addEventListener('click', () => connectTerminal());
    $('terminal-log-button').addEventListener('click', () => loadRunLog());
    $('terminal-resize-button').addEventListener('click', resizeTerminal);
    $('chat-load-more').addEventListener('click', () => loadRunMessages(state.chatRunId, false));
    $('chat-search-button').addEventListener('click', () => {
      state.chatSearch = $('chat-search-input').value.trim();
      loadRunMessages(state.chatRunId, true);
    });
    $('chat-search-input').addEventListener('keydown', (event) => {
      if (event.key === 'Enter') {
        event.preventDefault();
        $('chat-search-button').click();
      }
    });
    $('chat-mark-read').addEventListener('click', markRunMessagesRead);
    $('terminal-input-form').addEventListener('submit', sendTerminalInput);
    $('terminal-input').addEventListener('keydown', (event) => {
      if (event.key === 'Enter' && !event.shiftKey) {
        event.preventDefault();
        $('terminal-input-form').requestSubmit();
      }
    });
    $('terminal-run-select').addEventListener('change', (event) => { renderTerminalMcpButton(event.target.value); if (event.target.value) connectTerminal(event.target.value); });
    $('terminal-mcp-button').addEventListener('click', () => loadRunMcpConfig($('terminal-run-select').value));
    $('runs-list').addEventListener('click', (event) => { const button = event.target.closest('[data-action="terminal-run"]'); if (button) { $('terminal-run-select').value = button.dataset.id; connectTerminal(button.dataset.id); } });
    $('event-filter').addEventListener('input', renderEvents);
    document.querySelectorAll('.rail-item').forEach((item) => item.addEventListener('click', () => {
      document.querySelectorAll('.rail-item').forEach((button) => button.classList.remove('active'));
      item.classList.add('active');
      $(item.dataset.scrollTarget)?.scrollIntoView({ behavior: 'smooth', block: 'start' });
    }));
  }

  bind();
  renderHosts();
  renderHostSummary();
  renderAdapterProbe();
  loadHost();
  state.timer = window.setInterval(() => { if (!state.loading && document.visibilityState === 'visible') loadHost(); }, 8000);
})();
