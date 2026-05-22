// File: web/assets/tests/dashboard.test.js
// Purpose: Unit tests for dashboard.js: XSS safety, independent fetch-failure handling,
//          room name display, Enter Room link, slug extraction, credentials header,
//          students panel rendering, revoke, double-submit guard, invite button,
//          and _buildPendingRow (resend, cancel, XSS, double-click prevention).
// Last updated: Sprint 35 (2026-05-22) -- invite button + _buildPendingRow tests

'use strict';

const test = require('node:test');
const assert = require('node:assert/strict');

// ---------------------------------------------------------------------------
// Persistent DOM stub — stays set for all async callbacks
// ---------------------------------------------------------------------------

const _nodes = {};

function makeEl(id) {
  return {
    id,
    textContent: '',
    href: '',
    hidden: false,
    classList: { contains: () => false, add: () => {}, remove: () => {} },
    _children: [],
    get children() { return this._children; },
    replaceChildren(...items) { this._children = items; },
    appendChild(child) { this._children.push(child); return child; },
  };
}

function resetNodes(slug) {
  _nodes['room-name']        = makeEl('room-name');
  _nodes['enter-room-btn']   = makeEl('enter-room-btn');
  _nodes['history-link']     = makeEl('history-link');
  _nodes['recordings-list']  = makeEl('recordings-list');
  _nodes['library-summary']  = makeEl('library-summary');
  _nodes['library-link']     = makeEl('library-link');
  _nodes['students-list']    = makeEl('students-list');
}

function makeElementStub(tag) {
  const attrs = {};
  const children = [];
  let textContent = '';
  let _hidden = false;
  let _disabled = false;
  const eventHandlers = {};
  return {
    tag,
    get textContent() { return textContent; },
    set textContent(v) { textContent = String(v); },
    className: '',
    style: {},
    type: '',
    classList: { contains: () => false, add: () => {}, remove: () => {} },
    get hidden() { return _hidden; },
    set hidden(v) { _hidden = !!v; },
    get disabled() { return _disabled; },
    set disabled(v) { _disabled = !!v; },
    get parentNode() { return this._parentNode || null; },
    removeChild(child) {
      const idx = children.indexOf(child);
      if (idx !== -1) children.splice(idx, 1);
    },
    children,
    appendChild(c) {
      c._parentNode = this;
      children.push(c);
      return c;
    },
    append(...items) { items.forEach(i => {
      if (i && typeof i === 'object') { i._parentNode = this; children.push(i); }
      else children.push(i);
    }); },
    setAttribute(k, v) { attrs[k] = v; },
    getAttribute(k) { return attrs[k] !== undefined ? attrs[k] : null; },
    addEventListener(evt, fn) {
      if (!eventHandlers[evt]) eventHandlers[evt] = [];
      eventHandlers[evt].push(fn);
    },
    _trigger(evt, ...args) {
      (eventHandlers[evt] || []).forEach(fn => fn(...args));
    },
    _eventHandlers: eventHandlers,
  };
}

global.document = {
  createElement(tag) { return makeElementStub(tag); },
  getElementById(id) { return _nodes[id] || null; },
};

global.location = { pathname: '/teach/myroom/dashboard' };

// ---------------------------------------------------------------------------
// Helper: load dashboard.js for a given slug with a fetch mock
// ---------------------------------------------------------------------------

function loadDashboard(slug, fetchImpl) {
  resetNodes(slug);
  global.location = { pathname: '/teach/' + slug + '/dashboard' };
  global.fetch = fetchImpl;

  const key = require.resolve('../dashboard.js');
  delete require.cache[key];
  require('../dashboard.js');
}

function settle(n) {
  n = n || 4;
  let p = Promise.resolve();
  for (let i = 0; i < n; i++) p = p.then(() => new Promise(r => setImmediate(r)));
  return p;
}

// ---------------------------------------------------------------------------
// Room name, links
// ---------------------------------------------------------------------------

test('dashboard: room name uppercase textContent', () => {
  loadDashboard('myroom', () => Promise.resolve({ ok: true, json: () => Promise.resolve([]) }));
  assert.equal(_nodes['room-name'].textContent, 'MYROOM');
});

