const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const chatState = require('./chat-state.js');

test('command palette exposes keyboard and active-descendant accessibility contracts', () => {
  const appSource = fs.readFileSync(path.join(__dirname, 'app.js'), 'utf8');
  for (const token of [
    'aria-activedescendant',
    "event.key === 'ArrowDown'",
    "event.key === 'ArrowUp'",
    "event.key === 'PageDown'",
    "event.key === 'PageUp'",
    "event.key === 'Home'",
    "event.key === 'End'",
    'commandPaletteReturnFocus',
  ]) {
    assert.ok(appSource.includes(token), `missing command palette accessibility contract: ${token}`);
  }
});

test('summarizes project home from host snapshot run and recovery state', () => {
  const summary = chatState.buildProjectHomeSummary({
    project: { id: 'proj-1' },
    runs: [
      { status: 'queued' }, { status: 'starting' }, { status: 'running' },
      { status: 'waiting_user' }, { status: 'cancel_requested' }, { status: 'completed' },
      { status: 'stopping' },
    ],
    collaborationState: {
      deliveries: { a: { status: 'pending' }, b: { status: 'done' } },
      decisions: { d: { status: 'pending' } },
      operations: { o: { status: 'needs_reconcile' } },
    },
  }, { hostId: 'host-a', projectId: 'proj-1' });
  assert.equal(summary.hostQualifiedProjectId, 'host-a:proj-1');
  assert.equal(summary.activeRuns, 5);
  assert.equal(summary.pendingDeliveries, 1);
  assert.equal(summary.needsYou, 1);
  assert.equal(summary.needsReconcile, 1);
});

test('builds a bounded search and pagination query', () => {
  const query = new URLSearchParams(chatState.buildMessageQuery({
    before: 'older-message', search: '  failing test  ', limit: 500,
  }));
  assert.equal(query.get('before'), 'older-message');
  assert.equal(query.get('q'), 'failing test');
  assert.equal(query.get('limit'), '100');
});

test('groups task statuses and filters by status, keyword, and assignee', () => {
  const tasks = [
    { id: 'backlog', title: 'Plan API', status: 'backlog', assignee_bot_id: 'bot-a' },
    { id: 'ready', title: 'Ready UI', status: 'ready', assignee_bot_id: 'bot-b' },
    { id: 'running', title: 'Ship chat', status: 'running', assignee_bot_id: 'bot-a' },
    { id: 'waiting', title: 'Wait for user', status: 'waiting_user', assignee_bot_id: 'bot-b' },
    { id: 'review', title: 'Review filters', status: 'review', assignee_bot_id: 'bot-a' },
    { id: 'failed', title: 'Broken build', status: 'failed', assignee_bot_id: 'bot-b' },
    { id: 'completed', title: 'Done', status: 'completed', assignee_bot_id: 'bot-a' },
  ];
  assert.deepEqual(chatState.taskStatusFilterCounts(tasks).map((group) => [group.id, group.count]), [
    ['all', 7], ['backlog', 2], ['active', 2], ['review', 1], ['failed', 1], ['completed', 1],
  ]);
  assert.equal(chatState.taskStatusGroup('dispatching'), 'active');
  assert.deepEqual(
    chatState.filterTasks(tasks, { status: 'active', query: 'chat', botId: 'bot-a' }).map((task) => task.id),
    ['running'],
  );
  assert.deepEqual(
    chatState.filterTasks(tasks, { status: 'backlog', botId: 'bot-b' }).map((task) => task.id),
    ['ready'],
  );
});

test('parses known Bot mentions into safe text and mention segments', () => {
  assert.deepEqual(
    chatState.parseBotMentionSegments('请 @Builder 修复，@Builder 之后交给 @Review Bot。', {
      builder: 'Builder',
      reviewer: 'Review Bot',
    }),
    [
      { type: 'text', text: '请 ' },
      { type: 'mention', text: '@Builder', name: 'Builder', botId: 'builder' },
      { type: 'text', text: ' 修复，' },
      { type: 'mention', text: '@Builder', name: 'Builder', botId: 'builder' },
      { type: 'text', text: ' 之后交给 ' },
      { type: 'mention', text: '@Review Bot', name: 'Review Bot', botId: 'reviewer' },
      { type: 'text', text: '。' },
    ],
  );
  assert.deepEqual(chatState.parseBotMentionSegments('unsafe@example.test', { bot: 'unsafe' }), [
    { type: 'text', text: 'unsafe@example.test' },
  ]);
});

test('applies a fresh page and keeps older message IDs when prepending', () => {
  const first = chatState.applyMessagePage({}, {
    messages: [{ id: 'm2' }, { id: 'm3' }], next_cursor: 'm1', unread_count: 3,
  });
  assert.deepEqual(first.messageIds, ['m2', 'm3']);
  assert.equal(first.cursor, 'm1');
  assert.equal(first.hasMore, true);
  assert.equal(first.unreadCount, 3);
  const older = chatState.applyMessagePage(first, {
    messages: [{ id: 'm1' }, { id: 'm2' }], next_cursor: null, unread_count: 2,
  }, false);
  assert.deepEqual(older.messageIds, ['m2', 'm3', 'm1']);
  assert.equal(older.hasMore, false);
  assert.equal(older.unreadCount, 2);
});

test('formats unread state and preserves scroll after prepending', () => {
  assert.equal(chatState.unreadLabel(4), '未读 4');
  assert.equal(chatState.unreadLabel(0), '');
  assert.equal(chatState.preserveScrollAfterPrepend(400, 120, 760), 480);
});

