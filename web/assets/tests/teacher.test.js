// File: web/assets/tests/teacher.test.js
// Purpose: Regression guards for teacher.js bot-API contract — window._sbSend
//          serialization, data-testid="admit-btn" presence, identity chips,
//          invite form, and display name in session/recording modal.
// Last updated: Sprint 32c (2026-05-22) -- add chip, invite form, remoteName tests

'use strict';

const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('fs');
const path = require('path');
const { Signalling } = require('../signalling.js');

const TEACHER_SRC = fs.readFileSync(path.join(__dirname, '../teacher.js'), 'utf8');

// ---------------------------------------------------------------------------
// Global stubs for teacher.js IIFE execution (needed for behavioral tests)
// ---------------------------------------------------------------------------

function makeTeacherEl(tag) {
  const attrs = {};
  const children = [];
  let textContent = '';
  let _hidden = false;
  let _disabled = false;
  const eventHandlers = {};
  return {
    tag: tag || 'div',
    get textContent() { return textContent; },
    set textContent(v) { textContent = String(v); },
    className: '',
    href: '',
    style: {},
    type: '',
    dataset: {},
    classList: { contains: () => false, add: () => {}, remove: () => {}, toggle: () => {} },
    get hidden() { return _hidden; },
    set hidden(v) { _hidden = !!v; },
    get disabled() { return _disabled; },
    set disabled(v) { _disabled = !!v; },
    get parentNode() { return this._parentNode || null; },
    children,
    appendChild(c) { if (c && typeof c === 'object') c._parentNode = this; children.push(c); return c; },
    append(...items) { items.forEach(i => {
      if (i && typeof i === 'object') { i._parentNode = this; children.push(i); }
      else children.push(i);
    }); },
    setAttribute(k, v) { attrs[k] = v; },
    getAttribute(k) { return attrs[k] !== undefined ? attrs[k] : null; },
    removeChild(child) { const idx = children.indexOf(child); if (idx !== -1) children.splice(idx, 1); },
    addEventListener(evt, fn) {
      if (!eventHandlers[evt]) eventHandlers[evt] = [];
      eventHandlers[evt].push(fn);
    },
    _trigger(evt, ...args) { (eventHandlers[evt] || []).forEach(fn => fn(...args)); },
  };
}

global.document = global.document || {
  createElement(tag) { return makeTeacherEl(tag); },
  getElementById() { return makeTeacherEl('div'); },
  querySelector() { return null; },
  documentElement: makeTeacherEl('html'),
  createTextNode(t) { return t; },
};

global.window = global.window || {};
global.window.signallingClient = {
  connectTeacher: () => Promise.resolve({
    admit() {}, reject() {}, rejectAndBlock() {}, sendRaw() {},
    hangup() {}, sendChat() {}, startRecording() {}, stopRecording() {},
    sendChattingMode() {}, sendLobbyMessage() {}, sendSetAcousticProfile() {},
  }),
};
global.window.sbDevicePicker = null;
global.window.sbPitchDisplay = null;
global.window.sbSelfCheck = null;
global.window.sbSessionPanels = null;
global.window.sbAccompanimentDrawer = null;
global.window.sbScoreView = null;
global.window.sbRecorder = null;
global.window.sbQuality = null;
global.window.sbVad = null;
global.window.sbSessionUI = null;
if (!global.navigator || !global.navigator.mediaDevices) {
  Object.defineProperty(global, 'navigator', {
    value: { mediaDevices: { getUserMedia: () => Promise.reject(new Error('no media')) } },
    configurable: true,
    writable: true,
  });
}

function loadTeacher(fetchImpl) {
  global.location = { pathname: '/teach/testroom/session', hostname: 'test-host' };
  global.fetch = fetchImpl || (() => Promise.resolve({ ok: true, json: () => Promise.resolve([]) }));
  const key = require.resolve('../teacher.js');
  delete require.cache[key];
  return require('../teacher.js');
}

function settle(n) {
  n = n || 4;
  let p = Promise.resolve();
  for (let i = 0; i < n; i++) p = p.then(() => new Promise(r => setImmediate(r)));
  return p;
}

// Regression: Signalling.send serializes objects to JSON (the mechanism _sbSend relies on).
test('Signalling.send serializes object to JSON string', () => {
  let sent;
  const sock = {
    readyState: 1,
    send(data) { sent = data; },
    addEventListener() {},
  };
  const sig = new Signalling(sock);
  sig.send({ type: 'accompaniment_play', asset_id: 1, variant_id: 2, position_ms: 0 });
  assert.equal(sent, '{"type":"accompaniment_play","asset_id":1,"variant_id":2,"position_ms":0}');
});

// Regression: _sbSend uses sendRaw (no double-encoding).
test('teacher.js exposes window._sbSend via sendRaw under localhost guard', () => {
  assert.ok(TEACHER_SRC.includes('_sbSend'), 'teacher.js must define window._sbSend');
  assert.ok(TEACHER_SRC.includes('sendRaw'), 'teacher.js _sbSend must delegate to sendRaw');
  assert.ok(
    TEACHER_SRC.includes("location.hostname === 'localhost'") ||
    TEACHER_SRC.includes('location.hostname === "localhost"'),
    'teacher.js must guard _sbSend with a localhost check'
  );
});

// Regression: admit button carries data-testid="admit-btn".
test('teacher.js sets data-testid="admit-btn" on the admit button', () => {
  assert.ok(
    TEACHER_SRC.includes('admit-btn'),
    'teacher.js must set data-testid="admit-btn" on the Admit button'
  );
  assert.ok(
    TEACHER_SRC.includes('setAttribute') && TEACHER_SRC.includes('admit-btn'),
    'teacher.js must use setAttribute to set admit-btn testid'
  );
});

