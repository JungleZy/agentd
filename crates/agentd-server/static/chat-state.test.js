const test = require('node:test');
const assert = require('node:assert/strict');
const chatState = require('./chat-state.js');

test('builds a bounded search and pagination query', () => {
  const query = new URLSearchParams(chatState.buildMessageQuery({
    before: 'older-message', search: '  failing test  ', limit: 500,
  }));
  assert.equal(query.get('before'), 'older-message');
  assert.equal(query.get('q'), 'failing test');
  assert.equal(query.get('limit'), '100');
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

test('formats host restart recovery event reasons', () => {
  assert.equal(
    chatState.formatEventReason({ payload: { reason: 'host_restarted' } }),
    'Host 重启恢复（reason: host_restarted）',
  );
  assert.equal(chatState.formatEventReason({ payload: { reason: 'manual_retry' } }), 'reason: manual_retry');
  assert.equal(chatState.formatEventReason({ payload: {} }), '');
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