test('formats worktree diff summaries and file insertion/deletion statistics', () => {
  const diff = {
    branch: 'review/ui',
    dirty: true,
    files: [
      { path: 'src/app.js', status: 'M', insertions: 4, deletions: 2 },
      { path: 'notes.txt', status: '??', insertions: 3, deletions: 0 },
    ],
  };
  assert.deepEqual(chatState.worktreeDiffTotals(diff), {
    fileCount: 2,
    insertions: 7,
    deletions: 2,
  });
  assert.equal(chatState.formatWorktreeDiffFileStats(diff.files[0]), '+4 / -2');
  assert.equal(chatState.formatDiffFileStats(diff.files[1]), '+3 / -0');
  assert.equal(chatState.formatWorktreeDiffSummary(diff), 'review/ui · 有未提交修改 · 2 个文件 · +7 / -2');
  assert.equal(chatState.formatDiffSummary({ branch: 'main', dirty: false, files: [] }), 'main · 干净 · 0 个文件 · +0 / -0');
});

test('formats bounded worktree diff truncation details', () => {
  assert.equal(
    chatState.formatWorktreeDiffTruncation({ truncated: true, bytes: 128, max_bytes: 256 }),
    '已截断，已展示 128 / 256 字节。',
  );
  assert.equal(chatState.formatDiffTruncation({ truncated: false, bytes: 4, max_bytes: 256 }), '');
});

test('formats all adapter probe statuses and capabilities', () => {
  const reports = chatState.formatAdapterProbe({
    agents: [
      {
        kind: 'codex',
        display_name: 'Codex',
        status: 'available',
        version: 'codex 1.2.3',
        capabilities: { supports_pty: true, supports_cli_prompt: true },
      },
      {
        kind: 'claude',
        display_name: 'Claude Code',
        status: 'available_unverified',
        capabilities: { supports_pty: true, supports_cli_prompt: true },
      },
      { kind: 'open_code', status: 'not_found', capabilities: {} },
      { kind: 'agy', status: 'not_executable', capabilities: {} },
      {
        kind: 'custom',
        status: 'missing_command_override',
        diagnostic: 'Provide a command override.',
        capabilities: { supports_pty: true, supports_cli_prompt: false },
      },
    ],
  });
  assert.deepEqual(reports.map((report) => report.kind), ['codex', 'claude', 'open_code', 'agy', 'custom']);
  assert.deepEqual(reports.map((report) => report.status), [
    'available', 'available_unverified', 'not_found', 'not_executable', 'missing_command_override',
  ]);
  assert.equal(reports[0].statusLabel, '可用');
  assert.equal(reports[0].versionLabel, 'codex 1.2.3');
  assert.equal(reports[0].supportsPty, true);
  assert.equal(reports[0].supportsCliPrompt, true);
  assert.equal(reports[4].diagnostic, 'Provide a command override.');
  assert.equal(chatState.adapterStatusLabel('not_found'), '未找到命令');
});

test('clears host-scoped state when changing host', () => {
  const cleared = chatState.clearHostScopedState({
    activeHostId: 'local',
    activeProjectId: 'local-project',
    data: { projects: ['stale'] },
    hello: { id: 'local' },
    adapterProbe: { hostId: 'local', agents: [] },
    adapterProbeHostId: 'local',
    eventCursor: 42,
    chatRunId: 'run-1',
    launchWarnings: ['old warning'],
    diffHostId: 'local',
    diffProjectId: 'local-project',
    diffWorktreeId: 'worktree-1',
    diffData: { branch: 'stale' },
    diffLoading: true,
    diffError: 'old error',
  }, 'remote');
  assert.equal(cleared.activeHostId, 'remote');
  assert.equal(cleared.activeProjectId, null);
  assert.equal(cleared.data, null);
  assert.equal(cleared.hello, null);
  assert.equal(cleared.adapterProbe, null);
  assert.equal(cleared.adapterProbeHostId, null);
  assert.equal(cleared.eventCursor, 0);
  assert.equal(cleared.chatRunId, null);
  assert.deepEqual(cleared.launchWarnings, []);
  assert.equal(cleared.diffHostId, null);
  assert.equal(cleared.diffProjectId, null);
  assert.equal(cleared.diffWorktreeId, null);
  assert.equal(cleared.diffData, null);
  assert.equal(cleared.diffLoading, false);
  assert.equal(cleared.diffError, '');
});

test('extracts launch warnings from start-agent responses', () => {
  assert.deepEqual(
    chatState.extractLaunchWarnings({ launch_warnings: [' PATH fallback ', '', null, 'version not checked'] }),
    ['PATH fallback', 'version not checked'],
  );
  assert.deepEqual(chatState.extractLaunchWarnings({ run: { launch_warnings: ['nested warning'] } }), ['nested warning']);
  assert.deepEqual(chatState.extractLaunchWarnings({}), []);
});

test('builds an explicit safe launch request with MCP disabled by default', () => {
  assert.deepEqual(chatState.buildLaunchRequest({}), {
    command_override: null,
    args: [],
    task_prompt: null,
    model: null,
    auto_attach_mcp: false,
  });
  assert.deepEqual(chatState.buildLaunchRequest({
    model: '  o4-mini ', commandOverride: '/usr/local/bin/agent', autoAttachMcp: true,
    grantedScopes: ['project:read'],
  }), {
    command_override: '/usr/local/bin/agent',
    args: [],
    task_prompt: null,
    model: 'o4-mini',
    auto_attach_mcp: true,
  });
  assert.equal(JSON.stringify(chatState.buildLaunchRequest({ token: 'Bearer secret' })).includes('secret'), false);
});