// ---------------------------------------------------------------------------
// Sprint 32C: behavioral DOM tests for renderIdentityChip and renderInviteForm
// ---------------------------------------------------------------------------

// Load helpers once for the chip/form behavioral tests (default fetch, no custom mock needed).
const { renderIdentityChip: _chip, renderInviteForm: _inviteForm } = loadTeacher();

// Sprint 32C: known student — sb-chip--known class and display name in textContent.
test('renderIdentityChip: known student gets sb-chip--known class with display name', () => {
  const chip = _chip({ display_name: 'Alice', prior_session_count: 0 });
  assert.ok(chip.className.includes('sb-chip--known'), 'chip must have sb-chip--known class');
  assert.ok(chip.textContent.includes('Alice'), 'chip textContent must include display name');
});

// Sprint 32C: unknown student — sb-chip--guest class.
test('renderIdentityChip: unknown student gets sb-chip--guest class', () => {
  const chip = _chip({ display_name: null, prior_session_count: 0 });
  assert.ok(chip.className.includes('sb-chip--guest'), 'chip must have sb-chip--guest class');
});

// Sprint 32C: prior_session_count = 0 → no session text in chip label.
test('renderIdentityChip: prior_session_count = 0 → no session text', () => {
  const chip = _chip({ display_name: 'Bob', prior_session_count: 0 });
  assert.ok(!chip.textContent.includes('session'), 'session text must be absent when count is 0');
});

// Sprint 32C: prior_session_count = 3 → chip label includes count.
test('renderIdentityChip: prior_session_count = 3 → chip includes session count', () => {
  const chip = _chip({ display_name: 'Carol', prior_session_count: 3 });
  assert.ok(chip.textContent.includes('3 session'), 'chip label must include session count');
});

// Sprint 32C: invite form absent when student_account_id set.
test('renderInviteForm: returns null when student_account_id is set', () => {
  const form = _inviteForm({ email: 'test@test.com', student_account_id: 'abc123' }, 'testroom');
  assert.equal(form, null, 'form must be null when student_account_id is set');
});

// Sprint 32C: invite form renders and disables submit button on submit.
test('renderInviteForm: renders form and disables submit on submit', () => {
  const form = _inviteForm({ email: 'test@test.com', student_account_id: null }, 'testroom');
  assert.ok(form, 'form must be returned when student_account_id is null');
  function findBtn(node) {
    if (!node || typeof node !== 'object') return null;
    if (node.tag === 'button') return node;
    for (const c of (node.children || [])) { const f = findBtn(c); if (f) return f; }
    return null;
  }
  const btn = findBtn(form);
  assert.ok(btn, 'form must contain a submit button');
  assert.equal(btn.disabled, false, 'button starts enabled');
  global.fetch = () => new Promise(() => {}); // pending fetch — never resolves
  form._trigger('submit', { preventDefault() {} });
  assert.equal(btn.disabled, true, 'button must be disabled after submit');
});

// Sprint 32C: invite form error path — behavioral test: button re-enables, error shown.
test('invite form error path: button re-enables and error message shown', async () => {
  let rejectFetch;
  const { renderInviteForm } = loadTeacher((url) => {
    if (url && url.includes('/students/invite')) {
      return new Promise((_, rej) => { rejectFetch = rej; });
    }
    return Promise.resolve({ ok: true, json: () => Promise.resolve([]) });
  });
  const entry = { email: 'student@test.com', student_account_id: null };
  const form = renderInviteForm(entry, 'testroom');
  assert.ok(form, 'form must be returned when student_account_id is null');

  function findBtn(node) {
    if (!node || typeof node !== 'object') return null;
    if (node.tag === 'button') return node;
    for (const c of (node.children || [])) { const f = findBtn(c); if (f) return f; }
    return null;
  }
  const btn = findBtn(form);
  assert.ok(btn, 'submit button must be in form');
  assert.equal(btn.disabled, false, 'button starts enabled');

  form._trigger('submit', { preventDefault() {} });
  assert.equal(btn.disabled, true, 'button disabled immediately after submit');

  rejectFetch(new Error('network failure'));
  await settle(4);

  assert.equal(btn.disabled, false, 'button re-enabled after fetch error');
  function findText(node, text) {
    if (!node || typeof node !== 'object') return false;
    if (typeof node.textContent === 'string' && node.textContent.includes(text)) return true;
    return (node.children || []).some(c => findText(c, text));
  }
  assert.ok(findText(form, 'Could not send invitation'), 'error message must be shown after failure');
});

// Sprint 32C: remoteName uses displayName when available.
test('remoteName uses lastStudentDisplayName when available', () => {
  assert.ok(
    TEACHER_SRC.includes('lastStudentDisplayName || lastStudentEmail'),
    'teacher.js must use lastStudentDisplayName || lastStudentEmail for remoteName'
  );
});

// Sprint 32C: XSS guard — display_name must not be used with innerHTML.
test('XSS: no innerHTML assignment uses display_name', () => {
  // Find all innerHTML assignments and confirm none use display_name.
  const innerHtmlMatches = TEACHER_SRC.match(/\.innerHTML\s*=/g) || [];
  // None expected; if found, flag as a finding.
  assert.equal(
    innerHtmlMatches.length, 0,
    'teacher.js must not use innerHTML assignment at all (XSS risk): found ' + innerHtmlMatches.length + ' occurrence(s)'
  );
});
