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