test('assesses launch readiness without exposing credentials', () => {
  const blocked = chatState.assessLaunchReadiness({
    run: { status: 'queued', bot_id: 'bot-1' },
    bot: { id: 'bot-1' },
    adapter: { kind: 'custom', status: 'available', capabilities: { requires_command_override: true } },
    autoAttachMcp: true,
    grantedScopes: ['run:control'],
    requiredScopes: ['project:read'],
  });
  assert.equal(blocked.status, 'blocked');
  assert.equal(blocked.ready, false);
  assert.match(blocked.errors.join(' '), /命令覆盖/);
  assert.match(blocked.errors.join(' '), /project:read/);
  const customOverride = chatState.assessLaunchReadiness({
    run: { status: 'queued', bot_id: 'bot-1' },
    bot: { id: 'bot-1' },
    adapter: { kind: 'custom', status: 'missing_command_override', capabilities: { requires_command_override: true } },
    commandOverride: '/bin/echo',
    autoAttachMcp: false,
  });
  assert.equal(customOverride.ready, true);
  assert.equal(customOverride.status, 'ready_with_warnings');
  const ready = chatState.assessLaunchReadiness({
    run: { status: 'queued', bot_id: 'bot-1' },
    bot: { id: 'bot-1' },
    adapter: { kind: 'codex', status: 'available', capabilities: { supports_pty: true, supports_model_flag: true } },
    model: 'o4-mini',
    autoAttachMcp: false,
    grantedScopes: ['project:read'],
  });
  assert.equal(ready.status, 'ready');
  assert.equal(ready.autoAttachMcp, false);
  assert.equal(JSON.stringify(ready).includes('Bearer'), false);
});

test('formats launch scope and result summaries', () => {
  assert.equal(
    chatState.formatLaunchWizardScopeSummary(['project:read', 'run:control'], ['project:read']),
    '当前 Host scope：project:read, run:control · MCP 需要：project:read',
  );
  const result = chatState.formatLaunchWizardResult({
    process_id: 'process-1',
    run: { status: 'running' },
    launch_warnings: [' PATH fallback '],
  }, 'restart');
  assert.deepEqual(result, {
    ok: true,
    action: 'restart',
    status: 'running',
    label: 'Run 已重启',
    processId: 'process-1',
    run: { status: 'running' },
    warnings: ['PATH fallback'],
  });
});

test('formats host restart recovery event reasons', () => {
  assert.equal(
    chatState.formatEventReason({ payload: { reason: 'host_restarted' } }),
    'Host 重启恢复（reason: host_restarted）',
  );
  assert.equal(chatState.formatEventReason({ payload: { reason: 'manual_retry' } }), 'reason: manual_retry');
  assert.equal(chatState.formatEventReason({ payload: {} }), '');
});

test('classifies event cursors against the retained floor and host ceiling', () => {
  const bounds = chatState.eventCursorBounds({ oldest_event_seq: 10, last_event_seq: 20 });
  assert.deepEqual(bounds, { floor: 9, ceiling: 20, oldestEventSeq: 10, lastEventSeq: 20 });
  assert.equal(chatState.classifyEventCursor(8, bounds), 'stale');
  assert.equal(chatState.classifyEventCursor(9, bounds), 'valid');
  assert.equal(chatState.classifyEventCursor(20, bounds), 'valid');
  assert.equal(chatState.classifyEventCursor(21, bounds), 'future');
  assert.deepEqual(chatState.resolveEventCursor(0, bounds), {
    cursor: 9, status: 'stale', reset: true, floor: 9, ceiling: 20,
  });
  assert.deepEqual(chatState.resolveEventCursor(99, bounds), {
    cursor: 20, status: 'future', reset: true, floor: 9, ceiling: 20,
  });
  assert.deepEqual(chatState.resolveEventCursor('malformed', bounds), {
    cursor: 9, status: 'invalid', reset: true, floor: 9, ceiling: 20,
  });
});

test('deduplicates and orders event stream packets without moving the cursor backwards', () => {
  const first = chatState.seedEventStreamState([
    { id: 'event-2', sequence: 2, name: 'second' },
    { id: 'event-1', sequence: 1, name: 'first' },
  ], 2);
  assert.deepEqual(first.events.map((event) => event.sequence), [1, 2]);
  const duplicate = chatState.mergeEventStreamState(first, { id: 'event-1', sequence: 1, name: 'first' });
  assert.equal(duplicate.accepted, false);
  assert.equal(duplicate.reason, 'duplicate');
  const outOfOrder = chatState.mergeEventStreamState(duplicate, { id: 'event-3', sequence: 3, name: 'third' });
  assert.equal(outOfOrder.accepted, true);
  assert.deepEqual(outOfOrder.events.map((event) => event.sequence), [1, 2, 3]);
  assert.equal(outOfOrder.cursor, 3);
  const latePacket = chatState.mergeEventStreamState(outOfOrder, { id: 'event-late', sequence: 2, name: 'duplicate sequence' });
  assert.equal(latePacket.accepted, false);
  assert.equal(latePacket.reason, 'duplicate');
  assert.equal(latePacket.cursor, 3);
  assert.deepEqual(latePacket.events.map((event) => event.sequence), [1, 2, 3]);
  const unseenLatePacket = chatState.mergeEventStreamState(
    chatState.seedEventStreamState([{ id: 'event-3-only', sequence: 3 }], 3),
    { id: 'event-2-unseen', sequence: 2 },
  );
  assert.equal(unseenLatePacket.accepted, false);
  assert.equal(unseenLatePacket.reason, 'out_of_order');
});

test('resets event reconnect backoff after a successful recovery', () => {
  assert.deepEqual(chatState.nextEventReconnectBackoff(0), { attempt: 1, delay: 1000 });
  assert.deepEqual(chatState.nextEventReconnectBackoff(4), { attempt: 5, delay: 15000 });
  assert.deepEqual(chatState.nextEventReconnectBackoff(10), { attempt: 11, delay: 15000 });
  assert.deepEqual(chatState.resetEventReconnectBackoff(), { attempt: 0, delay: 0 });
});

