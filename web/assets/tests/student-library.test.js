// File: web/assets/tests/student-library.test.js
// Purpose: Unit tests for student-library.js: upload flow, render helpers,
//          title rename, delete confirmation, shared/own list loading.
// Last updated: Sprint 36 (2026-05-22) -- initial implementation

'use strict';

const test = require('node:test');
const assert = require('node:assert/strict');

// Load module BEFORE setting up globalThis.document so init() is skipped on load.
const lib = require('../student-library.js');

// Set up document mock AFTER module load.
globalThis.document = {
  createElement: function () { return makeEl(); },
  getElementById: function () { return null; },
};

// ---------------------------------------------------------------------------
// DOM stub helpers
// ---------------------------------------------------------------------------

function makeEl() {
  var _hidden = true;
  var _text = '';
  var _cls = '';
  var _children = [];
  var _listeners = {};
  var el = {
    get hidden() { return _hidden; },
    set hidden(v) { _hidden = !!v; },
    get textContent() { return _text; },
    set textContent(v) { _text = String(v); },
    get className() { return _cls; },
    set className(v) { _cls = v; },
    get children() { return _children; },
    href: '',
    value: '',
    style: {},
    type: '',
    accept: '',
    id: '',
    addEventListener: function (ev, fn) {
      (_listeners[ev] = _listeners[ev] || []).push(fn);
    },
    removeEventListener: function (ev, fn) {
      if (!_listeners[ev]) return;
      _listeners[ev] = _listeners[ev].filter(function (f) { return f !== fn; });
    },
    appendChild: function (c) { _children.push(c); return c; },
    prepend: function (c) { _children.unshift(c); return c; },
    remove: function () { el._removed = true; },
    _fire: function (ev, arg) { (_listeners[ev] || []).forEach(function (f) { f(arg || {}); }); },
  };
  return el;
}

// ---------------------------------------------------------------------------
// MockXHR
// ---------------------------------------------------------------------------

function MockXHR() {
  var self = this;
  self._method = null;
  self._url = null;
  self._headers = {};
  self._body = null;
  self.status = 0;
  self.responseText = '';
  self._listeners = {};
  self.upload = {
    _listeners: {},
    addEventListener: function (ev, fn) {
      (self.upload._listeners[ev] = self.upload._listeners[ev] || []).push(fn);
    },
  };
  self.open = function (method, url) { self._method = method; self._url = url; };
  self.setRequestHeader = function (k, v) { self._headers[k] = v; };
  self.send = function (body) { self._body = body; };
  self.addEventListener = function (ev, fn) {
    (self._listeners[ev] = self._listeners[ev] || []).push(fn);
  };
  self._triggerLoad = function (status, responseText) {
    self.status = status;
    self.responseText = responseText || '';
    (self._listeners['load'] || []).forEach(function (f) { f({}); });
  };
  self._triggerError = function () {
    (self._listeners['error'] || []).forEach(function (f) { f({}); });
  };
  self._triggerProgress = function (loaded, total) {
    (self.upload._listeners['progress'] || []).forEach(function (f) {
      f({ loaded: loaded, total: total });
    });
  };
}

// ---------------------------------------------------------------------------
// Tree walker helper
// ---------------------------------------------------------------------------

function collectHrefs(node) {
  var links = [];
  (function walk(n) {
    if (n.href) links.push(n.href);
    (n.children || []).forEach(walk);
  }(node));
  return links;
}

function hasClass(node, cls) {
  var found = false;
  (function walk(n) {
    if (n.className && n.className.indexOf(cls) !== -1) found = true;
    (n.children || []).forEach(walk);
  }(node));
  return found;
}

// ---------------------------------------------------------------------------
// XSS invariant
// ---------------------------------------------------------------------------