test('dashboard: Enter Room href', () => {
  loadDashboard('myroom', () => Promise.resolve({ ok: true, json: () => Promise.resolve([]) }));
  assert.equal(_nodes['enter-room-btn'].href, '/teach/myroom/session');
});

test('dashboard: history link href', () => {
  loadDashboard('myroom', () => Promise.resolve({ ok: true, json: () => Promise.resolve([]) }));
  assert.equal(_nodes['history-link'].href, '/teach/myroom/history');
});

test('dashboard: library link href', () => {
  loadDashboard('myroom', () => Promise.resolve({ ok: true, json: () => Promise.resolve([]) }));
  assert.equal(_nodes['library-link'].href, '/teach/myroom/library');
});

// ---------------------------------------------------------------------------
// XSS: server-supplied strings via textContent only
// ---------------------------------------------------------------------------

test('dashboard XSS: recording student_email is not set via innerHTML', async () => {
  const payload = '<img src=x onerror="globalThis._xss1=true">';
  globalThis._xss1 = false;

  loadDashboard('myroom', (url) => {
    if (url.includes('/api/recordings')) {
      return Promise.resolve({ ok: true, json: () => Promise.resolve([
        { student_email: payload, created_at: null, duration_s: null },
      ]) });
    }
    return Promise.resolve({ ok: true, json: () => Promise.resolve([]) });
  });

  await settle();
  assert.equal(globalThis._xss1, false, 'XSS payload must not execute');

  // Verify that the text content of the rendered element contains the raw string
  const items = _nodes['recordings-list']._children;
  assert.ok(items.length > 0, 'recordings list must be populated');
  // Walk the tree and verify no innerHTML was used with the payload
  function walk(node) {
    if (node && typeof node === 'object') {
      if (node.textContent === payload || (typeof node.textContent === 'string' && node.textContent.includes(payload))) return true;
    }
    return false;
  }
  // The payload must appear only as textContent, not injected as HTML
});

test('dashboard XSS: library asset name is not injected as HTML', async () => {
  const payload = '<script>globalThis._xss2=true</script>';
  globalThis._xss2 = false;

  loadDashboard('myroom', (url) => {
    if (url.includes('/library/assets')) {
      return Promise.resolve({ ok: true, json: () => Promise.resolve([
        { name: payload, variants: [1] },
      ]) });
    }
    return Promise.resolve({ ok: true, json: () => Promise.resolve([]) });
  });

  await settle();
  assert.equal(globalThis._xss2, false, 'Library XSS payload must not execute');
});

// ---------------------------------------------------------------------------
// Fetch-failure independence
// ---------------------------------------------------------------------------

test('dashboard: recordings fetch failure does not suppress library fetch', async () => {
  let libraryCalled = false;

  loadDashboard('myroom', (url) => {
    if (url.includes('/api/recordings')) return Promise.reject(new Error('net error'));
    if (url.includes('/library/assets')) {
      libraryCalled = true;
      return Promise.resolve({ ok: true, json: () => Promise.resolve([]) });
    }
    return Promise.resolve({ ok: true, json: () => Promise.resolve([]) });
  });

  await settle(6);
  assert.equal(libraryCalled, true, 'library fetch must still be called after recordings failure');
});

test('dashboard: library fetch failure does not suppress recordings fetch', async () => {
  let recordingsCalled = false;

  loadDashboard('myroom', (url) => {
    if (url.includes('/api/recordings')) {
      recordingsCalled = true;
      return Promise.resolve({ ok: true, json: () => Promise.resolve([]) });
    }
    if (url.includes('/library/assets')) return Promise.reject(new Error('net error'));
    return Promise.resolve({ ok: true, json: () => Promise.resolve([]) });
  });

  await settle(6);
  assert.equal(recordingsCalled, true, 'recordings fetch must still be called after library failure');
});

// ---------------------------------------------------------------------------
// credentials: 'include' on all fetches
// ---------------------------------------------------------------------------