test('formats delivery policy decisions for safe UI rendering', () => {
  assert.equal(chatState.formatMergePolicy('auto_after_tests'), '测试通过后自动');
  assert.equal(chatState.formatMergeDecision('wait_for_tests'), '等待测试通过');
  assert.equal(
    chatState.formatMergeDecision({ deny: { reason: '<unsafe reason>' } }),
    '拒绝：<unsafe reason>',
  );
  assert.deepEqual(chatState.formatMergeEvaluation({
    effective_policy: 'auto_after_tests',
    decision: 'approve',
    applied: true,
  }), {
    effectivePolicy: 'auto_after_tests',
    effectivePolicyLabel: '测试通过后自动',
    decision: 'approve',
    decisionLabel: '批准',
    applied: true,
  });
});

test('resolves persisted project and task merge policies with inheritance', () => {
  const project = { merge_policy: 'AUTO_AFTER_REVIEW' };
  const inheritedTask = { merge_policy_override: null };
  const overriddenTask = { merge_policy_override: 'coordinator_decides' };
  assert.equal(chatState.resolveEffectiveMergePolicy(project, inheritedTask), 'auto_after_review');
  assert.equal(chatState.resolveEffectiveMergePolicy(project, overriddenTask), 'coordinator_decides');
  assert.deepEqual(chatState.formatEffectiveMergePolicy(project, inheritedTask), {
    policy: 'auto_after_review',
    label: '审阅通过后自动',
    inherited: true,
  });
  assert.deepEqual(chatState.formatEffectiveMergePolicy(project, overriddenTask), {
    policy: 'coordinator_decides',
    label: 'Coordinator 决定',
    inherited: false,
  });
  assert.equal(chatState.resolveEffectiveMergePolicy({ merge_policy: 'unsupported' }, {}), 'manual');
});

test('formats a project tools directory summary with unique scopes', () => {
  assert.equal(
    chatState.formatProjectToolsSummary({
      tools: [
        { name: 'task.list', required_scopes: ['project:read'], high_privilege: false },
        { name: 'task.merge', required_scopes: ['task:write', 'project:read'], high_privilege: true },
      ],
    }),
    '工具 2 个 · 高权限 1 个 · scope project:read, task:write',
  );
});

test('formats a Run MCP config command, scope summary, and portable JSON', () => {
  const config = {
    protocol: 1,
    run_id: 'run-1',
    project_id: 'project-1',
    bot_id: 'bot-1',
    role: 'worker',
    command: 'agentd',
    args: ['mcp', '--project-id', 'project-1', '--role', 'worker', '--bot-id', 'bot-1', '--scope', 'project:read', 'task:write'],
  };
  assert.equal(
    chatState.formatRunMcpCommand(config),
    'agentd mcp --project-id project-1 --role worker --bot-id bot-1 --scope project:read task:write',
  );
  assert.equal(chatState.formatRunMcpScopeSummary(config), 'project:read, task:write');
  assert.match(chatState.formatRunMcpJson(config), /"command": "agentd"/);
  assert.match(chatState.formatRunMcpJson(config), /"run_id": "run-1"/);
});

test('fuzzy matches and sorts command palette entries by relevance', () => {
  const items = [
    { label: '文件浏览器', searchText: '文件浏览器 files' },
    { label: 'Worktree Diff', searchText: 'worktree diff' },
    { label: '项目 · 文件测试', searchText: '项目 文件测试' },
  ];
  assert.deepEqual(
    chatState.filterCommandPaletteItems(items, 'file').map((item) => item.label),
    ['文件浏览器'],
  );
  assert.deepEqual(
    chatState.filterCommandPaletteItems(items, 'work').map((item) => item.label),
    ['Worktree Diff'],
  );
  assert.deepEqual(
    chatState.filterCommandPaletteItems(items, '文测').map((item) => item.label),
    ['项目 · 文件测试'],
  );
});

test('clears project tools and delivery evaluation state when changing host', () => {
  const cleared = chatState.clearHostScopedState({
    activeHostId: 'local',
    projectTools: [{ name: 'stale.tool' }],
    toolsProjectId: 'stale-project',
    toolsHostId: 'local',
    toolsLoading: true,
    toolsError: 'stale error',
    toolsRequest: 4,
    mergeEvaluations: { task: { applied: true } },
    mergeEvaluationLoading: { task: true },
    mergePolicySelections: { task: 'auto_after_tests' },
    mergeEvaluationRequest: 7,
  }, 'remote');
  assert.equal(cleared.activeHostId, 'remote');
  assert.deepEqual(cleared.projectTools, []);
  assert.equal(cleared.toolsProjectId, null);
  assert.equal(cleared.toolsHostId, null);
  assert.equal(cleared.toolsLoading, false);
  assert.equal(cleared.toolsError, '');
  assert.equal(cleared.toolsRequest, 5);
  assert.deepEqual(cleared.mergeEvaluations, {});
  assert.deepEqual(cleared.mergeEvaluationLoading, {});
  assert.deepEqual(cleared.mergePolicySelections, {});
  assert.equal(cleared.mergeEvaluationRequest, 8);
});

test('clears Run MCP config state when changing host', () => {
  const cleared = chatState.clearHostScopedState({
    activeHostId: 'local',
    mcpConfig: { command: 'agentd' },
    mcpConfigHostId: 'local',
    mcpConfigProjectId: 'project-1',
    mcpConfigRunId: 'run-1',
    mcpConfigLoading: true,
    mcpConfigError: 'stale error',
    mcpConfigRequest: 6,
  }, 'remote');
  assert.equal(cleared.activeHostId, 'remote');
  assert.equal(cleared.mcpConfig, null);
  assert.equal(cleared.mcpConfigHostId, null);
  assert.equal(cleared.mcpConfigProjectId, null);
  assert.equal(cleared.mcpConfigRunId, null);
  assert.equal(cleared.mcpConfigLoading, false);
  assert.equal(cleared.mcpConfigError, '');
  assert.equal(cleared.mcpConfigRequest, 7);
});