test('test_student_library_xss_title', function () {
  var payload = '<script>alert(1)<\/script>';
  var createdTags = [];
  var origCreate = globalThis.document.createElement;
  globalThis.document.createElement = function (tag) {
    createdTags.push(tag.toLowerCase());
    return makeEl();
  };
  lib.renderOwnTrack({ id: 1, title: payload });
  globalThis.document.createElement = origCreate;

  assert.ok(createdTags.indexOf('script') === -1,
    'no <script> element must be created when title contains a script tag');
});

// ---------------------------------------------------------------------------
// Failure-path coverage
// ---------------------------------------------------------------------------

test('test_student_library_upload_wrong_mime', function () {
  var errorEl = makeEl(); errorEl.hidden = true;
  lib.handleUpload({ type: 'text/plain', size: 100, name: 'foo.txt' }, makeEl(), null, null, errorEl);
  assert.equal(errorEl.hidden, false, 'error must be shown for unsupported MIME type');
  assert.ok(
    errorEl.textContent.indexOf('WAV') !== -1 || errorEl.textContent.indexOf('MP3') !== -1,
    'error message must mention allowed formats'
  );
});

test('test_student_library_upload_oversized', function () {
  var errorEl = makeEl(); errorEl.hidden = true;
  lib.handleUpload(
    { type: 'audio/wav', size: lib.MAX_UPLOAD_BYTES + 1, name: 'big.wav' },
    makeEl(), null, null, errorEl
  );
  assert.equal(errorEl.hidden, false, 'error must be shown for oversized file');
  assert.ok(errorEl.textContent.indexOf('100 MB') !== -1, 'error must mention max size');
});

test('test_student_library_upload_server_400', function () {
  var mockXhr = null;
  globalThis.XMLHttpRequest = function () { mockXhr = new MockXHR(); return mockXhr; };
  var errorEl = makeEl(); errorEl.hidden = true;
  lib.handleUpload({ type: 'audio/wav', size: 1000, name: 'track.wav' }, makeEl(), null, null, errorEl);
  mockXhr._triggerLoad(400, '');
  assert.equal(errorEl.hidden, false, 'error must be shown on server 400');
  assert.equal(errorEl.textContent, 'Upload failed.');
  delete globalThis.XMLHttpRequest;
});

test('test_student_library_delete_cancel', function () {
  var fetchCalled = false;
  globalThis.fetch = function () { fetchCalled = true; return Promise.resolve({ ok: true }); };
  globalThis.confirm = function () { return false; };
  var li = lib.renderOwnTrack({ id: 5, title: 'My Track' });
  li.children[li.children.length - 1]._fire('click');
  assert.equal(fetchCalled, false, 'fetch must not be called when user cancels delete');
  delete globalThis.fetch;
  delete globalThis.confirm;
});

test('test_student_library_upload_progress_bar', function () {
  var mockXhr = null;
  globalThis.XMLHttpRequest = function () { mockXhr = new MockXHR(); return mockXhr; };
  var progressEl = makeEl(); progressEl.value = 0; progressEl.style = {};
  lib.handleUpload({ type: 'audio/wav', size: 1000, name: 'track.wav' }, makeEl(), null, progressEl, makeEl());
  mockXhr._triggerProgress(50, 100);
  assert.equal(progressEl.value, 50, 'progress bar value must reflect upload percentage');
  delete globalThis.XMLHttpRequest;
});

test('test_student_library_upload_network_error', function () {
  var mockXhr = null;
  globalThis.XMLHttpRequest = function () { mockXhr = new MockXHR(); return mockXhr; };
  var errorEl = makeEl(); errorEl.hidden = true;
  lib.handleUpload({ type: 'audio/wav', size: 1000, name: 'track.wav' }, makeEl(), null, null, errorEl);
  mockXhr._triggerError();
  assert.equal(errorEl.hidden, false, 'error must be shown on XHR network error');
  assert.equal(errorEl.textContent, 'Network error during upload.');
  delete globalThis.XMLHttpRequest;
});

// ---------------------------------------------------------------------------
// Happy-path coverage
// ---------------------------------------------------------------------------