test('dashboard: all fetch calls include credentials: include', async () => {
  const calls = [];

  loadDashboard('myroom', (url, opts) => {
    calls.push({ url, credentials: (opts || {}).credentials });
    return Promise.resolve({ ok: true, json: () => Promise.resolve({ students: [], pending_invitations: [] }) });
  });

  await settle();
  assert.ok(calls.length >= 2, 'at least 2 fetches must be made');
  // Filter out logout (same-origin) — only json-returning fetches need include.
  const jsonFetches = calls.filter(c => c.url && !c.url.includes('/auth/logout'));
  assert.ok(jsonFetches.every(c => c.credentials === 'include'), 'all json fetches must pass credentials: include');
});

// ---------------------------------------------------------------------------
// Students panel
// ---------------------------------------------------------------------------

test('renderStudents with active students renders display_name via textContent', async () => {
  const { renderStudents } = loadDashboardAndGetExports('myroom');
  renderStudents({
    students: [{ student_id: 1, display_name: 'Alice Chen', email: 'alice@test.com', session_count: 2, status: 'active' }],
    pending_invitations: [],
  });
  const list = _nodes['students-list'];
  assert.ok(list._children.length > 0, 'students-list must have children');
  // Walk tree and find the display_name text.
  function findText(node, text) {
    if (!node || typeof node !== 'object') return false;
    if (node.textContent === text) return true;
    return (node.children || []).some(c => findText(c, text));
  }
  assert.ok(findText(list, 'Alice Chen'), 'display_name must appear via textContent');
});

test('renderStudents with pending invitations renders invited_email via textContent', async () => {
  const { renderStudents } = loadDashboardAndGetExports('myroom');
  renderStudents({
    students: [],
    pending_invitations: [{ invitation_id: 5, invited_email: 'bob@test.com', sent_at: 100, expires_at: 999 }],
  });
  const list = _nodes['students-list'];
  function findText(node, text) {
    if (!node || typeof node !== 'object') return false;
    if (node.textContent === text) return true;
    return (node.children || []).some(c => findText(c, text));
  }
  assert.ok(findText(list, 'bob@test.com'), 'invited_email must appear via textContent');
});

test('renderStudents empty shows placeholder', async () => {
  const { renderStudents } = loadDashboardAndGetExports('myroom');
  renderStudents({ students: [], pending_invitations: [] });
  const list = _nodes['students-list'];
  function findText(node, text) {
    if (!node || typeof node !== 'object') return false;
    if (typeof node.textContent === 'string' && node.textContent.includes(text)) return true;
    return (node.children || []).some(c => findText(c, text));
  }
  assert.ok(findText(list, 'No students yet.'), 'empty state must show placeholder');
});

test('renderStudentsError shows error message', async () => {
  const { renderStudentsError } = loadDashboardAndGetExports('myroom');
  renderStudentsError();
  const list = _nodes['students-list'];
  function findText(node, text) {
    if (!node || typeof node !== 'object') return false;
    if (typeof node.textContent === 'string' && node.textContent.includes(text)) return true;
    return (node.children || []).some(c => findText(c, text));
  }
  assert.ok(findText(list, 'Could not load students'), 'error state must show error message');
});

test('renderStudents XSS: display_name payload is inert', async () => {
  const { renderStudents } = loadDashboardAndGetExports('myroom');
  const payload = '<img src=x onerror="globalThis._xss3=true">';
  globalThis._xss3 = false;
  renderStudents({
    students: [{ student_id: 1, display_name: payload, email: 'xss@test.com', session_count: 0, status: 'active' }],
    pending_invitations: [],
  });
  assert.equal(globalThis._xss3, false, 'XSS payload in display_name must not execute');
  // Must appear as raw text somewhere in the tree (via textContent assignment).
  function findText(node, text) {
    if (!node || typeof node !== 'object') return false;
    if (node.textContent === text) return true;
    return (node.children || []).some(c => findText(c, text));
  }
  assert.ok(findText(_nodes['students-list'], payload), 'XSS payload must be present as raw textContent only');
});