test('formats Bot memory search hits with source, topic, line, and snippet', () => {
  assert.deepEqual(chatState.formatBotMemorySearchResults({
    hits: [
      { source: { main_memory: null }, line_number: 3, snippet: '<safe snippet>' },
      { source: { note: { topic: 'journal/2026-12-30' } }, line_number: 7, snippet: 'shipped UI' },
    ],
  }), [
    {
      source: 'main_memory', topic: '', sourceLabel: '主记忆', lineNumber: 3,
      snippet: '<safe snippet>', label: '主记忆 · 第 3 行',
    },
    {
      source: 'note', topic: 'journal/2026-12-30', sourceLabel: '笔记 · journal/2026-12-30', lineNumber: 7,
      snippet: 'shipped UI', label: '笔记 · journal/2026-12-30 · 第 7 行',
    },
  ]);
});

test('summarizes Bot memory notes for a compact list', () => {
  assert.deepEqual(chatState.formatBotMemoryNotesSummary({ notes: [
    { topic: 'architecture', content: '\nFirst design decision\nsecond line', version: 2, size_bytes: 44 },
    { topic: 'empty', content: '', version: 1, size_bytes: 0 },
  ] }), [
    { topic: 'architecture', preview: 'First design decision', summary: 'First design decision', version: 2, sizeBytes: 44 },
    { topic: 'empty', preview: '空笔记', summary: '空笔记', version: 1, sizeBytes: 0 },
  ]);
});

test('clears Bot soul, memory, notes, and search state on Host or project scope reset', () => {
  const previous = {
    activeHostId: 'local',
    activeProjectId: 'project-1',
    botMemoryHostId: 'local',
    botMemoryProjectId: 'project-1',
    selectedBotId: 'bot-1',
    botMemoryPanelOpen: true,
    botMemoryRequest: 4,
    botSoulMarkdown: 'secret soul',
    botSoulVersion: 2,
    botMemoryMarkdown: '# Memory',
    botMemoryVersion: 3,
    botMemoryNotes: [{ topic: 'architecture' }],
    botMemorySearch: 'needle',
    botMemorySearchHits: [{ snippet: 'needle' }],
    botMemoryNoteTopic: 'architecture',
    botMemoryNoteContent: 'details',
    botMemoryNoteVersion: 1,
    botMemoryNoteExists: true,
    botMemoryNoteRequest: 7,
  };
  const projectCleared = chatState.clearBotMemoryState(previous);
  assert.equal(projectCleared.selectedBotId, null);
  assert.equal(projectCleared.botMemoryPanelOpen, false);
  assert.equal(projectCleared.botSoulMarkdown, '');
  assert.equal(projectCleared.botMemoryMarkdown, '');
  assert.deepEqual(projectCleared.botMemoryNotes, []);
  assert.equal(projectCleared.botMemorySearch, '');
  assert.deepEqual(projectCleared.botMemorySearchHits, []);
  assert.equal(projectCleared.botMemoryNoteTopic, '');
  assert.equal(projectCleared.botMemoryNoteExists, false);
  assert.equal(projectCleared.botMemoryRequest, 5);
  const hostCleared = chatState.clearHostScopedState(previous, 'remote');
  assert.equal(hostCleared.activeHostId, 'remote');
  assert.equal(hostCleared.activeProjectId, null);
  assert.equal(hostCleared.selectedBotId, null);
  assert.deepEqual(hostCleared.botMemoryNotes, []);
  assert.equal(hostCleared.botMemorySearch, '');
});

test('filters and formats project group messages with bot, task, and time labels', () => {
  const messages = [
    {
      id: 'm-1', task_id: 'task-1', sender_bot_id: 'bot-a', recipient_bot_id: 'bot-b',
      body: '<safe body>', created_at: '2026-12-30T12:34:56Z',
    },
    { id: 'm-2', task_id: 'task-2', body: 'project note', created_at: '2026-12-30T13:00:00Z' },
  ];
  assert.equal(chatState.filterProjectMessages(messages, 'task-1').length, 1);
  assert.equal(chatState.filterProjectMessages(messages).length, 2);
  const formatted = chatState.formatProjectMessage(messages[0], { 'bot-a': 'Developer', 'bot-b': 'Reviewer' }, { 'task-1': 'Build UI' });
  assert.deepEqual(formatted, {
    id: 'm-1', senderId: 'bot-a', senderName: 'Developer', recipientId: 'bot-b', recipientName: 'Reviewer',
    taskId: 'task-1', taskName: 'Build UI', body: '<safe body>', role: '',
    createdAt: '2026-12-30T12:34:56Z', timeLabel: formatted.timeLabel,
  });
  assert.match(formatted.timeLabel, /2026/);
});

test('summarizes Coordinator schedule dispatched and blocked tasks', () => {
  const summary = chatState.formatScheduleResultSummary({
    dispatched: [{
      task: { id: 'task-1' },
      run: { worktree_path: '/tmp/worktrees/task-1' },
    }, {
      task: { id: 'task-3' },
      worktree_error: '<unsafe diagnostic>',
    }],
    blocked: [{ task_id: 'task-2', reason: 'task has no assignee bot' }],
  }, { 'task-1': 'Implement', 'task-2': 'Review', 'task-3': 'Provision' }, [
    { task_id: 'task-1', branch: 'agentd/demo/task-1', status: 'ready', path: '/tmp/worktrees/task-1' },
  ]);
  assert.equal(summary.dispatchedCount, 2);
  assert.equal(summary.blockedCount, 1);
  assert.equal(summary.worktreeErrorCount, 1);
  assert.deepEqual(summary.dispatchedLabels, ['Implement', 'Provision']);
  assert.match(summary.text, /agentd\/demo\/task-1 · ready/);
  assert.match(summary.text, /Worktree 错误：<unsafe diagnostic>/);
  assert.deepEqual(summary.blockedLabels, ['Review（task has no assignee bot）']);
  assert.match(summary.text, /已调度 2 个任务/);
  assert.match(summary.text, /阻塞 1 个任务/);
});