test('test_student_library_upload_success', function () {
  var mockXhr = null;
  globalThis.XMLHttpRequest = function () { mockXhr = new MockXHR(); return mockXhr; };
  var prependCount = 0;
  var listEl = makeEl(); listEl.prepend = function () { prependCount++; };
  var errorEl = makeEl(); errorEl.hidden = false;
  var dropZone = makeEl(); dropZone.value = 'old';
  lib.handleUpload({ type: 'audio/wav', size: 1000, name: 'track.wav' }, listEl, dropZone, null, errorEl);
  mockXhr._triggerLoad(201, JSON.stringify({ id: 7, title: 'track' }));
  assert.equal(prependCount, 1, 'new track li must be prepended on 201');
  assert.equal(errorEl.hidden, true, 'error must be hidden after successful upload');
  assert.equal(dropZone.value, '', 'drop zone must be cleared after upload');
  delete globalThis.XMLHttpRequest;
});

test('test_student_library_delete_confirmed', async function () {
  var fetchedUrl = null;
  globalThis.fetch = function (url) {
    fetchedUrl = url;
    return Promise.resolve({ ok: true, status: 204 });
  };
  globalThis.confirm = function () { return true; };
  var li = lib.renderOwnTrack({ id: 42, title: 'My Track' });
  li.children[li.children.length - 1]._fire('click');
  await new Promise(function (r) { setTimeout(r, 20); });
  assert.ok(fetchedUrl && fetchedUrl.indexOf('42') !== -1, 'DELETE request must target asset id');
  assert.equal(li._removed, true, 'li must be removed after confirmed delete');
  delete globalThis.fetch;
  delete globalThis.confirm;
});

test('test_student_library_title_rename_success', async function () {
  globalThis.fetch = function () { return Promise.resolve({ ok: true, status: 204 }); };
  var titleEl = makeEl(); titleEl.textContent = 'Old Title'; titleEl.hidden = false;
  var li = makeEl();
  lib.startTitleRename(titleEl, 10, li);
  var input = li.children[li.children.length - 1];
  input.value = 'New Title';
  input._fire('blur');
  await new Promise(function (r) { setTimeout(r, 20); });
  assert.equal(titleEl.textContent, 'New Title', 'title must update after successful PATCH');
  delete globalThis.fetch;
});

test('test_student_library_title_rename_escape', function () {
  var fetchCalled = false;
  globalThis.fetch = function () { fetchCalled = true; return Promise.resolve({ ok: true }); };
  var titleEl = makeEl(); titleEl.textContent = 'Original'; titleEl.hidden = false;
  var li = makeEl();
  lib.startTitleRename(titleEl, 11, li);
  var input = li.children[li.children.length - 1];
  input.value = 'Changed';
  input._fire('keydown', { key: 'Escape' });
  assert.equal(fetchCalled, false, 'fetch must not be called on Escape');
  assert.equal(titleEl.textContent, 'Original', 'title must be restored on Escape');
  assert.equal(titleEl.hidden, false, 'title span must be visible after Escape');
  delete globalThis.fetch;
});

test('test_student_library_title_rename_enter', async function () {
  var fetchedBody = null;
  globalThis.fetch = function (url, opts) {
    fetchedBody = JSON.parse(opts.body);
    return Promise.resolve({ ok: true, status: 204 });
  };
  var titleEl = makeEl(); titleEl.textContent = 'Old'; titleEl.hidden = false;
  var li = makeEl();
  lib.startTitleRename(titleEl, 12, li);
  var input = li.children[li.children.length - 1];
  input.value = 'Pressed Enter';
  input._fire('keydown', { key: 'Enter' });
  await new Promise(function (r) { setTimeout(r, 20); });
  assert.ok(fetchedBody !== null, 'PATCH fetch must be called on Enter');
  assert.equal(fetchedBody.title, 'Pressed Enter');
  delete globalThis.fetch;
});