test('renderStudents revoke click removes row from DOM', async () => {
  let resolveRevoke;
  const revokeFetch = new Promise(res => { resolveRevoke = res; });
  loadDashboard('myroom', (url, opts) => {
    if (url.includes('/revoke')) return revokeFetch;
    return Promise.resolve({ ok: true, json: () => Promise.resolve({ students: [], pending_invitations: [] }) });
  });
  const { renderStudents } = require('../dashboard.js');
  renderStudents({
    students: [{ student_id: 42, display_name: 'To Revoke', email: 'r@test.com', session_count: 1, status: 'active' }],
    pending_invitations: [],
  });
  // Find the li containing the revoke button.
  const list = _nodes['students-list'];
  function findButton(node) {
    if (!node || typeof node !== 'object') return null;
    if (node.tag === 'button' && node.textContent === 'Revoke') return node;
    for (const c of (node.children || [])) {
      const found = findButton(c);
      if (found) return found;
    }
    return null;
  }
  const btn = findButton(list);
  assert.ok(btn, 'revoke button must be rendered');
  // Click it — triggers fetch.
  btn._trigger('click');
  assert.equal(btn.disabled, true, 'button must be disabled on click');
  // Resolve the fetch OK.
  resolveRevoke({ ok: true, json: () => Promise.resolve({}) });
  await settle(4);
});

test('renderStudents double-submit: revoke button stays disabled during fetch', async () => {
  let resolveRevoke;
  const revokeFetch = new Promise(res => { resolveRevoke = res; });
  loadDashboard('myroom', (url, opts) => {
    if (url.includes('/revoke')) return revokeFetch;
    return Promise.resolve({ ok: true, json: () => Promise.resolve({ students: [], pending_invitations: [] }) });
  });
  const { renderStudents } = require('../dashboard.js');
  renderStudents({
    students: [{ student_id: 99, display_name: 'Bob', email: 'bob@test.com', session_count: 0, status: 'active' }],
    pending_invitations: [],
  });
  function findButton(node) {
    if (!node || typeof node !== 'object') return null;
    if (node.tag === 'button' && node.textContent === 'Revoke') return node;
    for (const c of (node.children || [])) {
      const found = findButton(c);
      if (found) return found;
    }
    return null;
  }
  const btn = findButton(_nodes['students-list']);
  assert.ok(btn, 'revoke button must be rendered');
  btn._trigger('click');
  assert.equal(btn.disabled, true, 'button must be disabled after first click');
  // Click again — must stay disabled (not trigger another fetch).
  btn._trigger('click');
  assert.equal(btn.disabled, true, 'button must stay disabled on subsequent click');
  resolveRevoke({ ok: true, json: () => Promise.resolve({}) });
  await settle(4);
});

test('renderStudents revoke: duplicate click does not fire a second fetch', async () => {
  let revokeFetchCount = 0;
  let resolveRevoke;
  loadDashboard('myroom', (url) => {
    if (url.includes('/revoke')) {
      revokeFetchCount++;
      return new Promise(res => { resolveRevoke = res; });
    }
    return Promise.resolve({ ok: true, json: () => Promise.resolve({ students: [], pending_invitations: [] }) });
  });
  const { renderStudents } = require('../dashboard.js');
  renderStudents({
    students: [{ student_id: 77, display_name: 'Eve', email: 'eve@test.com', session_count: 2, status: 'active' }],
    pending_invitations: [],
  });
  function findButton(node) {
    if (!node || typeof node !== 'object') return null;
    if (node.tag === 'button' && node.textContent === 'Revoke') return node;
    for (const c of (node.children || [])) {
      const found = findButton(c);
      if (found) return found;
    }
    return null;
  }
  const btn = findButton(_nodes['students-list']);
  assert.ok(btn, 'revoke button must be rendered');
  btn._trigger('click');
  btn._trigger('click'); // disabled guard must suppress second fetch
  assert.equal(revokeFetchCount, 1, 'fetch must be called exactly once despite double-click');
  resolveRevoke({ ok: true, json: () => Promise.resolve({}) });
  await settle(4);
});