test('generates the three Orca Bot soul templates', () => {
  for (const role of ['coordinator', 'developer', 'reviewer']) {
    const template = chatState.buildSoulTemplate(role);
    assert.match(template, /^# /);
    assert.match(template, /工作方式/);
  }
  assert.equal(chatState.buildSoulTemplate('unknown'), '');
  assert.equal(chatState.soulTemplateForRole('DEVELOPER'), chatState.buildSoulTemplate('developer'));
});

test('clears project collaboration state when switching Host', () => {
  const cleared = chatState.clearHostScopedState({
    activeHostId: 'local',
    activeProjectId: 'project-1',
    projectMessagesHostId: 'local',
    projectMessagesProjectId: 'project-1',
    projectMessages: [{ id: 'stale-message' }],
    projectMessagesFilterTaskId: 'task-1',
    projectMessagesRequest: 2,
    taskDependencies: { 'task-1': [{ depends_on_task_id: 'task-2' }] },
    taskDependenciesLoading: { 'task-1': true },
    scheduleResult: { dispatched: [{ task: { id: 'task-1' } }] },
    scheduleRequest: 4,
  }, 'remote');
  assert.equal(cleared.activeHostId, 'remote');
  assert.equal(cleared.activeProjectId, null);
  assert.deepEqual(cleared.projectMessages, []);
  assert.equal(cleared.projectMessagesHostId, null);
  assert.equal(cleared.projectMessagesProjectId, null);
  assert.equal(cleared.projectMessagesFilterTaskId, '');
  assert.equal(cleared.projectMessagesRequest, 3);
  assert.deepEqual(cleared.taskDependencies, {});
  assert.deepEqual(cleared.taskDependenciesLoading, {});
  assert.equal(cleared.scheduleResult, null);
  assert.equal(cleared.scheduleRequest, 5);
});

test('reduces delivery, decision, and operation events idempotently', () => {
  const events = [
    {
      id: 'event-1', sequence: 1, name: 'task.delivery_status_changed', entity_kind: 'task', entity_id: 'task-1',
      payload: { from: 'none', to: 'proposed', version: 2 },
    },
    {
      id: 'event-2', sequence: 2, name: 'human_decision.created', entity_kind: 'human_decision', entity_id: 'decision-1',
      payload: { status: 'pending', version: 1, question: 'Choose a delivery', options: ['approve', 'reject'] },
    },
    {
      id: 'event-3', sequence: 3, name: 'operation.created', entity_kind: 'operation', entity_id: 'operation-1',
      payload: { operation_id: 'operation-1', request_id: 'request-1', status: 'pending', version: 1 },
    },
    {
      id: 'event-4', sequence: 4, name: 'operation.failed', entity_kind: 'operation', entity_id: 'operation-1',
      payload: { operation_id: 'operation-1', request_id: 'request-1', status: 'failed', version: 2, error_code: 'git_push_failed' },
    },
    {
      id: 'event-5', sequence: 5, name: 'human_decision.answered', entity_kind: 'human_decision', entity_id: 'decision-1',
      payload: { status: 'answered', version: 2, answer: 'approve' },
    },
  ];
  const tasks = [{ id: 'task-1', project_id: 'project-1', title: 'Ship UI', delivery_status: 'proposed', version: 2 }];
  const state = chatState.seedCollaborationState(events, tasks);
  const replayed = chatState.mergeCollaborationEvents(state, events.concat(events));
  assert.deepEqual(replayed, state);
  assert.equal(state.taskDeliveries['task-1'].status, 'proposed');
  assert.equal(state.decisions['decision-1'].status, 'answered');
  assert.equal(state.operations['operation-1'].status, 'failed');
  assert.equal(state.operations['operation-1'].errorCode, 'git_push_failed');
  const cards = chatState.buildCollaborationCards(state, { projectId: 'project-1', tasks });
  assert.deepEqual(cards.map((card) => card.type), ['delivery', 'operation', 'decision']);
  assert.equal(cards[0].statusLabel, '待交付审批');
  assert.equal(cards[1].statusLabel, '执行失败');
  assert.equal(cards[2].statusLabel, '已回答');
});

test('keeps retained delivery transition history while honoring the latest task snapshot', () => {
  const state = chatState.seedCollaborationState([
    {
      id: 'delivery-proposed', sequence: 10, name: 'task.delivery_status_changed', entity_kind: 'task', entity_id: 'task-1',
      payload: { from: 'none', to: 'proposed', version: 6 },
    },
    {
      id: 'delivery-approved', sequence: 11, name: 'task.delivery_status_changed', entity_kind: 'task', entity_id: 'task-1',
      payload: { from: 'proposed', to: 'approved', version: 7 },
    },
  ], [{ id: 'task-1', project_id: 'project-1', title: 'Ship UI', delivery_status: 'approved', version: 9 }]);
  assert.equal(state.taskDeliveries['task-1'].status, 'approved');
  assert.deepEqual(state.taskDeliveries['task-1'].transitions.map((transition) => transition.to), ['proposed', 'approved']);
});

test('normalizes mention planner receipts with stable codes and safe request summaries', () => {
  const codes = [
    'unknown_mention', 'duplicate_target', 'policy_never', 'active_run',
    'dependencies_blocked', 'permission_denied', 'accepted',
  ];
  const receipts = codes.map((code, ordinal) => chatState.normalizeDispatchReceipt({
    ordinal,
    project_id: 'project-1',
    message_id: 'message-1',
    bot_id: `bot-${ordinal}`,
    code,
    persisted: code !== 'unknown_mention',
    reused: code === 'duplicate_target',
    request_id: `request-${ordinal}-123456789`,
  }));
  assert.deepEqual(receipts.map((receipt) => receipt.code), codes);
  assert.equal(receipts[0].persisted, false);
  assert.equal(receipts[1].reused, true);
  assert.equal(chatState.formatRequestIdSummary(receipts[6].requestId), 'request_id …23456789');
  assert.equal(chatState.formatRequestIdSummary('/home/private/project'), '');
  assert.equal(chatState.formatDispatchReceiptSummary(receipts[1]), 'duplicate_target · 重复目标 · persisted · reused · request_id …23456789');
});

test('merges persisted delivery rows and duplicate targets without duplicating cards', () => {
  const rows = [
    { id: 'delivery-1', project_id: 'project-1', message_id: 'message-1', bot_id: 'bot-1', task_id: 'task-1', status: 'accepted', request_id: 'request-1', version: 2 },
    { id: 'delivery-2', project_id: 'project-1', message_id: 'message-1', bot_id: 'bot-1', task_id: 'task-1', status: 'accepted', request_id: 'request-2', version: 2 },
  ];
  const state = chatState.seedCollaborationState([], [{ id: 'task-1', project_id: 'project-1', title: 'Ship UI' }], rows);
  const cards = chatState.buildCollaborationCards(state, {
    projectId: 'project-1',
    tasks: [{ id: 'task-1', project_id: 'project-1', title: 'Ship UI' }],
  });
  const deliveryCards = cards.filter((card) => card.type === 'message_delivery');
  assert.equal(deliveryCards.length, 2);
  assert.equal(deliveryCards[0].receiptCode, 'accepted');
  assert.equal(deliveryCards[1].receiptCode, 'duplicate_target');
  assert.equal(deliveryCards[1].reused, true);
  const replayed = chatState.mergeCollaborationDeliveries(state, rows);
  assert.equal(chatState.buildCollaborationCards(replayed, { projectId: 'project-1', tasks: [{ id: 'task-1', project_id: 'project-1', title: 'Ship UI' }] }).length, cards.length);
});

test('projects safe collaboration summaries and stable card action metadata', () => {
  const empty = chatState.buildCollaborationSummary(chatState.emptyCollaborationState(), {
    projectId: 'project-1',
    tasks: [],
  });
  assert.deepEqual(empty, {
    total: 0,
    actionable: 0,
    pending: 0,
    failed: 0,
    needsReconcile: 0,
    byType: {},
    empty: true,
    label: '暂无协作更新',
  });

  const state = chatState.seedCollaborationState([
    {
      id: 'decision-event', sequence: 3, name: 'human_decision.created',
      entity_kind: 'human_decision', entity_id: 'decision-1',
      payload: { project_id: 'project-1', task_id: 'task-1', status: 'pending', version: 1, question: 'private question' },
    },
    {
      id: 'operation-event', sequence: 4, name: 'operation.needs_reconcile',
      entity_kind: 'operation', entity_id: 'operation-1',
      payload: { project_id: 'project-1', task_id: 'task-1', status: 'needs_reconcile', phase: 'git_push', attempt: 2, version: 2 },
    },
  ], [{ id: 'task-1', project_id: 'project-1', title: 'Ship UI' }]);
  const cards = chatState.buildCollaborationCards(state, {
    projectId: 'project-1',
    tasks: [{ id: 'task-1', project_id: 'project-1', title: 'Ship UI' }],
  });
  assert.deepEqual(cards.map((card) => [card.type, card.actionable, card.priority]), [
    ['decision', true, 0],
    ['operation', true, 1],
  ]);
  assert.equal(cards[0].summary, '等待人工决策');
  assert.equal(cards[1].summary, '需要恢复 · git_push · 尝试 2');
  assert.equal(cards[0].summary.includes('private question'), false);
  const summary = chatState.buildCollaborationSummary(state, {
    projectId: 'project-1',
    tasks: [{ id: 'task-1', project_id: 'project-1', title: 'Ship UI' }],
  });
  assert.equal(summary.total, 2);
  assert.equal(summary.actionable, 2);
  assert.equal(summary.failed, 1);
  assert.equal(summary.needsReconcile, 1);
  assert.deepEqual(summary.byType, { decision: 1, operation: 1 });
  assert.equal(summary.empty, false);
});

test('coalesces an event delivery with its later persisted row after reconnect', () => {
  const eventState = chatState.seedCollaborationState([{
    id: 'delivery-event', sequence: 3, name: 'message_delivery.created',
    entity_kind: 'message_delivery', entity_id: 'delivery-1',
    payload: { status: 'pending', version: 1, project_id: 'project-1', request_id: 'request-1' },
  }], []);
  const merged = chatState.mergeCollaborationDeliveries(eventState, [{
    id: 'delivery-1', project_id: 'project-1', message_id: 'message-1', bot_id: 'bot-1',
    task_id: 'task-1', status: 'pending', request_id: 'request-1', version: 1,
  }]);
  const cards = chatState.buildCollaborationCards(merged, {
    projectId: 'project-1',
    tasks: [{ id: 'task-1', project_id: 'project-1', title: 'Ship UI' }],
  });
  assert.equal(cards.filter((card) => card.type === 'message_delivery').length, 1);
  assert.equal(cards.filter((card) => card.type === 'delivery_receipt').length, 0);
});

test('does not label a non-accepted persisted delivery as accepted', () => {
  const state = chatState.seedCollaborationState([], [], [{
    id: 'delivery-failed', project_id: 'project-1', message_id: 'message-1', bot_id: 'bot-1',
    status: 'failed', request_id: 'request-1', version: 3,
  }]);
  assert.equal(state.deliveries['delivery-failed'].code, 'unknown');
  const card = chatState.buildCollaborationCards(state, { projectId: 'project-1', tasks: [] })[0];
  assert.equal(card.receiptCode, 'unknown');
  assert.equal(card.status, 'failed');
});

test('builds same-request-id delivery retries and refreshes failed deliveries through transition', () => {
  const receipt = chatState.normalizeDispatchReceipt({
    project_id: 'project-1', message_id: 'message-1', bot_id: 'bot-1', task_id: 'task-1',
    delivery_id: 'delivery-1', request_id: 'request-1', code: 'accepted', persisted: true,
  });
  const createRetry = chatState.buildDeliveryRetryRequest(receipt, 'project-1', { status: 'pending', version: 1, id: 'delivery-1' });
  assert.deepEqual(createRetry, {
    method: 'POST', path: '/projects/project-1/deliveries',
    body: {
      request_id: 'request-1', message_id: 'message-1', bot_id: 'bot-1', task_id: 'task-1', actor_role: 'authorized_user',
    }, requestId: 'request-1',
  });
  const failedRetry = chatState.buildDeliveryRetryRequest(receipt, 'project-1', { status: 'failed', version: 3, id: 'delivery-1' });
  assert.equal(failedRetry.path, '/deliveries/delivery-1/transition');
  assert.equal(failedRetry.body.request_id, 'request-1');
  assert.equal(failedRetry.body.expected_version, 3);
  assert.equal(failedRetry.body.status, 'running');
});

test('redacts sensitive decision text and never projects operation intent fields', () => {
  const state = chatState.seedCollaborationState([
    {
      id: 'sensitive', sequence: 1, name: 'human_decision.created', entity_kind: 'human_decision', entity_id: 'decision-1',
      payload: {
        status: 'pending', version: 1, question: 'Use token=super-secret in /home/private/project?',
        options: ['safe', 'Bearer hidden-token'],
      },
    },
    {
      id: 'operation', sequence: 2, name: 'operation.failed', entity_kind: 'operation', entity_id: 'operation-1',
      payload: {
        status: 'failed', version: 2, request_id: 'request-1', intent_json: '{"token":"secret"}',
        external_ref: '/home/private/project', error_code: 'safe_code',
      },
    },
  ]);
  const decision = state.decisions['decision-1'];
  assert.equal(decision.question.includes('super-secret'), false);
  assert.equal(decision.options[1].includes('hidden-token'), false);
  assert.equal(JSON.stringify(state.operations['operation-1']).includes('intent_json'), false);
  assert.equal(JSON.stringify(state.operations['operation-1']).includes('/home/private'), false);
});

test('sanitizes decision options and removes duplicate or sensitive values', () => {
  const options = chatState.safeDecisionOptions([
    'approve',
    'approve',
    'Bearer hidden-token',
    'Use /home/private/project',
    '<script>alert(1)</script>',
  ]);
  assert.deepEqual(options, [
    'approve',
    'Bearer [已隐藏]',
    'Use [路径已隐藏]',
    '<script>alert(1)<[路径已隐藏]',
  ]);
  assert.equal(options.some((option) => option.includes('hidden-token') || option.includes('/home/private')), false);
});

test('deduplicates human decisions and preserves authoritative context', () => {
  const decisions = chatState.mergeHumanDecisions([
    {
      id: 'decision-1', project_id: 'project-1', question: 'Choose a safe option',
      options: ['approve', 'reject'], status: 'pending', version: 1, request_id: 'request-1',
    },
    {
      id: 'decision-1', project_id: 'project-1', question: 'stale duplicate',
      options: ['stale'], status: 'pending', version: 1, request_id: 'request-1',
    },
  ], [{
    id: 'decision-1', project_id: 'project-1', task_id: 'task-1', run_id: 'run-1', bot_id: 'bot-1',
    question: 'Choose a safe option', options: ['approve', 'reject'], status: 'answered',
    answer: 'approve', version: 2, request_id: 'request-1',
  }]);
  assert.equal(decisions.length, 1);
  assert.deepEqual(decisions[0], {
    id: 'decision-1', decisionId: 'decision-1', projectId: 'project-1', taskId: 'task-1',
    runId: 'run-1', botId: 'bot-1', question: 'Choose a safe option', options: ['approve', 'reject'],
    defaultOption: '', answer: 'approve', status: 'answered', version: 2,
    requestId: 'request-1', createdAt: '', updatedAt: '',
  });
});

test('reuses a decision request ID while retrying after a version conflict', () => {
  const pending = chatState.normalizeHumanDecision({
    id: 'decision-1', options: ['approve', 'reject'], status: 'pending', version: 1,
  });
  const first = chatState.buildDecisionMutationRequest(pending, 'answer', 'approve', 'request-1');
  assert.deepEqual(first.body, {
    expected_version: 1, request_id: 'request-1', actor_role: 'authorized_user', answer: 'approve',
  });
  const refreshed = chatState.resolveDecisionConflict([pending], {
    id: 'decision-1', options: ['approve', 'reject'], status: 'pending', version: 2,
  })[0];
  const retry = chatState.buildDecisionMutationRequest(refreshed, 'answer', 'approve', first.requestId);
  assert.equal(retry.requestId, 'request-1');
  assert.equal(retry.body.expected_version, 2);
  assert.equal(retry.body.answer, 'approve');
});

test('builds a retry request with the original request_id', () => {
  const retry = chatState.buildRetryRequest({
    method: 'post', path: '/projects/project-1/worktrees', body: { task_id: 'task-1' },
  }, 'request-1');
  assert.deepEqual(retry, {
    method: 'POST', path: '/projects/project-1/worktrees', body: { task_id: 'task-1', request_id: 'request-1' }, requestId: 'request-1',
  });
  assert.equal(chatState.buildRetryRequest({ path: '/commands' }, ''), null);
});