test('test_student_library_title_rename_server_error', async function () {
  globalThis.fetch = function () { return Promise.resolve({ ok: false, status: 500 }); };
  var errEl = makeEl(); errEl.hidden = true;
  globalThis.document.getElementById = function (id) { return id === 'sb-error' ? errEl : null; };
  var titleEl = makeEl(); titleEl.textContent = 'Before'; titleEl.hidden = false;
  var li = makeEl();
  lib.startTitleRename(titleEl, 13, li);
  var input = li.children[li.children.length - 1];
  input.value = 'Attempt';
  input._fire('blur');
  await new Promise(function (r) { setTimeout(r, 20); });
  assert.equal(titleEl.textContent, 'Before', 'title must revert on server error');
  assert.equal(errEl.hidden, false, 'error element must be shown on rename failure');
  globalThis.document.getElementById = function () { return null; };
  delete globalThis.fetch;
});

test('test_student_library_shared_score_badge_shown', function () {
  var li = lib.renderSharedItem({
    accompaniment_id: '3', title: 'Sonata', teacher_email: 't@test.com', has_score: true,
  });
  assert.equal(hasClass(li, 'sb-score-badge'), true, 'score badge must be present when has_score is true');
});

test('test_student_library_shared_score_badge_absent', function () {
  var li = lib.renderSharedItem({
    accompaniment_id: '4', title: 'Etude', teacher_email: 't@test.com', has_score: false,
  });
  assert.equal(hasClass(li, 'sb-score-badge'), false, 'score badge must be absent when has_score is false');
});

test('test_student_library_shared_empty_state', async function () {
  globalThis.fetch = function () {
    return Promise.resolve({ json: function () { return Promise.resolve({ shared: [] }); } });
  };
  var listEl = makeEl(); var emptyEl = makeEl(); emptyEl.hidden = true;
  lib.loadShared(listEl, emptyEl);
  await new Promise(function (r) { setTimeout(r, 20); });
  assert.equal(emptyEl.hidden, false, 'empty state must be shown when shared list is empty');
  delete globalThis.fetch;
});

test('test_student_library_own_empty_state', async function () {
  globalThis.fetch = function () {
    return Promise.resolve({ json: function () { return Promise.resolve({ assets: [] }); } });
  };
  var listEl = makeEl(); var emptyEl = makeEl(); emptyEl.hidden = true;
  lib.loadOwn(listEl, emptyEl);
  await new Promise(function (r) { setTimeout(r, 20); });
  assert.equal(emptyEl.hidden, false, 'empty state must be shown when own list is empty');
  delete globalThis.fetch;
});

// ---------------------------------------------------------------------------
// Practice link and invalid ID guard
// ---------------------------------------------------------------------------

test('test_student_library_practice_link_shared', function () {
  var li = lib.renderSharedItem({
    accompaniment_id: '7', title: 'Aria', teacher_email: 't@test.com', has_score: false,
  });
  var links = collectHrefs(li);
  assert.ok(
    links.some(function (h) { return h === '/student/practice?shared=7'; }),
    'shared item must include practice link with correct accompaniment_id'
  );
});

test('test_student_library_practice_link_own', function () {
  var li = lib.renderOwnTrack({ id: 99, title: 'My Song' });
  var links = collectHrefs(li);
  assert.ok(
    links.some(function (h) { return h === '/student/practice?own=99'; }),
    'own track must include practice link with correct track id'
  );
});

test('test_student_library_practice_link_invalid_id', function () {
  var li1 = lib.renderSharedItem({
    accompaniment_id: 'not-a-number', title: 'Bad', teacher_email: 't@test.com', has_score: false,
  });
  assert.equal(collectHrefs(li1).length, 0, 'no link for non-numeric accompaniment_id');

  // parseInt('7abc', 10) === 7 (lenient) — Number('7abc') === NaN (strict).
  // Guard must use the strict form so partial-numeric strings are rejected.
  var li2 = lib.renderSharedItem({
    accompaniment_id: '7abc', title: 'Bad2', teacher_email: 't@test.com', has_score: false,
  });
  assert.equal(collectHrefs(li2).length, 0, 'no link for partial-numeric accompaniment_id like "7abc"');
});