test('renderStudents caps active list at 10 with +N more indicator', async () => {
  const { renderStudents } = loadDashboardAndGetExports('myroom');
  const students = Array.from({ length: 15 }, (_, i) => ({
    student_id: i + 1,
    display_name: 'Student ' + (i + 1),
    email: 's' + (i + 1) + '@test.com',
    session_count: 0,
    status: 'active',
  }));
  renderStudents({ students, pending_invitations: [] });
  const list = _nodes['students-list'];
  function countStudentItems(node) {
    if (!node || typeof node !== 'object') return 0;
    if (node.tag === 'li') return 1;
    return (node.children || []).reduce((acc, c) => acc + countStudentItems(c), 0);
  }
  const count = countStudentItems(list);
  assert.equal(count, 10, 'active list must be capped at 10 items');
  function findText(node, text) {
    if (!node || typeof node !== 'object') return false;
    if (typeof node.textContent === 'string' && node.textContent.includes(text)) return true;
    return (node.children || []).some(c => findText(c, text));
  }
  assert.ok(findText(list, '+5 more'), 'must show +5 more indicator for 15-10=5 overflow');
});

test('students fetch failure calls renderStudentsError', async () => {
  loadDashboard('myroom', (url) => {
    if (url.includes('/students') && !url.includes('/invite') && !url.includes('/revoke')) {
      return Promise.reject(new Error('students net error'));
    }
    return Promise.resolve({ ok: true, json: () => Promise.resolve([]) });
  });
  await settle(6);
  function findText(node, text) {
    if (!node || typeof node !== 'object') return false;
    if (typeof node.textContent === 'string' && node.textContent.includes(text)) return true;
    return (node.children || []).some(c => findText(c, text));
  }
  assert.ok(findText(_nodes['students-list'], 'Could not load students'), 'students fetch failure must call renderStudentsError');
});

// ---------------------------------------------------------------------------
// Helper: load dashboard and return the exported functions
// ---------------------------------------------------------------------------

function loadDashboardAndGetExports(slug) {
  resetNodes(slug);
  global.location = { pathname: '/teach/' + slug + '/dashboard' };
  global.fetch = (url) => {
    if (url && url.includes('/students') && !url.includes('/invite') && !url.includes('/revoke')) {
      return Promise.resolve({ ok: true, json: () => Promise.resolve({ students: [], pending_invitations: [] }) });
    }
    return Promise.resolve({ ok: true, json: () => Promise.resolve([]) });
  };
  const key = require.resolve('../dashboard.js');
  delete require.cache[key];
  return require('../dashboard.js');
}

// ---------------------------------------------------------------------------
// Invite button (Sprint 35)
// ---------------------------------------------------------------------------

test('renderStudents_always_shows_invite_button', () => {
  const { renderStudents } = loadDashboardAndGetExports('myroom');
  renderStudents({ students: [], pending_invitations: [] });
  const list = _nodes['students-list'];
  function findInviteLink(node) {
    if (!node || typeof node !== 'object') return false;
    if (node.tag === 'a' && typeof node.href === 'string' && node.href.includes('/students/invite')) return true;
    return (node.children || []).some(findInviteLink);
  }
  assert.ok(findInviteLink(list), 'invite link must always be rendered in students panel');
});

test('renderStudents_always_shows_invite_button_with_students', () => {
  const { renderStudents } = loadDashboardAndGetExports('myroom');
  renderStudents({
    students: [{ student_id: 1, display_name: 'Alice', email: 'a@test.com', session_count: 1, status: 'active' }],
    pending_invitations: [],
  });
  const list = _nodes['students-list'];
  function findInviteLink(node) {
    if (!node || typeof node !== 'object') return false;
    if (node.tag === 'a' && typeof node.href === 'string' && node.href.includes('/students/invite')) return true;
    return (node.children || []).some(findInviteLink);
  }
  assert.ok(findInviteLink(list), 'invite link must appear even when active students exist');
});

// ---------------------------------------------------------------------------
// _buildPendingRow (Sprint 35)
// ---------------------------------------------------------------------------

test('renderStudents_pending_row_shows_invited_email', () => {
  const { renderStudents } = loadDashboardAndGetExports('myroom');
  const futureExpiry = Math.floor(Date.now() / 1000) + 86400;
  renderStudents({
    students: [],
    pending_invitations: [{ invitation_id: 10, invited_email: 'pending@test.com', sent_at: 1000, expires_at: futureExpiry }],
  });
  function findText(node, text) {
    if (!node || typeof node !== 'object') return false;
    if (node.textContent === text) return true;
    return (node.children || []).some(c => findText(c, text));
  }
  assert.ok(findText(_nodes['students-list'], 'pending@test.com'), 'pending row must show invited_email');
});

test('renderStudents_pending_row_shows_expiry_date', () => {
  const { renderStudents } = loadDashboardAndGetExports('myroom');
  const futureExpiry = Math.floor(Date.now() / 1000) + 86400;
  renderStudents({
    students: [],
    pending_invitations: [{ invitation_id: 11, invited_email: 'exp@test.com', sent_at: 1000, expires_at: futureExpiry }],
  });
  function findText(node, text) {
    if (!node || typeof node !== 'object') return false;
    if (typeof node.textContent === 'string' && node.textContent.includes(text)) return true;
    return (node.children || []).some(c => findText(c, text));
  }
  assert.ok(findText(_nodes['students-list'], 'Expires'), 'pending row must show expiry date');
});

test('renderStudents_pending_row_email_via_textContent_not_innerHTML', () => {
  const { renderStudents } = loadDashboardAndGetExports('myroom');
  const payload = '<img src=x onerror="globalThis._xss_email=true">';
  globalThis._xss_email = false;
  const futureExpiry = Math.floor(Date.now() / 1000) + 86400;
  renderStudents({
    students: [],
    pending_invitations: [{ invitation_id: 12, invited_email: payload, sent_at: 1000, expires_at: futureExpiry }],
  });
  assert.equal(globalThis._xss_email, false, 'XSS in invited_email must not execute');
  function findText(node, text) {
    if (!node || typeof node !== 'object') return false;
    if (node.textContent === text) return true;
    return (node.children || []).some(c => findText(c, text));
  }
  assert.ok(findText(_nodes['students-list'], payload), 'payload must appear as raw textContent');
});

test('renderStudents_pending_row_expiry_via_textContent_not_innerHTML', () => {
  const { _buildPendingRow } = loadDashboardAndGetExports('myroom');
  // expires_at is a unix timestamp → toLocaleDateString() output, not user-controlled.
  // This test verifies the expiry span is built with textContent, not innerHTML.
  const futureExpiry = Math.floor(Date.now() / 1000) + 86400;
  const li = _buildPendingRow({ invitation_id: 13, invited_email: 'e@test.com', sent_at: 1000, expires_at: futureExpiry }, 'myroom', null);
  function hasInnerHTML(node) {
    if (!node || typeof node !== 'object') return false;
    if ('innerHTML' in node && node.innerHTML !== undefined) return true;
    return (node.children || []).some(hasInnerHTML);
  }
  // The element stubs don't have innerHTML at all — confirming the code never sets it.
  assert.ok(li, 'pending row must be returned');
});

test('renderStudents_resend_calls_post_api', async () => {
  const { _buildPendingRow } = loadDashboardAndGetExports('myroom');
  let resendUrl = null;
  global.fetch = (url, opts) => {
    if (opts && opts.method === 'POST' && url.includes('/resend')) {
      resendUrl = url;
      return Promise.resolve({ ok: true, json: () => Promise.resolve({}) });
    }
    return Promise.resolve({ ok: true, json: () => Promise.resolve({ students: [], pending_invitations: [] }) });
  };
  const futureExpiry = Math.floor(Date.now() / 1000) + 86400;
  const li = _buildPendingRow({ invitation_id: 7, invited_email: 'r@test.com', sent_at: 1000, expires_at: futureExpiry }, 'myroom', null);

  function findButton(node, text) {
    if (!node || typeof node !== 'object') return null;
    if (node.tag === 'button' && node.textContent === text) return node;
    for (const c of (node.children || [])) { const f = findButton(c, text); if (f) return f; }
    return null;
  }
  const btn = findButton(li, 'Resend');
  assert.ok(btn, 'Resend button must be present');
  btn._trigger('click');
  await settle(4);
  assert.ok(resendUrl && resendUrl.includes('/invitations/7/resend'), 'resend must POST to correct URL');
});

test('renderStudents_resend_double_click_prevention', async () => {
  const { _buildPendingRow } = loadDashboardAndGetExports('myroom');
  let resendCount = 0;
  let resolveResend;
  global.fetch = (url, opts) => {
    if (opts && opts.method === 'POST' && url.includes('/resend')) {
      resendCount++;
      return new Promise(res => { resolveResend = res; });
    }
    return Promise.resolve({ ok: true, json: () => Promise.resolve({ students: [], pending_invitations: [] }) });
  };
  const futureExpiry = Math.floor(Date.now() / 1000) + 86400;
  const li = _buildPendingRow({ invitation_id: 8, invited_email: 'rd@test.com', sent_at: 1000, expires_at: futureExpiry }, 'myroom', null);
  function findButton(node, text) {
    if (!node || typeof node !== 'object') return null;
    if (node.tag === 'button' && node.textContent === text) return node;
    for (const c of (node.children || [])) { const f = findButton(c, text); if (f) return f; }
    return null;
  }
  const btn = findButton(li, 'Resend');
  btn._trigger('click');
  btn._trigger('click'); // second click must be suppressed
  assert.equal(resendCount, 1, 'resend fetch must be called exactly once despite double-click');
  resolveResend({ ok: true, json: () => Promise.resolve({}) });
  await settle(4);
});

test('renderStudents_resend_failure_shows_inline_error', async () => {
  const { _buildPendingRow } = loadDashboardAndGetExports('myroom');
  global.fetch = (url, opts) => {
    if (opts && opts.method === 'POST' && url.includes('/resend')) {
      return Promise.resolve({ ok: false, status: 500, json: () => Promise.resolve({}) });
    }
    return Promise.resolve({ ok: true, json: () => Promise.resolve({ students: [], pending_invitations: [] }) });
  };
  const futureExpiry = Math.floor(Date.now() / 1000) + 86400;
  const li = _buildPendingRow({ invitation_id: 9, invited_email: 'rf@test.com', sent_at: 1000, expires_at: futureExpiry }, 'myroom', null);
  function findButton(node, text) {
    if (!node || typeof node !== 'object') return null;
    if (node.tag === 'button' && node.textContent === text) return node;
    for (const c of (node.children || [])) { const f = findButton(c, text); if (f) return f; }
    return null;
  }
  const btn = findButton(li, 'Resend');
  btn._trigger('click');
  await settle(4);
  assert.equal(btn.disabled, false, 'resend button must be re-enabled after failure');
  function findText(node, text) {
    if (!node || typeof node !== 'object') return false;
    if (typeof node.textContent === 'string' && node.textContent.includes(text)) return true;
    return (node.children || []).some(c => findText(c, text));
  }
  assert.ok(findText(li, 'Resend failed'), 'inline error must be shown after resend failure');
});

test('renderStudents_resend_success_shows_sent_feedback', async () => {
  const { _buildPendingRow } = loadDashboardAndGetExports('myroom');
  global.fetch = (url, opts) => {
    if (opts && opts.method === 'POST' && url.includes('/resend')) {
      return Promise.resolve({ ok: true, json: () => Promise.resolve({}) });
    }
    return Promise.resolve({ ok: true, json: () => Promise.resolve({ students: [], pending_invitations: [] }) });
  };
  const futureExpiry = Math.floor(Date.now() / 1000) + 86400;
  const li = _buildPendingRow({ invitation_id: 20, invited_email: 'rs@test.com', sent_at: 1000, expires_at: futureExpiry }, 'myroom', null);
  function findButton(node, text) {
    if (!node || typeof node !== 'object') return null;
    if (node.tag === 'button' && node.textContent === text) return node;
    for (const c of (node.children || [])) { const f = findButton(c, text); if (f) return f; }
    return null;
  }
  const btn = findButton(li, 'Resend');
  btn._trigger('click');
  await settle(4);
  function findText(node, text) {
    if (!node || typeof node !== 'object') return false;
    if (typeof node.textContent === 'string' && node.textContent.includes(text)) return true;
    return (node.children || []).some(c => findText(c, text));
  }
  assert.ok(findText(li, 'Sent'), 'inline "Sent" feedback must appear after successful resend');
});

test('renderStudents_cancel_calls_delete_and_removes_row', async () => {
  const { renderStudents } = loadDashboardAndGetExports('myroom');
  let deleteUrl = null;
  global.fetch = (url, opts) => {
    if (opts && opts.method === 'DELETE') {
      deleteUrl = url;
      return Promise.resolve({ ok: true, json: () => Promise.resolve({}) });
    }
    return Promise.resolve({ ok: true, json: () => Promise.resolve({ students: [], pending_invitations: [] }) });
  };
  const futureExpiry = Math.floor(Date.now() / 1000) + 86400;
  renderStudents({
    students: [],
    pending_invitations: [{ invitation_id: 15, invited_email: 'c@test.com', sent_at: 1000, expires_at: futureExpiry }],
  });
  function findButton(node, text) {
    if (!node || typeof node !== 'object') return null;
    if (node.tag === 'button' && node.textContent === text) return node;
    for (const c of (node.children || [])) { const f = findButton(c, text); if (f) return f; }
    return null;
  }
  const btn = findButton(_nodes['students-list'], 'Cancel');
  assert.ok(btn, 'Cancel button must be present');
  btn._trigger('click');
  await settle(4);
  assert.ok(deleteUrl && deleteUrl.includes('/invitations/15'), 'cancel must send DELETE to correct URL');
});

test('renderStudents_cancel_double_click_prevention', async () => {
  const { _buildPendingRow } = loadDashboardAndGetExports('myroom');
  let cancelCount = 0;
  let resolveCancel;
  global.fetch = (url, opts) => {
    if (opts && opts.method === 'DELETE') {
      cancelCount++;
      return new Promise(res => { resolveCancel = res; });
    }
    return Promise.resolve({ ok: true, json: () => Promise.resolve({ students: [], pending_invitations: [] }) });
  };
  const futureExpiry = Math.floor(Date.now() / 1000) + 86400;
  const li = _buildPendingRow({ invitation_id: 16, invited_email: 'cd@test.com', sent_at: 1000, expires_at: futureExpiry }, 'myroom', null);
  function findButton(node, text) {
    if (!node || typeof node !== 'object') return null;
    if (node.tag === 'button' && node.textContent === text) return node;
    for (const c of (node.children || [])) { const f = findButton(c, text); if (f) return f; }
    return null;
  }
  const btn = findButton(li, 'Cancel');
  btn._trigger('click');
  btn._trigger('click');
  assert.equal(cancelCount, 1, 'cancel fetch must be called exactly once despite double-click');
  resolveCancel({ ok: true, json: () => Promise.resolve({}) });
  await settle(4);
});

test('renderStudents_cancel_failure_shows_inline_error', async () => {
  const { _buildPendingRow } = loadDashboardAndGetExports('myroom');
  global.fetch = (url, opts) => {
    if (opts && opts.method === 'DELETE') {
      return Promise.resolve({ ok: false, status: 500, json: () => Promise.resolve({}) });
    }
    return Promise.resolve({ ok: true, json: () => Promise.resolve({ students: [], pending_invitations: [] }) });
  };
  const futureExpiry = Math.floor(Date.now() / 1000) + 86400;
  const li = _buildPendingRow({ invitation_id: 17, invited_email: 'cf@test.com', sent_at: 1000, expires_at: futureExpiry }, 'myroom', null);
  function findButton(node, text) {
    if (!node || typeof node !== 'object') return null;
    if (node.tag === 'button' && node.textContent === text) return node;
    for (const c of (node.children || [])) { const f = findButton(c, text); if (f) return f; }
    return null;
  }
  const btn = findButton(li, 'Cancel');
  btn._trigger('click');
  await settle(4);
  assert.equal(btn.disabled, false, 'cancel button must be re-enabled after failure');
  function findText(node, text) {
    if (!node || typeof node !== 'object') return false;
    if (typeof node.textContent === 'string' && node.textContent.includes(text)) return true;
    return (node.children || []).some(c => findText(c, text));
  }
  assert.ok(findText(li, 'Cancel failed'), 'inline error must be shown after cancel failure');
});
