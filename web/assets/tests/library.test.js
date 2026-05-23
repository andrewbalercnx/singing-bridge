// File: web/assets/tests/library.test.js
// Purpose: Unit tests for library.js helpers: upload flow, OMR multi-step,
//          synthesis modal (openSynthModal, submit, failure paths), synthesise validation,
//          delete confirmation, 503 banner, rasterise, expandAsset, loadAssets,
//          MIDI recording (encodeVlq, serializeMidi, handleMidiMessage, initMidiRecording,
//          stopMidiCapture), share modal (openShareModal, saveShareModal, initShareModal).
// Last updated: Sprint 36 (2026-05-22) -- share modal tests added

'use strict';

const test = require('node:test');
const assert = require('node:assert/strict');

// Stub document so library.js init() is skipped (no global document).
// The UMD module checks `typeof document !== 'undefined'`; leaving it
// undefined skips init() and gives us clean helper exports.
const lib = require('../library.js');

// Set up document mock AFTER module load so init() is skipped.
// Functions that construct DOM elements (renderSummary, renderVariantRow, etc.)
// need createElement; this returns makeEl() stubs which support the full
// set of DOM-like operations the tests exercise.
// getElementById returns null by default (no DOM); individual tests override via
// globalThis.document.getElementById = function(id) { return elMap[id] || null; }.
globalThis.document = {
  createElement: function(tag) {
    var el = makeEl();
    if (tag === 'dialog') {
      el.showModal = function() { el.open = true; el.hidden = false; };
      el.close = function() { el.open = false; el.hidden = true; };
    }
    return el;
  },
  getElementById: function() { return null; },
  querySelector: function() { return null; },
  querySelectorAll: function() { return []; },
  createTextNode: function(text) { return { textContent: String(text), children: [] }; },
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
  var _attrs = {};
  var el = {
    get hidden() { return _hidden; },
    set hidden(v) { _hidden = !!v; },
    get textContent() { return _text; },
    set textContent(v) { _text = String(v); },
    get className() { return _cls; },
    set className(v) { _cls = v; },
    get children() { return _children; },
    disabled: false,
    maxLength: Infinity,
    value: '',
    checked: false,
    type: '',
    min: '',
    max: '',
    setAttribute: function(k, v) { _attrs[k] = String(v); },
    getAttribute: function(k) { return _attrs[k] != null ? _attrs[k] : null; },
    removeAttribute: function(k) { delete _attrs[k]; },
    addEventListener: function(ev, fn) { (_listeners[ev] = _listeners[ev] || []).push(fn); },
    appendChild: function(c) { _children.push(c); return c; },
    prepend: function(c) { _children.unshift(c); return c; },
    replaceChildren: function() { _children = []; },
    querySelectorAll: function() { return []; },
    querySelector: function() { return null; },
    remove: function() { el._removed = true; },
    closest: function() { return null; },
    classList: {
      _cls: '',
      add: function(c) {},
      remove: function(c) {},
    },
    _fire: function(ev, arg) { (_listeners[ev] || []).forEach(function(f) { f(arg || {}); }); },
    _attrs: _attrs,
  };
  return el;
}

function makeBannerEl() {
  var el = makeEl();
  el.hidden = true;
  return el;
}

function fetchStub(status, body) {
  return function() {
    return Promise.resolve({
      ok: status >= 200 && status < 300,
      status: status,
      json: function() { return Promise.resolve(body); },
    });
  };
}

// Returns a stub that replays each { status, body } entry in order;
// repeats the last entry once exhausted.
function fetchSequence() {
  var entries = Array.prototype.slice.call(arguments);
  var calls = 0;
  return function() {
    var entry = entries[Math.min(calls, entries.length - 1)];
    calls++;
    return Promise.resolve({
      ok: entry.status >= 200 && entry.status < 300,
      status: entry.status,
      json: function() { return Promise.resolve(entry.body); },
    });
  };
}

function fetchReject(msg) {
  return function() { return Promise.reject(new Error(msg)); };
}

// ---------------------------------------------------------------------------
// Upload tests
// ---------------------------------------------------------------------------

test('upload_sets_x_title_header', async function () {
  var captured;
  globalThis.fetch = function(url, opts) {
    captured = opts;
    return Promise.resolve({ ok: true, status: 201, json: function() { return Promise.resolve({ id: 1, title: 'T', kind: 'pdf' }); } });
  };
  var file = { type: 'application/pdf' };
  var progressEl = makeEl(); progressEl.hidden = true;
  var errorEl = makeEl(); errorEl.hidden = true;
  var uploadBtn = makeEl();
  var listEl = makeEl(); listEl.replaceChildren = function() {};
  var emptyEl = makeEl();
  var assetsErrorEl = makeEl();
  var bannerEl = makeBannerEl();
  var loadCalled = false;
  await new Promise(function(resolve) {
    lib.startUpload({
      files: [file], title: 'Test Title', uploadBtn: uploadBtn,
      progressEl: progressEl, errorEl: errorEl,
      BASE: '/teach/r/library/assets',
      loadAssets: function() { loadCalled = true; resolve(); },
      listEl: listEl, emptyEl: emptyEl, assetsErrorEl: assetsErrorEl, bannerEl: bannerEl,
    });
  });
  assert.equal(captured.headers['X-Title'], 'Test Title');
  delete globalThis.fetch;
});

test('upload_sends_raw_file_body', async function () {
  var capturedBody;
  globalThis.fetch = function(url, opts) {
    capturedBody = opts.body;
    return Promise.resolve({ ok: true, status: 201, json: function() { return Promise.resolve({ id: 1, title: 'T', kind: 'pdf' }); } });
  };
  var file = { type: 'application/pdf', _isFile: true };
  var progressEl = makeEl(); progressEl.hidden = true;
  var errorEl = makeEl(); errorEl.hidden = true;
  var uploadBtn = makeEl();
  var bannerEl = makeBannerEl();
  await new Promise(function(resolve) {
    lib.startUpload({
      files: [file], title: 'T', uploadBtn: uploadBtn,
      progressEl: progressEl, errorEl: errorEl,
      BASE: '/base',
      loadAssets: function() { resolve(); },
      listEl: makeEl(), emptyEl: makeEl(), assetsErrorEl: makeEl(), bannerEl: bannerEl,
    });
  });
  assert.equal(capturedBody, file);
  delete globalThis.fetch;
});

test('upload_shows_progress_during_fetch', async function () {
  var progressEl = makeEl(); progressEl.hidden = true;
  var progressDuringFetch = null;
  globalThis.fetch = function() {
    progressDuringFetch = progressEl.hidden;
    return Promise.resolve({ ok: true, status: 201, json: function() { return Promise.resolve({ id: 1, title: 'T', kind: 'pdf' }); } });
  };
  var errorEl = makeEl(); errorEl.hidden = true;
  var uploadBtn = makeEl();
  await new Promise(function(resolve) {
    lib.startUpload({
      files: [{ type: '' }], title: 'T', uploadBtn: uploadBtn,
      progressEl: progressEl, errorEl: errorEl,
      BASE: '/base',
      loadAssets: function() { resolve(); },
      listEl: makeEl(), emptyEl: makeEl(), assetsErrorEl: makeEl(), bannerEl: makeBannerEl(),
    });
  });
  assert.equal(progressDuringFetch, false);
  delete globalThis.fetch;
});

test('upload_hides_progress_after_success', async function () {
  globalThis.fetch = fetchStub(201, { id: 1, title: 'T', kind: 'pdf' });
  var progressEl = makeEl(); progressEl.hidden = true;
  var errorEl = makeEl(); errorEl.hidden = true;
  var uploadBtn = makeEl();
  await new Promise(function(resolve) {
    lib.startUpload({
      files: [{ type: '' }], title: 'T', uploadBtn: uploadBtn,
      progressEl: progressEl, errorEl: errorEl,
      BASE: '/base',
      loadAssets: function() { resolve(); },
      listEl: makeEl(), emptyEl: makeEl(), assetsErrorEl: makeEl(), bannerEl: makeBannerEl(),
    });
  });
  assert.equal(progressEl.hidden, true);
  delete globalThis.fetch;
});

test('upload_clears_title_on_success', async function () {
  globalThis.fetch = fetchStub(201, { id: 1, title: 'T', kind: 'pdf' });
  var progressEl = makeEl(); progressEl.hidden = true;
  var errorEl = makeEl(); errorEl.hidden = true;
  var uploadBtn = makeEl();
  var titleCleared = false;
  await new Promise(function(resolve) {
    lib.startUpload({
      files: [{ type: '' }], title: 'T', uploadBtn: uploadBtn,
      progressEl: progressEl, errorEl: errorEl,
      BASE: '/base',
      loadAssets: function() { resolve(); },
      listEl: makeEl(), emptyEl: makeEl(), assetsErrorEl: makeEl(), bannerEl: makeBannerEl(),
      clearTitle: function() { titleCleared = true; },
    });
  });
  assert.equal(titleCleared, true);
  delete globalThis.fetch;
});

test('upload_reloads_asset_list_on_success', async function () {
  globalThis.fetch = fetchStub(201, { id: 1, title: 'T', kind: 'pdf' });
  var progressEl = makeEl(); progressEl.hidden = true;
  var errorEl = makeEl(); errorEl.hidden = true;
  var uploadBtn = makeEl();
  var loadCalled = 0;
  await new Promise(function(resolve) {
    lib.startUpload({
      files: [{ type: '' }], title: 'T', uploadBtn: uploadBtn,
      progressEl: progressEl, errorEl: errorEl,
      BASE: '/base',
      loadAssets: function() { loadCalled++; resolve(); },
      listEl: makeEl(), emptyEl: makeEl(), assetsErrorEl: makeEl(), bannerEl: makeBannerEl(),
    });
  });
  assert.equal(loadCalled, 1);
  delete globalThis.fetch;
});

test('upload_shows_error_message_on_422', async function () {
  globalThis.fetch = fetchStub(422, { code: 'bad_file', message: 'bad file type' });
  var progressEl = makeEl(); progressEl.hidden = true;
  var errorEl = makeEl(); errorEl.hidden = true;
  var uploadBtn = makeEl();
  await new Promise(function(resolve) {
    lib.startUpload({
      files: [{ type: '' }], title: 'T', uploadBtn: uploadBtn,
      progressEl: progressEl, errorEl: errorEl,
      BASE: '/base',
      loadAssets: function() {},
      listEl: makeEl(), emptyEl: makeEl(), assetsErrorEl: makeEl(), bannerEl: makeBannerEl(),
      _onDone: resolve,
    });
    setTimeout(resolve, 50);
  });
  assert.equal(errorEl.hidden, false);
  assert.equal(errorEl.textContent, 'bad file type');
  delete globalThis.fetch;
});

test('upload_does_not_show_banner_on_503', async function () {
  globalThis.fetch = fetchStub(503, { code: 'sidecar_unavailable', message: 'unavailable' });
  var progressEl = makeEl(); progressEl.hidden = true;
  var errorEl = makeEl(); errorEl.hidden = true;
  var uploadBtn = makeEl();
  var bannerEl = makeBannerEl();
  await new Promise(function(resolve) {
    lib.startUpload({
      files: [{ type: '' }], title: 'T', uploadBtn: uploadBtn,
      progressEl: progressEl, errorEl: errorEl,
      BASE: '/base',
      loadAssets: function() {},
      listEl: makeEl(), emptyEl: makeEl(), assetsErrorEl: makeEl(), bannerEl: bannerEl,
    });
    setTimeout(resolve, 50);
  });
  assert.equal(bannerEl.hidden, true);
  delete globalThis.fetch;
});

test('upload_accepts_255_byte_title', async function () {
  var fetchCalled = false;
  globalThis.fetch = function() {
    fetchCalled = true;
    return Promise.resolve({ ok: true, status: 201, json: function() { return Promise.resolve({ id: 1, title: 'T', kind: 'pdf' }); } });
  };
  var title255 = 'a'.repeat(255);
  var progressEl = makeEl(); progressEl.hidden = true;
  var errorEl = makeEl(); errorEl.hidden = true;
  var uploadBtn = makeEl();
  await new Promise(function(resolve) {
    lib.startUpload({
      files: [{ type: '' }], title: title255, uploadBtn: uploadBtn,
      progressEl: progressEl, errorEl: errorEl,
      BASE: '/base',
      loadAssets: function() { resolve(); },
      listEl: makeEl(), emptyEl: makeEl(), assetsErrorEl: makeEl(), bannerEl: makeBannerEl(),
    });
  });
  assert.equal(fetchCalled, true);
  delete globalThis.fetch;
});

test('upload_rejects_256_byte_title', async function () {
  var fetchCalled = false;
  globalThis.fetch = function() { fetchCalled = true; return Promise.resolve({}); };
  var title256 = 'a'.repeat(256);
  var progressEl = makeEl(); progressEl.hidden = true;
  var errorEl = makeEl(); errorEl.hidden = true;
  var uploadBtn = makeEl();
  lib.startUpload({
    files: [{ type: '' }], title: title256, uploadBtn: uploadBtn,
    progressEl: progressEl, errorEl: errorEl,
    BASE: '/base',
    loadAssets: function() {},
    listEl: makeEl(), emptyEl: makeEl(), assetsErrorEl: makeEl(), bannerEl: makeBannerEl(),
  });
  assert.equal(fetchCalled, false);
  assert.equal(errorEl.hidden, false);
  delete globalThis.fetch;
});

test('upload_rejects_multibyte_overflow', async function () {
  var fetchCalled = false;
  globalThis.fetch = function() { fetchCalled = true; return Promise.resolve({}); };
  // 86 × U+2764 (❤, 3 bytes each) = 258 bytes
  var title = '\u2764'.repeat(86);
  var progressEl = makeEl(); progressEl.hidden = true;
  var errorEl = makeEl(); errorEl.hidden = true;
  var uploadBtn = makeEl();
  lib.startUpload({
    files: [{ type: '' }], title: title, uploadBtn: uploadBtn,
    progressEl: progressEl, errorEl: errorEl,
    BASE: '/base',
    loadAssets: function() {},
    listEl: makeEl(), emptyEl: makeEl(), assetsErrorEl: makeEl(), bannerEl: makeBannerEl(),
  });
  assert.equal(fetchCalled, false);
  assert.equal(errorEl.hidden, false);
  delete globalThis.fetch;
});

test('upload_rejects_null_file', async function () {
  var fetchCalled = false;
  globalThis.fetch = function() { fetchCalled = true; return Promise.resolve({}); };
  var progressEl = makeEl(); progressEl.hidden = true;
  var errorEl = makeEl(); errorEl.hidden = true;
  var uploadBtn = makeEl();
  lib.startUpload({
    file: null, title: 'T', uploadBtn: uploadBtn,
    progressEl: progressEl, errorEl: errorEl,
    BASE: '/base',
    loadAssets: function() {},
    listEl: makeEl(), emptyEl: makeEl(), assetsErrorEl: makeEl(), bannerEl: makeBannerEl(),
  });
  assert.equal(fetchCalled, false);
  assert.equal(errorEl.hidden, false);
  delete globalThis.fetch;
});

test('upload_rejects_whitespace_only_title', async function () {
  var fetchCalled = false;
  globalThis.fetch = function() { fetchCalled = true; return Promise.resolve({}); };
  var progressEl = makeEl(); progressEl.hidden = true;
  var errorEl = makeEl(); errorEl.hidden = true;
  var uploadBtn = makeEl();
  lib.startUpload({
    files: [{ type: '' }], title: '   ', uploadBtn: uploadBtn,
    progressEl: progressEl, errorEl: errorEl,
    BASE: '/base',
    loadAssets: function() {},
    listEl: makeEl(), emptyEl: makeEl(), assetsErrorEl: makeEl(), bannerEl: makeBannerEl(),
  });
  assert.equal(fetchCalled, false);
  assert.equal(errorEl.hidden, false);
  delete globalThis.fetch;
});

// ---------------------------------------------------------------------------
// renderSummary tests
// ---------------------------------------------------------------------------

test('renderSummary_shows_pdf_badge', function () {
  var asset = { id: 1, title: 'Song', has_pdf: true, has_midi: false, variant_count: 0, created_at: 0 };
  var li = lib.renderSummary(asset, '/base', makeBannerEl());
  var meta = li.children.find ? li.children.find(function(c) { return c.className === 'asset-header'; }) : null;
  // Check textContent somewhere in the li contains 'PDF'
  var found = false;
  function walk(node) {
    if (node.textContent && node.textContent.indexOf('PDF') !== -1) found = true;
    (node.children || []).forEach(walk);
  }
  walk(li);
  assert.equal(found, true);
});

test('renderSummary_shows_wav_badge', function () {
  var asset = { id: 2, title: 'S', has_pdf: false, has_midi: false, variant_count: 0, created_at: 0 };
  var li = lib.renderSummary(asset, '/base', makeBannerEl());
  var found = false;
  function walkForWav(node) {
    if (node.textContent && node.textContent.indexOf('WAV') !== -1) found = true;
    (node.children || []).forEach(walkForWav);
  }
  walkForWav(li);
  assert.equal(found, true);
});

test('renderSummary_title_via_textContent', function () {
  var asset = { id: 3, title: '<b>XSS</b>', has_pdf: true, has_midi: false, variant_count: 0, created_at: 0 };
  var li = lib.renderSummary(asset, '/base', makeBannerEl());
  // The expand button textContent should include the raw string, not parsed HTML
  var expandBtn = li.children[0] && li.children[0].children && li.children[0].children[0];
  assert.ok(expandBtn && expandBtn.textContent.indexOf('<b>XSS</b>') !== -1);
});

test('renderSummary_expand_button_fires_expandAsset', async function () {
  var expandCalled = false;
  var origExpand = lib.expandAsset;
  // We can't easily mock lib.expandAsset since it's in the closure.
  // Instead verify that clicking the expand btn triggers a fetch (expandAsset calls fetch).
  globalThis.fetch = function(url) {
    expandCalled = url.indexOf('/1') !== -1;
    return Promise.resolve({ ok: false, status: 404, json: function() { return Promise.resolve({ message: 'not found' }); } });
  };
  var asset = { id: 1, title: 'S', has_pdf: true, has_midi: false, variant_count: 0, created_at: 0 };
  var li = lib.renderSummary(asset, '/base', makeBannerEl());
  // Fire the expand button click (first child of first child of li)
  var header = li.children[0];
  var expandBtn = header.children[0];
  expandBtn._fire('click');
  await new Promise(function(r) { setTimeout(r, 10); });
  assert.equal(expandCalled, true);
  delete globalThis.fetch;
});

test('renderSummary_delete_button_fires_confirmDelete', function () {
  var confirmCalled = false;
  var asset = { id: 5, title: 'Del', has_pdf: true, has_midi: false, variant_count: 0, created_at: 0 };
  var li = lib.renderSummary(asset, '/base', makeBannerEl());
  var header = li.children[0];
  var deleteBtn = header.children[header.children.length - 1];
  // Clicking delete calls confirmFn with asset title; confirm returns false so no fetch.
  globalThis.confirm = function(msg) {
    confirmCalled = msg.indexOf('Del') !== -1;
    return false;
  };
  deleteBtn._fire('click');
  assert.equal(confirmCalled, true);
  delete globalThis.confirm;
});

test('renderVariantRow_shows_label_via_textContent', function () {
  var variant = { id: 10, label: '<script>alert(1)</script>', tempo_pct: 100, transpose_semitones: 0 };
  var li = lib.renderVariantRow(1, variant, '/base', makeBannerEl(), null);
  var labelSpan = li.children[0];
  assert.equal(labelSpan.textContent, variant.label);
});

test('renderVariantRow_uses_data_label_not_req_label', function () {
  var variant = { id: 11, label: 'Server Label', tempo_pct: 100, transpose_semitones: 0 };
  var li = lib.renderVariantRow(1, variant, '/base', makeBannerEl(), null);
  var labelSpan = li.children[0];
  assert.equal(labelSpan.textContent, 'Server Label');
});

// ---------------------------------------------------------------------------
// runOmr tests (DB-backed queue — Sprint 33)
// ---------------------------------------------------------------------------

test('runOmr_202_disables_button_and_shows_queued', async function () {
  globalThis.fetch = fetchStub(202, { omr_state: 'queued', queue_position: 1 });
  var omrBtn = makeEl(); var statusEl = makeEl(); var variantListEl = makeEl();
  await new Promise(function(resolve) {
    lib.runOmr(1, omrBtn, statusEl, variantListEl, '/base', makeBannerEl());
    setTimeout(resolve, 30);
  });
  assert.equal(omrBtn.disabled, true, 'button must be disabled after queuing');
  assert.ok(omrBtn.textContent.indexOf('queued') !== -1, 'button must show queued state');
  lib.stopListPolling();
  delete globalThis.fetch;
});

test('runOmr_409_shows_already_done', async function () {
  globalThis.fetch = fetchStub(409, { message: 'already done' });
  var omrBtn = makeEl(); var statusEl = makeEl(); var variantListEl = makeEl();
  await new Promise(function(resolve) {
    lib.runOmr(1, omrBtn, statusEl, variantListEl, '/base', makeBannerEl());
    setTimeout(resolve, 30);
  });
  assert.equal(omrBtn.textContent, 'Already read', 'button must show already-done message');
  delete globalThis.fetch;
});

test('runOmr_shows_banner_on_503', async function () {
  globalThis.fetch = fetchStub(503, { code: 'sidecar_unavailable', message: 'unavailable' });
  var bannerEl = makeBannerEl();
  var omrBtn = makeEl(); var statusEl = makeEl(); var variantListEl = makeEl();
  await new Promise(function(r) { lib.runOmr(1, omrBtn, statusEl, variantListEl, '/base', bannerEl); setTimeout(r, 20); });
  assert.equal(bannerEl.hidden, false);
  delete globalThis.fetch;
});

test('runOmr_does_not_show_banner_on_422', async function () {
  globalThis.fetch = fetchStub(422, { code: 'bad_input', message: 'bad input' });
  var bannerEl = makeBannerEl();
  var omrBtn = makeEl(); var statusEl = makeEl(); var variantListEl = makeEl();
  await new Promise(function(r) { lib.runOmr(1, omrBtn, statusEl, variantListEl, '/base', bannerEl); setTimeout(r, 20); });
  assert.equal(bannerEl.hidden, true);
  assert.ok(statusEl.textContent.length > 0);
  delete globalThis.fetch;
});

// Guard: XSS — omr_error (free-text from sidecar) must never create a script element.
// If innerHTML were used, '<script>alert(1)</script>' would call createElement('script').
// With textContent it remains a literal string and no element is created.
test('renderOmrSlot_uses_textContent_not_innerHTML', function () {
  var createdTags = [];
  var origCreate = globalThis.document.createElement;
  globalThis.document.createElement = function(tag) {
    createdTags.push(tag.toLowerCase());
    return origCreate.call(this, tag);
  };

  var payload = '<script>alert(1)<\/script>';
  var el = lib.renderOmrSlot({ id: 1, omr_state: 'failed', omr_error: payload });
  lib.updateOmrSlot(el, { omr_state: 'failed', omr_error: payload });

  globalThis.document.createElement = origCreate;
  assert.ok(
    createdTags.indexOf('script') === -1,
    'no script element must be created when omr_error contains a script tag (XSS guard)'
  );
});

// renderOmrSlot state coverage
test('renderOmrSlot_running_state', function () {
  var el = lib.renderOmrSlot({ id: 2, omr_state: 'running' });
  assert.equal(el.className, 'omr-status-slot omr-status-slot--running', 'class must be the running modifier');
  assert.equal(el.textContent, 'Reading score…', 'text must indicate in-progress reading');
});

test('renderOmrSlot_done_state_is_empty', function () {
  var el = lib.renderOmrSlot({ id: 3, omr_state: 'done' });
  assert.equal(el.textContent, '', 'done state slot must be empty (no badge)');
});

test('renderOmrSlot_not_started_is_empty', function () {
  var el = lib.renderOmrSlot({ id: 4, omr_state: 'not_started' });
  assert.equal(el.textContent, '', 'not_started state slot must be empty');
});

// List polling start guard: setInterval must be called when a non-terminal asset is present.
test('list_polling_starts_when_nonterminal', async function () {
  var intervalCalled = false;
  var origSetInterval = globalThis.setInterval;
  globalThis.setInterval = function(fn, delay) {
    intervalCalled = true;
    return origSetInterval(fn, delay);
  };

  globalThis.fetch = fetchStub(200, [
    { id: 1, title: 'T', omr_state: 'queued', has_pdf: true, has_midi: false, created_at: 0, variant_count: 0 },
  ]);

  var listEl = makeEl();
  listEl.replaceChildren = function() {};

  await new Promise(function(resolve) {
    lib.loadAssets('/base', listEl, makeEl(), makeEl(), makeBannerEl());
    setTimeout(resolve, 30);
  });

  assert.equal(intervalCalled, true, 'setInterval must be called when assets include a non-terminal OMR state');

  lib.stopListPolling();
  globalThis.setInterval = origSetInterval;
  delete globalThis.fetch;
});

// List polling stop guard: clearInterval must be called once all assets reach terminal state.
test('list_polling_stops_when_all_terminal', async function () {
  var capturedCallback = null;
  var clearCalledWith = null;
  var fakeTimerId = 88888;

  var origSetInterval = globalThis.setInterval;
  var origClearInterval = globalThis.clearInterval;

  globalThis.setInterval = function(fn) {
    capturedCallback = fn;
    return fakeTimerId;
  };
  globalThis.clearInterval = function(id) {
    if (id === fakeTimerId) clearCalledWith = id;
    origClearInterval(id);
  };

  // Fetch returns all-terminal (done) assets.
  globalThis.fetch = fetchStub(200, [
    { id: 5, omr_state: 'done', omr_error: null, queue_position: null },
  ]);

  var listEl = makeEl();
  listEl.querySelector = function() { return null; };

  lib.startListPolling('/base', listEl, makeEl(), makeEl(), makeBannerEl());

  assert.ok(capturedCallback !== null, 'setInterval must have been called by startListPolling');

  // Simulate one interval tick.
  capturedCallback();
  await new Promise(function(resolve) { setTimeout(resolve, 30); });

  assert.equal(clearCalledWith, fakeTimerId, 'clearInterval must be called when all assets are in terminal state');

  globalThis.setInterval = origSetInterval;
  globalThis.clearInterval = origClearInterval;
  delete globalThis.fetch;
});

// Guard: localStorage clearing — no sb-omr: keys written by new OMR flow.
test('runOmr_does_not_write_localStorage', async function () {
  globalThis.fetch = fetchStub(202, { omr_state: 'queued', queue_position: 1 });
  var before = JSON.stringify(globalThis.localStorage || {});
  var omrBtn = makeEl(); var statusEl = makeEl(); var variantListEl = makeEl();
  await new Promise(function(r) { lib.runOmr(1, omrBtn, statusEl, variantListEl, '/base', makeBannerEl()); setTimeout(r, 30); });
  var after = JSON.stringify(globalThis.localStorage || {});
  assert.equal(before, after, 'localStorage must not be mutated by runOmr');
  lib.stopListPolling();
  delete globalThis.fetch;
});

// ---------------------------------------------------------------------------
// extractMidi tests
// ---------------------------------------------------------------------------

test('extractMidi_sends_correct_part_indices', async function () {
  var capturedBody;
  globalThis.fetch = function(url, opts) {
    capturedBody = JSON.parse(opts.body);
    return Promise.resolve({ ok: true, status: 200, json: function() { return Promise.resolve({ bar_count: 4 }); } });
  };
  var statusEl = makeEl();
  await new Promise(function(r) { lib.extractMidi(1, [0, 2], statusEl, r, null, '/base', makeBannerEl()); setTimeout(r, 20); });
  assert.deepEqual(capturedBody.part_indices, [0, 2]);
  delete globalThis.fetch;
});

test('extractMidi_updates_status_on_success', async function () {
  globalThis.fetch = fetchStub(200, { bar_count: 4 });
  var statusEl = makeEl();
  await new Promise(function(r) { lib.extractMidi(1, [0], statusEl, r, null, '/base', makeBannerEl()); setTimeout(r, 20); });
  assert.ok(statusEl.textContent.indexOf('4') !== -1);
  delete globalThis.fetch;
});

test('extractMidi_calls_onSuccess_on_success', async function () {
  globalThis.fetch = fetchStub(200, { bar_count: 2 });
  var statusEl = makeEl();
  var onSuccessCalled = false;
  await new Promise(function(r) {
    lib.extractMidi(1, [0], statusEl, function() { onSuccessCalled = true; r(); }, null, '/base', makeBannerEl());
    setTimeout(r, 20);
  });
  assert.equal(onSuccessCalled, true);
  delete globalThis.fetch;
});

test('extractMidi_calls_onFailure_on_503', async function () {
  globalThis.fetch = fetchStub(503, { message: 'unavail' });
  var bannerEl = makeBannerEl();
  var statusEl = makeEl();
  var onFailureCalled = false;
  await new Promise(function(r) {
    lib.extractMidi(1, [], statusEl, null, function() { onFailureCalled = true; r(); }, '/base', bannerEl);
    setTimeout(r, 20);
  });
  assert.equal(onFailureCalled, true);
  assert.equal(bannerEl.hidden, false);
  delete globalThis.fetch;
});

test('extractMidi_calls_onFailure_on_422', async function () {
  globalThis.fetch = fetchStub(422, { message: 'bad' });
  var bannerEl = makeBannerEl();
  var statusEl = makeEl();
  var onFailureCalled = false;
  await new Promise(function(r) {
    lib.extractMidi(1, [], statusEl, null, function() { onFailureCalled = true; r(); }, '/base', bannerEl);
    setTimeout(r, 20);
  });
  assert.equal(onFailureCalled, true);
  assert.equal(bannerEl.hidden, true);
  assert.ok(statusEl.textContent.length > 0);
  delete globalThis.fetch;
});

test('extractMidi_calls_onFailure_on_network_error', async function () {
  globalThis.fetch = fetchReject('network fail');
  var statusEl = makeEl();
  var onFailureCalled = false;
  await new Promise(function(r) {
    lib.extractMidi(1, [], statusEl, null, function() { onFailureCalled = true; r(); }, '/base', makeBannerEl());
    setTimeout(r, 20);
  });
  assert.equal(onFailureCalled, true);
  delete globalThis.fetch;
});

// ---------------------------------------------------------------------------
// openSynthModal tests
// ---------------------------------------------------------------------------

// Helper: build a minimal DOM context for modal tests.
function makeModalDom() {
  var voiceList = makeEl();
  voiceList.replaceChildren = function() { voiceList._children = []; };
  voiceList._children = [];
  voiceList.appendChild = function(c) { voiceList._children.push(c); return c; };

  var voicesSection = makeEl(); voicesSection.hidden = true;
  voicesSection.querySelector = function(sel) {
    if (sel === 'input[type=checkbox]:checked') return null;
    return null;
  };
  voicesSection.querySelectorAll = function(sel) {
    if (sel === 'input[type=checkbox]:checked') {
      return voiceList._children
        .map(function(li) { return li._children && li._children[0] && li._children[0]._children && li._children[0]._children[0]; })
        .filter(function(cb) { return cb && cb.checked; });
    }
    return [];
  };

  var statusP = makeEl(); statusP.hidden = true;
  var submitBtn = makeEl();
  var cancelBtn = makeEl();
  var labelInput = makeEl(); labelInput.value = '';
  var tempoInput = makeEl(); tempoInput.value = '100';
  var transposeInput = makeEl(); transposeInput.value = '0';
  var voicesError = makeEl(); voicesError.hidden = true;

  var dialog = makeEl();
  dialog.open = false;
  dialog.showModal = function() { dialog.open = true; dialog.hidden = false; };
  dialog.close = function() { dialog.open = false; dialog.hidden = true; };
  dialog.querySelector = function(sel) {
    if (sel === '.synth-modal__voices') return voicesSection;
    return null;
  };

  var elMap = {
    'synth-modal': dialog,
    'synth-modal-voice-list': voiceList,
    'synth-modal-voices-error': voicesError,
    'synth-modal-status': statusP,
    'synth-modal-submit': submitBtn,
    'synth-modal-cancel': cancelBtn,
    'synth-modal-label': labelInput,
    'synth-modal-tempo': tempoInput,
    'synth-modal-transpose': transposeInput,
  };
  globalThis.document.getElementById = function(id) { return elMap[id] || null; };

  return { dialog: dialog, voicesSection: voicesSection, voiceList: voiceList, statusP: statusP,
           submitBtn: submitBtn, cancelBtn: cancelBtn, labelInput: labelInput,
           tempoInput: tempoInput, transposeInput: transposeInput, voicesError: voicesError, elMap: elMap };
}

test('openSynthModal_opens_dialog_with_parts_when_no_midi', function () {
  var m = makeModalDom();
  var variantListEl = makeEl();
  lib.openSynthModal(1, [{index: 0, name: 'Soprano'}, {index: 1, name: 'Alto'}], false, variantListEl, null, '/base', makeBannerEl());
  assert.equal(m.dialog.open, true);
  assert.equal(m.voicesSection.hidden, false);
  globalThis.document.getElementById = function() { return null; };
});

test('openSynthModal_hides_voices_section_when_has_midi', function () {
  var m = makeModalDom();
  var variantListEl = makeEl();
  lib.openSynthModal(1, null, true, variantListEl, null, '/base', makeBannerEl());
  assert.equal(m.dialog.open, true);
  assert.equal(m.voicesSection.hidden, true);
  globalThis.document.getElementById = function() { return null; };
});

test('openSynthModal_null_hasMidi_true_opens_with_defaults', function () {
  var m = makeModalDom();
  var variantListEl = makeEl();
  lib.openSynthModal(1, null, true, variantListEl, null, '/base', makeBannerEl());
  assert.equal(m.dialog.open, true);
  assert.equal(m.labelInput.value, '');
  assert.equal(m.tempoInput.value, '100');
  assert.equal(m.transposeInput.value, '0');
  globalThis.document.getElementById = function() { return null; };
});

test('openSynthModal_empty_parts_no_midi_does_not_open', function () {
  var m = makeModalDom();
  var variantListEl = makeEl();
  lib.openSynthModal(1, [], false, variantListEl, null, '/base', makeBannerEl());
  assert.equal(m.dialog.open, false);
  globalThis.document.getElementById = function() { return null; };
});

test('openSynthModal_null_parts_no_midi_does_not_open', function () {
  var m = makeModalDom();
  var variantListEl = makeEl();
  lib.openSynthModal(1, null, false, variantListEl, null, '/base', makeBannerEl());
  assert.equal(m.dialog.open, false);
  globalThis.document.getElementById = function() { return null; };
});

test('openSynthModal_prefill_populates_form_fields', function () {
  var m = makeModalDom();
  var variantListEl = makeEl();
  lib.openSynthModal(1, null, true, variantListEl, { label: 'My Track', tempo_pct: 80, transpose_semitones: -3 }, '/base', makeBannerEl());
  assert.equal(m.labelInput.value, 'My Track');
  assert.equal(m.tempoInput.value, '80');
  assert.equal(m.transposeInput.value, '-3');
  globalThis.document.getElementById = function() { return null; };
});

test('openSynthModal_null_prefill_resets_to_defaults', function () {
  var m = makeModalDom();
  m.labelInput.value = 'old';
  m.tempoInput.value = '50';
  m.transposeInput.value = '5';
  var variantListEl = makeEl();
  lib.openSynthModal(1, null, true, variantListEl, null, '/base', makeBannerEl());
  assert.equal(m.labelInput.value, '');
  assert.equal(m.tempoInput.value, '100');
  assert.equal(m.transposeInput.value, '0');
  globalThis.document.getElementById = function() { return null; };
});

test('openSynthModal_checkbox_value_uses_part_index_not_position', function () {
  var m = makeModalDom();
  // Non-contiguous backend indices — should round-trip unchanged, not use array positions.
  lib.openSynthModal(1, [{index: 3, name: 'Cello'}, {index: 7, name: 'Violin'}], false, makeEl(), null, '/base', makeBannerEl());
  assert.equal(m.voiceList._children.length, 2);
  var cb0 = m.voiceList._children[0].children[0].children[0];
  var cb1 = m.voiceList._children[1].children[0].children[0];
  assert.equal(cb0.value, '3');
  assert.equal(cb1.value, '7');
  globalThis.document.getElementById = function() { return null; };
});

// ---------------------------------------------------------------------------
// initSynthModal + submit handler tests
// ---------------------------------------------------------------------------

// Helper: set up modal DOM + fire initSynthModal, then return DOM handles.
function makeInitialisedModal() {
  var m = makeModalDom();

  // Make submitBtn fire its 'click' listeners via _fire.
  var submitListeners = [];
  m.submitBtn.addEventListener = function(ev, fn) { if (ev === 'click') submitListeners.push(fn); };
  m.submitBtn._fire = function() { submitListeners.forEach(function(f) { f(); }); };

  var cancelListeners = [];
  m.cancelBtn.addEventListener = function(ev, fn) { if (ev === 'click') cancelListeners.push(fn); };
  m.cancelBtn._fire = function() { cancelListeners.forEach(function(f) { f(); }); };

  // Pretend native <dialog> is supported so initSynthModal doesn't overwrite
  // showModal/close with the fallback versions.
  if (typeof globalThis.HTMLDialogElement === 'undefined') {
    globalThis.HTMLDialogElement = function() {};
  }

  lib.initSynthModal();
  return { m: m, fireSubmit: function() { m.submitBtn._fire(); }, fireCancel: function() { m.cancelBtn._fire(); } };
}

test('initSynthModal_cancel_closes_dialog', function () {
  var ctx = makeInitialisedModal();
  ctx.m.dialog.open = true;
  ctx.fireCancel();
  assert.equal(ctx.m.dialog.open, false);
  globalThis.document.getElementById = function() { return null; };
});

test('initSynthModal_cancel_does_not_call_fetch', function () {
  var ctx = makeInitialisedModal();
  var fetchCalled = false;
  globalThis.fetch = function() { fetchCalled = true; return Promise.resolve({}); };
  ctx.fireCancel();
  assert.equal(fetchCalled, false);
  delete globalThis.fetch;
  globalThis.document.getElementById = function() { return null; };
});

test('initSynthModal_submit_empty_label_shows_error_no_fetch', function () {
  var ctx = makeInitialisedModal();
  var fetchCalled = false;
  globalThis.fetch = function() { fetchCalled = true; return Promise.resolve({}); };
  ctx.m.labelInput.value = '';
  ctx.m.tempoInput.value = '100';
  ctx.m.transposeInput.value = '0';
  // Set modal state via _setModalState helper
  lib._setModalState({ assetId: 1, hasMidi: true, parts: null, variantListEl: makeEl(), base: '/base', bannerEl: makeEl() });
  ctx.fireSubmit();
  assert.equal(fetchCalled, false);
  assert.ok(ctx.m.statusP.textContent.length > 0);
  delete globalThis.fetch;
  globalThis.document.getElementById = function() { return null; };
});

test('initSynthModal_submit_tempo_24_shows_error', function () {
  var ctx = makeInitialisedModal();
  var fetchCalled = false;
  globalThis.fetch = function() { fetchCalled = true; return Promise.resolve({}); };
  ctx.m.labelInput.value = 'Track';
  ctx.m.tempoInput.value = '24';
  ctx.m.transposeInput.value = '0';
  lib._setModalState({ assetId: 1, hasMidi: true, parts: null, variantListEl: makeEl(), base: '/base', bannerEl: makeEl() });
  ctx.fireSubmit();
  assert.equal(fetchCalled, false);
  delete globalThis.fetch;
  globalThis.document.getElementById = function() { return null; };
});

test('initSynthModal_submit_tempo_25_fires_fetch', async function () {
  var ctx = makeInitialisedModal();
  var fetchCalled = false;
  globalThis.fetch = function() { fetchCalled = true; return Promise.resolve({ ok: true, status: 201, json: function() { return Promise.resolve({ id: 1, label: 'T' }); } }); };
  ctx.m.labelInput.value = 'Track';
  ctx.m.tempoInput.value = '25';
  ctx.m.transposeInput.value = '0';
  var variantListEl = makeEl();
  lib._setModalState({ assetId: 1, hasMidi: true, parts: null, variantListEl: variantListEl, base: '/base', bannerEl: makeEl() });
  ctx.fireSubmit();
  await new Promise(function(r) { setTimeout(r, 20); });
  assert.equal(fetchCalled, true);
  delete globalThis.fetch;
  globalThis.document.getElementById = function() { return null; };
});

test('initSynthModal_submit_tempo_301_shows_error', function () {
  var ctx = makeInitialisedModal();
  var fetchCalled = false;
  globalThis.fetch = function() { fetchCalled = true; return Promise.resolve({}); };
  ctx.m.labelInput.value = 'Track';
  ctx.m.tempoInput.value = '301';
  ctx.m.transposeInput.value = '0';
  lib._setModalState({ assetId: 1, hasMidi: true, parts: null, variantListEl: makeEl(), base: '/base', bannerEl: makeEl() });
  ctx.fireSubmit();
  assert.equal(fetchCalled, false);
  delete globalThis.fetch;
  globalThis.document.getElementById = function() { return null; };
});

test('initSynthModal_submit_tempo_300_fires_fetch', async function () {
  var ctx = makeInitialisedModal();
  var fetchCalled = false;
  globalThis.fetch = function() { fetchCalled = true; return Promise.resolve({ ok: true, status: 201, json: function() { return Promise.resolve({ id: 1, label: 'T' }); } }); };
  ctx.m.labelInput.value = 'Track';
  ctx.m.tempoInput.value = '300';
  ctx.m.transposeInput.value = '0';
  var variantListEl = makeEl();
  lib._setModalState({ assetId: 1, hasMidi: true, parts: null, variantListEl: variantListEl, base: '/base', bannerEl: makeEl() });
  ctx.fireSubmit();
  await new Promise(function(r) { setTimeout(r, 20); });
  assert.equal(fetchCalled, true);
  delete globalThis.fetch;
  globalThis.document.getElementById = function() { return null; };
});

test('initSynthModal_submit_transpose_minus13_shows_error', function () {
  var ctx = makeInitialisedModal();
  var fetchCalled = false;
  globalThis.fetch = function() { fetchCalled = true; return Promise.resolve({}); };
  ctx.m.labelInput.value = 'Track';
  ctx.m.tempoInput.value = '100';
  ctx.m.transposeInput.value = '-13';
  lib._setModalState({ assetId: 1, hasMidi: true, parts: null, variantListEl: makeEl(), base: '/base', bannerEl: makeEl() });
  ctx.fireSubmit();
  assert.equal(fetchCalled, false);
  delete globalThis.fetch;
  globalThis.document.getElementById = function() { return null; };
});

test('initSynthModal_submit_transpose_minus12_fires_fetch', async function () {
  var ctx = makeInitialisedModal();
  var fetchCalled = false;
  globalThis.fetch = function() { fetchCalled = true; return Promise.resolve({ ok: true, status: 201, json: function() { return Promise.resolve({ id: 1, label: 'T' }); } }); };
  ctx.m.labelInput.value = 'Track';
  ctx.m.tempoInput.value = '100';
  ctx.m.transposeInput.value = '-12';
  var variantListEl = makeEl();
  lib._setModalState({ assetId: 1, hasMidi: true, parts: null, variantListEl: variantListEl, base: '/base', bannerEl: makeEl() });
  ctx.fireSubmit();
  await new Promise(function(r) { setTimeout(r, 20); });
  assert.equal(fetchCalled, true);
  delete globalThis.fetch;
  globalThis.document.getElementById = function() { return null; };
});

test('initSynthModal_submit_transpose_13_shows_error', function () {
  var ctx = makeInitialisedModal();
  var fetchCalled = false;
  globalThis.fetch = function() { fetchCalled = true; return Promise.resolve({}); };
  ctx.m.labelInput.value = 'Track';
  ctx.m.tempoInput.value = '100';
  ctx.m.transposeInput.value = '13';
  lib._setModalState({ assetId: 1, hasMidi: true, parts: null, variantListEl: makeEl(), base: '/base', bannerEl: makeEl() });
  ctx.fireSubmit();
  assert.equal(fetchCalled, false);
  delete globalThis.fetch;
  globalThis.document.getElementById = function() { return null; };
});

test('initSynthModal_submit_transpose_12_fires_fetch', async function () {
  var ctx = makeInitialisedModal();
  var fetchCalled = false;
  globalThis.fetch = function() { fetchCalled = true; return Promise.resolve({ ok: true, status: 201, json: function() { return Promise.resolve({ id: 1, label: 'T' }); } }); };
  ctx.m.labelInput.value = 'Track';
  ctx.m.tempoInput.value = '100';
  ctx.m.transposeInput.value = '12';
  var variantListEl = makeEl();
  lib._setModalState({ assetId: 1, hasMidi: true, parts: null, variantListEl: variantListEl, base: '/base', bannerEl: makeEl() });
  ctx.fireSubmit();
  await new Promise(function(r) { setTimeout(r, 20); });
  assert.equal(fetchCalled, true);
  delete globalThis.fetch;
  globalThis.document.getElementById = function() { return null; };
});

test('initSynthModal_submit_success_closes_dialog_and_prepends_row', async function () {
  var ctx = makeInitialisedModal();
  globalThis.fetch = fetchStub(201, { id: 5, label: 'Track' });
  ctx.m.labelInput.value = 'Track';
  ctx.m.tempoInput.value = '100';
  ctx.m.transposeInput.value = '0';
  var variantListEl = makeEl();
  var prependCount = 0;
  variantListEl.prepend = function() { prependCount++; };
  lib._setModalState({ assetId: 1, hasMidi: true, parts: null, variantListEl: variantListEl, base: '/base', bannerEl: makeEl() });
  ctx.m.dialog.open = true;
  ctx.fireSubmit();
  await new Promise(function(r) { setTimeout(r, 30); });
  assert.equal(ctx.m.dialog.open, false);
  assert.equal(prependCount, 1);
  delete globalThis.fetch;
  globalThis.document.getElementById = function() { return null; };
});

test('initSynthModal_submit_variants_503_stays_open_reenables_button', async function () {
  var ctx = makeInitialisedModal();
  globalThis.fetch = fetchStub(503, { message: 'down' });
  ctx.m.labelInput.value = 'Track';
  ctx.m.tempoInput.value = '100';
  ctx.m.transposeInput.value = '0';
  lib._setModalState({ assetId: 1, hasMidi: true, parts: null, variantListEl: makeEl(), base: '/base', bannerEl: makeEl() });
  ctx.m.dialog.open = true;
  ctx.fireSubmit();
  await new Promise(function(r) { setTimeout(r, 30); });
  assert.equal(ctx.m.dialog.open, true);
  assert.equal(ctx.m.submitBtn.disabled, false);
  delete globalThis.fetch;
  globalThis.document.getElementById = function() { return null; };
});

test('initSynthModal_submit_hasMidi_true_variants_422_reenables_button', async function () {
  // Explicit hasMidi=true failure path: POST /variants returns 422.
  var ctx = makeInitialisedModal();
  globalThis.fetch = fetchStub(422, { message: 'bad request' });
  ctx.m.labelInput.value = 'Track';
  ctx.m.tempoInput.value = '100';
  ctx.m.transposeInput.value = '0';
  lib._setModalState({ assetId: 1, hasMidi: true, parts: null, variantListEl: makeEl(), base: '/base', bannerEl: makeEl() });
  ctx.m.dialog.open = true;
  ctx.fireSubmit();
  await new Promise(function(r) { setTimeout(r, 30); });
  assert.equal(ctx.m.dialog.open, true, 'modal must stay open on failure');
  assert.equal(ctx.m.submitBtn.disabled, false, 'submit button must be re-enabled on failure');
  assert.ok(ctx.m.statusP.textContent.length > 0, 'error message must be shown');
  delete globalThis.fetch;
  globalThis.document.getElementById = function() { return null; };
});

test('initSynthModal_midi_503_then_reenables_button', async function () {
  var ctx = makeInitialisedModal();
  // hasMidi=false path: extractMidi is called first and fails.
  var fetchCallCount = 0;
  globalThis.fetch = function(url) {
    fetchCallCount++;
    return Promise.resolve({ ok: false, status: 503, json: function() { return Promise.resolve({ message: 'down' }); } });
  };
  ctx.m.labelInput.value = 'Track';
  ctx.m.tempoInput.value = '100';
  ctx.m.transposeInput.value = '0';
  // Set up a visible, checked voice checkbox so the no-voices guard passes.
  ctx.m.voicesSection.hidden = false;
  var checkedCb = makeEl(); checkedCb.checked = true; checkedCb.value = '0';
  ctx.m.voicesSection.querySelectorAll = function(sel) {
    if (sel === 'input[type=checkbox]:checked') return [checkedCb];
    return [];
  };
  lib._setModalState({ assetId: 1, hasMidi: false, parts: ['Soprano'], variantListEl: makeEl(), base: '/base', bannerEl: makeEl() });
  ctx.m.submitBtn.disabled = false;
  ctx.fireSubmit();
  await new Promise(function(r) { setTimeout(r, 30); });
  // POST /midi fails → onFailure → button re-enabled; no POST /variants called.
  assert.equal(fetchCallCount, 1);
  assert.equal(ctx.m.submitBtn.disabled, false);
  delete globalThis.fetch;
  globalThis.document.getElementById = function() { return null; };
});

test('initSynthModal_midi_success_then_variants_503_reenables_button', async function () {
  var ctx = makeInitialisedModal();
  var fetchCallCount = 0;
  globalThis.fetch = function(url) {
    fetchCallCount++;
    if (fetchCallCount === 1) {
      return Promise.resolve({ ok: true, status: 200, json: function() { return Promise.resolve({ bar_count: 4 }); } });
    }
    return Promise.resolve({ ok: false, status: 503, json: function() { return Promise.resolve({ message: 'down' }); } });
  };
  ctx.m.labelInput.value = 'Track';
  ctx.m.tempoInput.value = '100';
  ctx.m.transposeInput.value = '0';
  ctx.m.voicesSection.hidden = false;
  var checkedCb = makeEl(); checkedCb.checked = true; checkedCb.value = '0';
  ctx.m.voicesSection.querySelectorAll = function(sel) {
    if (sel === 'input[type=checkbox]:checked') return [checkedCb];
    return [];
  };
  lib._setModalState({ assetId: 1, hasMidi: false, parts: ['Soprano'], variantListEl: makeEl(), base: '/base', bannerEl: makeEl() });
  ctx.m.dialog.open = true;
  ctx.fireSubmit();
  await new Promise(function(r) { setTimeout(r, 30); });
  assert.equal(fetchCallCount, 2);
  assert.equal(ctx.m.dialog.open, true);
  assert.equal(ctx.m.submitBtn.disabled, false);
  delete globalThis.fetch;
  globalThis.document.getElementById = function() { return null; };
});

// ---------------------------------------------------------------------------
// rasterise tests
// ---------------------------------------------------------------------------

test('rasterise_updates_status_on_success', async function () {
  globalThis.fetch = fetchStub(200, { page_count: 3 });
  var statusEl = makeEl();
  await new Promise(function(r) { lib.rasterise(1, statusEl, '/base', makeBannerEl()); setTimeout(r, 20); });
  assert.ok(statusEl.textContent.indexOf('3') !== -1);
  delete globalThis.fetch;
});

test('rasterise_shows_banner_on_503', async function () {
  globalThis.fetch = fetchStub(503, { message: 'unavail' });
  var bannerEl = makeBannerEl(); var statusEl = makeEl();
  await new Promise(function(r) { lib.rasterise(1, statusEl, '/base', bannerEl); setTimeout(r, 20); });
  assert.equal(bannerEl.hidden, false);
  delete globalThis.fetch;
});

test('rasterise_does_not_show_banner_on_422', async function () {
  globalThis.fetch = fetchStub(422, { message: 'bad input' });
  var bannerEl = makeBannerEl(); var statusEl = makeEl();
  await new Promise(function(r) { lib.rasterise(1, statusEl, '/base', bannerEl); setTimeout(r, 20); });
  assert.equal(bannerEl.hidden, true);
  assert.ok(statusEl.textContent.length > 0);
  delete globalThis.fetch;
});

// ---------------------------------------------------------------------------
// synthesise tests
// ---------------------------------------------------------------------------


test('synthesise_rejects_empty_label', async function () {
  var fetchCalled = false;
  globalThis.fetch = function() { fetchCalled = true; return Promise.resolve({}); };
  var statusEl = makeEl(); var variantListEl = makeEl();
  lib.synthesise(1, { label: '', tempo_pct: 100, transpose_semitones: 0, respect_repeats: false }, statusEl, variantListEl, '/base', makeBannerEl());
  assert.equal(fetchCalled, false);
  assert.ok(statusEl.textContent.length > 0);
  delete globalThis.fetch;
});

test('synthesise_rejects_tempo_below_25', async function () {
  var fetchCalled = false;
  globalThis.fetch = function() { fetchCalled = true; return Promise.resolve({}); };
  var statusEl = makeEl(); var variantListEl = makeEl();
  lib.synthesise(1, { label: 'L', tempo_pct: 24, transpose_semitones: 0, respect_repeats: false }, statusEl, variantListEl, '/base', makeBannerEl());
  assert.equal(fetchCalled, false);
  delete globalThis.fetch;
});

test('synthesise_accepts_tempo_25', async function () {
  var fetchCalled = false;
  globalThis.fetch = function() { fetchCalled = true; return Promise.resolve({ ok: true, status: 201, json: function() { return Promise.resolve({ id: 1, label: 'L' }); } }); };
  var statusEl = makeEl(); var variantListEl = makeEl();
  variantListEl.prepend = function() {};
  lib.synthesise(1, { label: 'L', tempo_pct: 25, transpose_semitones: 0, respect_repeats: false }, statusEl, variantListEl, '/base', makeBannerEl());
  await new Promise(function(r) { setTimeout(r, 20); });
  assert.equal(fetchCalled, true);
  delete globalThis.fetch;
});

test('synthesise_rejects_tempo_above_300', async function () {
  var fetchCalled = false;
  globalThis.fetch = function() { fetchCalled = true; return Promise.resolve({}); };
  var statusEl = makeEl(); var variantListEl = makeEl();
  lib.synthesise(1, { label: 'L', tempo_pct: 301, transpose_semitones: 0, respect_repeats: false }, statusEl, variantListEl, '/base', makeBannerEl());
  assert.equal(fetchCalled, false);
  delete globalThis.fetch;
});

test('synthesise_accepts_tempo_300', async function () {
  var fetchCalled = false;
  globalThis.fetch = function() { fetchCalled = true; return Promise.resolve({ ok: true, status: 201, json: function() { return Promise.resolve({ id: 1, label: 'L' }); } }); };
  var statusEl = makeEl(); var variantListEl = makeEl(); variantListEl.prepend = function() {};
  lib.synthesise(1, { label: 'L', tempo_pct: 300, transpose_semitones: 0, respect_repeats: false }, statusEl, variantListEl, '/base', makeBannerEl());
  await new Promise(function(r) { setTimeout(r, 20); });
  assert.equal(fetchCalled, true);
  delete globalThis.fetch;
});

test('synthesise_rejects_transpose_below_minus12', async function () {
  var fetchCalled = false;
  globalThis.fetch = function() { fetchCalled = true; return Promise.resolve({}); };
  var statusEl = makeEl(); var variantListEl = makeEl();
  lib.synthesise(1, { label: 'L', tempo_pct: 100, transpose_semitones: -13, respect_repeats: false }, statusEl, variantListEl, '/base', makeBannerEl());
  assert.equal(fetchCalled, false);
  delete globalThis.fetch;
});

test('synthesise_accepts_transpose_minus12', async function () {
  var fetchCalled = false;
  globalThis.fetch = function() { fetchCalled = true; return Promise.resolve({ ok: true, status: 201, json: function() { return Promise.resolve({ id: 1, label: 'L' }); } }); };
  var statusEl = makeEl(); var variantListEl = makeEl(); variantListEl.prepend = function() {};
  lib.synthesise(1, { label: 'L', tempo_pct: 100, transpose_semitones: -12, respect_repeats: false }, statusEl, variantListEl, '/base', makeBannerEl());
  await new Promise(function(r) { setTimeout(r, 20); });
  assert.equal(fetchCalled, true);
  delete globalThis.fetch;
});

test('synthesise_rejects_transpose_above_12', async function () {
  var fetchCalled = false;
  globalThis.fetch = function() { fetchCalled = true; return Promise.resolve({}); };
  var statusEl = makeEl(); var variantListEl = makeEl();
  lib.synthesise(1, { label: 'L', tempo_pct: 100, transpose_semitones: 13, respect_repeats: false }, statusEl, variantListEl, '/base', makeBannerEl());
  assert.equal(fetchCalled, false);
  delete globalThis.fetch;
});

test('synthesise_accepts_transpose_12', async function () {
  var fetchCalled = false;
  globalThis.fetch = function() { fetchCalled = true; return Promise.resolve({ ok: true, status: 201, json: function() { return Promise.resolve({ id: 1, label: 'L' }); } }); };
  var statusEl = makeEl(); var variantListEl = makeEl(); variantListEl.prepend = function() {};
  lib.synthesise(1, { label: 'L', tempo_pct: 100, transpose_semitones: 12, respect_repeats: false }, statusEl, variantListEl, '/base', makeBannerEl());
  await new Promise(function(r) { setTimeout(r, 20); });
  assert.equal(fetchCalled, true);
  delete globalThis.fetch;
});

test('synthesise_prepends_variant_on_success', async function () {
  globalThis.fetch = fetchStub(201, { id: 99, label: 'Fast' });
  var statusEl = makeEl();
  var prependCount = 0;
  var variantListEl = makeEl();
  variantListEl.prepend = function() { prependCount++; };
  await new Promise(function(r) {
    lib.synthesise(1, { label: 'Fast', tempo_pct: 150, transpose_semitones: 0, respect_repeats: false }, statusEl, variantListEl, '/base', makeBannerEl());
    setTimeout(r, 20);
  });
  assert.equal(prependCount, 1);
  delete globalThis.fetch;
});

test('synthesise_uses_data_label_on_success', async function () {
  globalThis.fetch = fetchStub(201, { id: 5, label: 'Server Label' });
  var statusEl = makeEl();
  var renderedLabel = null;
  var variantListEl = makeEl();
  variantListEl.prepend = function(li) {
    if (li.children && li.children[0]) renderedLabel = li.children[0].textContent;
  };
  await new Promise(function(r) {
    lib.synthesise(1, { label: 'Client Label', tempo_pct: 100, transpose_semitones: 0, respect_repeats: false }, statusEl, variantListEl, '/base', makeBannerEl());
    setTimeout(r, 20);
  });
  assert.equal(renderedLabel, 'Server Label');
  delete globalThis.fetch;
});


test('synthesise_shows_banner_on_503', async function () {
  globalThis.fetch = fetchStub(503, { message: 'unavail' });
  var bannerEl = makeBannerEl(); var statusEl = makeEl(); var variantListEl = makeEl();
  await new Promise(function(r) {
    lib.synthesise(1, { label: 'L', tempo_pct: 100, transpose_semitones: 0, respect_repeats: false }, statusEl, variantListEl, '/base', bannerEl);
    setTimeout(r, 20);
  });
  assert.equal(bannerEl.hidden, false);
  delete globalThis.fetch;
});

test('synthesise_does_not_show_banner_on_422', async function () {
  globalThis.fetch = fetchStub(422, { message: 'bad' });
  var bannerEl = makeBannerEl(); var statusEl = makeEl(); var variantListEl = makeEl();
  await new Promise(function(r) {
    lib.synthesise(1, { label: 'L', tempo_pct: 100, transpose_semitones: 0, respect_repeats: false }, statusEl, variantListEl, '/base', bannerEl);
    setTimeout(r, 20);
  });
  assert.equal(bannerEl.hidden, true);
  delete globalThis.fetch;
});

// ---------------------------------------------------------------------------
// confirmDelete / confirmDeleteVariant tests
// ---------------------------------------------------------------------------

test('confirmDelete_cancel_no_fetch', async function () {
  var fetchCalled = false;
  globalThis.fetch = function() { fetchCalled = true; return Promise.resolve({}); };
  var li = makeEl(); var bannerEl = makeBannerEl();
  lib.confirmDelete(1, 'Song', li, '/base', function() { return false; }, function() {});
  await new Promise(function(r) { setTimeout(r, 20); });
  assert.equal(fetchCalled, false);
  assert.ok(!li._removed);
  delete globalThis.fetch;
});

test('confirmDelete_confirm_fires_delete', async function () {
  globalThis.fetch = function() { return Promise.resolve({ status: 204, ok: true, json: function() { return Promise.resolve({}); } }); };
  var li = makeEl();
  await new Promise(function(r) {
    lib.confirmDelete(1, 'Song', li, '/base', function() { return true; }, function() {});
    setTimeout(r, 20);
  });
  assert.equal(li._removed, true);
  delete globalThis.fetch;
});

test('confirmDelete_does_not_show_banner_on_error', async function () {
  globalThis.fetch = fetchStub(500, { message: 'server error' });
  var li = makeEl(); var bannerEl = makeBannerEl();
  var alertMsg = null;
  await new Promise(function(r) {
    lib.confirmDelete(1, 'S', li, '/base', function() { return true; }, function(m) { alertMsg = m; r(); });
  });
  assert.equal(bannerEl.hidden, true);
  assert.ok(alertMsg !== null);
  assert.ok(!li._removed);
  delete globalThis.fetch;
});

test('confirmDeleteVariant_removes_li_on_204', async function () {
  globalThis.fetch = function() { return Promise.resolve({ status: 204, ok: true, json: function() { return Promise.resolve({}); } }); };
  var variantLi = makeEl();
  await new Promise(function(r) {
    lib.confirmDeleteVariant(1, 10, variantLi, '/base', function() { return true; }, function() {});
    setTimeout(r, 20);
  });
  assert.equal(variantLi._removed, true);
  delete globalThis.fetch;
});

test('confirmDeleteVariant_does_not_show_banner_on_error', async function () {
  globalThis.fetch = fetchStub(500, { message: 'err' });
  var variantLi = makeEl(); var bannerEl = makeBannerEl();
  var alertCalled = false;
  await new Promise(function(r) {
    lib.confirmDeleteVariant(1, 10, variantLi, '/base', function() { return true; }, function() { alertCalled = true; r(); });
  });
  assert.equal(bannerEl.hidden, true);
  assert.equal(alertCalled, true);
  assert.ok(!variantLi._removed);
  delete globalThis.fetch;
});

// ---------------------------------------------------------------------------
// loadAssets tests
// ---------------------------------------------------------------------------

test('loadAssets_calls_fetch_on_BASE', async function () {
  var fetchedUrl;
  globalThis.fetch = function(url) {
    fetchedUrl = url;
    return Promise.resolve({ ok: true, status: 200, json: function() { return Promise.resolve([]); } });
  };
  var listEl = makeEl(); var emptyEl = makeEl(); var errorEl = makeEl();
  await new Promise(function(r) {
    lib.loadAssets('/my/base', listEl, emptyEl, errorEl, makeBannerEl());
    setTimeout(r, 20);
  });
  assert.equal(fetchedUrl, '/my/base');
  delete globalThis.fetch;
});

test('loadAssets_shows_empty_state_when_no_assets', async function () {
  globalThis.fetch = fetchStub(200, []);
  var listEl = makeEl(); var emptyEl = makeEl(); emptyEl.hidden = true; var errorEl = makeEl();
  await new Promise(function(r) {
    lib.loadAssets('/base', listEl, emptyEl, errorEl, makeBannerEl());
    setTimeout(r, 20);
  });
  assert.equal(emptyEl.hidden, false);
  delete globalThis.fetch;
});

test('loadAssets_hides_empty_state_when_assets_present', async function () {
  globalThis.fetch = fetchStub(200, [{ id: 1, title: 'S', has_pdf: true, has_midi: false, variant_count: 0, created_at: 0 }]);
  var listEl = makeEl(); var emptyEl = makeEl(); emptyEl.hidden = false; var errorEl = makeEl();
  await new Promise(function(r) {
    lib.loadAssets('/base', listEl, emptyEl, errorEl, makeBannerEl());
    setTimeout(r, 20);
  });
  assert.equal(emptyEl.hidden, true);
  delete globalThis.fetch;
});

test('loadAssets_shows_error_on_fetch_failure', async function () {
  globalThis.fetch = fetchReject('network down');
  var listEl = makeEl(); var emptyEl = makeEl(); var errorEl = makeEl(); errorEl.hidden = true;
  await new Promise(function(r) {
    lib.loadAssets('/base', listEl, emptyEl, errorEl, makeBannerEl());
    setTimeout(r, 20);
  });
  assert.equal(errorEl.hidden, false);
  assert.ok(errorEl.textContent.length > 0);
  delete globalThis.fetch;
});

// ---------------------------------------------------------------------------
// expandAsset tests
// ---------------------------------------------------------------------------

test('expandAsset_toggles_detail_hidden', async function () {
  globalThis.fetch = fetchStub(200, { id: 1, title: 'S', has_pdf: false, has_midi: false, variants: [], page_tokens: [], bar_coords: [], bar_timings: [] });
  var detailEl = makeEl(); detailEl.hidden = true;
  var expandBtn = makeEl(); expandBtn.setAttribute('aria-expanded', 'false');
  await new Promise(function(r) {
    lib.expandAsset(1, detailEl, expandBtn, '/base', makeBannerEl());
    setTimeout(r, 20);
  });
  assert.equal(detailEl.hidden, false);
  assert.equal(expandBtn._attrs['aria-expanded'], 'true');
  delete globalThis.fetch;
});

test('expandAsset_collapses_on_second_click', async function () {
  // expandAsset is called once per click; simulate second call as re-expand
  // (collapsing is done by renderSummary's click handler, not expandAsset itself).
  // Test that calling expandAsset twice re-fetches and re-renders correctly.
  var fetchCount = 0;
  globalThis.fetch = function() {
    fetchCount++;
    return Promise.resolve({ ok: true, status: 200, json: function() { return Promise.resolve({ id: 1, title: 'S', has_pdf: false, has_midi: false, variants: [], page_tokens: [], bar_coords: [], bar_timings: [] }); } });
  };
  var detailEl = makeEl(); detailEl.hidden = true;
  var expandBtn = makeEl(); expandBtn.setAttribute('aria-expanded', 'false');
  // Simulate two expand clicks via renderSummary
  var asset = { id: 1, title: 'S', has_pdf: false, has_midi: false, variant_count: 0, created_at: 0 };
  var li = lib.renderSummary(asset, '/base', makeBannerEl());
  var header = li.children[0];
  var btn = header.children[0];
  btn._fire('click'); // expand
  await new Promise(function(r) { setTimeout(r, 20); });
  btn._fire('click'); // collapse (should NOT re-fetch)
  await new Promise(function(r) { setTimeout(r, 20); });
  // On second click: collapse happens without a new fetch
  assert.equal(li.children[1].hidden, true);
  delete globalThis.fetch;
});

test('expandAsset_fetches_asset_detail', async function () {
  var fetchedUrl;
  globalThis.fetch = function(url) {
    fetchedUrl = url;
    return Promise.resolve({ ok: false, status: 404, json: function() { return Promise.resolve({ message: 'nf' }); } });
  };
  var detailEl = makeEl(); var expandBtn = makeEl(); expandBtn.setAttribute('aria-expanded', 'false');
  await new Promise(function(r) {
    lib.expandAsset(42, detailEl, expandBtn, '/base', makeBannerEl());
    setTimeout(r, 20);
  });
  assert.equal(fetchedUrl, '/base/42');
  delete globalThis.fetch;
});

test('expandAsset_shows_omr_section_for_pdf_asset', async function () {
  globalThis.fetch = fetchStub(200, { id: 1, title: 'S', has_pdf: true, has_midi: false, variants: [], page_tokens: [], bar_coords: [], bar_timings: [] });
  var omrSectionFound = false;
  var detailEl = makeEl();
  detailEl.appendChild = function(el) {
    if (el.className === 'omr-flow') omrSectionFound = true;
    return el;
  };
  var expandBtn = makeEl(); expandBtn.setAttribute('aria-expanded', 'false');
  await new Promise(function(r) {
    lib.expandAsset(1, detailEl, expandBtn, '/base', makeBannerEl());
    setTimeout(r, 20);
  });
  assert.equal(omrSectionFound, true);
  delete globalThis.fetch;
});

test('expandAsset_no_synthesise_form_for_pdf_asset', async function () {
  // Inline synthesise-form is removed; modal replaces it.
  globalThis.fetch = fetchStub(200, { id: 1, title: 'S', has_pdf: true, has_midi: false, variants: [], page_tokens: [], bar_coords: [], bar_timings: [] });
  var synthFormFound = false;
  var detailEl = makeEl();
  detailEl.appendChild = function(el) {
    if (el.className === 'synthesise-form') synthFormFound = true;
    return el;
  };
  var expandBtn = makeEl(); expandBtn.setAttribute('aria-expanded', 'false');
  await new Promise(function(r) {
    lib.expandAsset(1, detailEl, expandBtn, '/base', makeBannerEl());
    setTimeout(r, 20);
  });
  assert.equal(synthFormFound, false);
  delete globalThis.fetch;
});

test('expandAsset_shows_new_variant_button_for_midi_asset', async function () {
  globalThis.fetch = fetchStub(200, { id: 1, title: 'S', has_pdf: false, has_midi: true, variants: [], page_tokens: [], bar_coords: [], bar_timings: [] });
  var newVariantBtnFound = false;
  var detailEl = makeEl();
  detailEl.appendChild = function(el) {
    if (el.className && el.className.indexOf('new-variant-btn') !== -1) newVariantBtnFound = true;
    return el;
  };
  var expandBtn = makeEl(); expandBtn.setAttribute('aria-expanded', 'false');
  await new Promise(function(r) {
    lib.expandAsset(1, detailEl, expandBtn, '/base', makeBannerEl());
    setTimeout(r, 20);
  });
  assert.equal(newVariantBtnFound, true);
  delete globalThis.fetch;
});

test('expandAsset_no_new_variant_button_for_pdf_only_asset', async function () {
  globalThis.fetch = fetchStub(200, { id: 1, title: 'S', has_pdf: true, has_midi: false, variants: [], page_tokens: [], bar_coords: [], bar_timings: [] });
  var newVariantBtnFound = false;
  var detailEl = makeEl();
  detailEl.appendChild = function(el) {
    if (el.className && el.className.indexOf('new-variant-btn') !== -1) newVariantBtnFound = true;
    return el;
  };
  var expandBtn = makeEl(); expandBtn.setAttribute('aria-expanded', 'false');
  await new Promise(function(r) {
    lib.expandAsset(1, detailEl, expandBtn, '/base', makeBannerEl());
    setTimeout(r, 20);
  });
  assert.equal(newVariantBtnFound, false);
  delete globalThis.fetch;
});

test('expandAsset_shows_inline_error_on_422', async function () {
  globalThis.fetch = fetchStub(422, { message: 'not yours' });
  var bannerEl = makeBannerEl();
  var detailEl = makeEl(); var expandBtn = makeEl(); expandBtn.setAttribute('aria-expanded', 'false');
  await new Promise(function(r) {
    lib.expandAsset(1, detailEl, expandBtn, '/base', bannerEl);
    setTimeout(r, 20);
  });
  assert.ok(detailEl.textContent.length > 0);
  assert.equal(bannerEl.hidden, true);
  delete globalThis.fetch;
});

test('expandAsset_shows_inline_error_on_network_failure', async function () {
  globalThis.fetch = fetchReject('network down');
  var bannerEl = makeBannerEl();
  var detailEl = makeEl(); var expandBtn = makeEl(); expandBtn.setAttribute('aria-expanded', 'false');
  await new Promise(function(r) {
    lib.expandAsset(1, detailEl, expandBtn, '/base', bannerEl);
    setTimeout(r, 20);
  });
  assert.ok(detailEl.textContent.length > 0);
  assert.equal(bannerEl.hidden, true);
  delete globalThis.fetch;
});

test('renderVariantRow_resynthesize_button_calls_synthesise', function () {
  var calledWith = null;
  var variant = { id: 7, label: 'Slow', tempo_pct: 75, transpose_semitones: -2, respect_repeats: true };
  var li = lib.renderVariantRow(1, variant, '/base', makeBannerEl(), function(req) { calledWith = req; });
  // resynth button is the 4th child (after label, meta, play)
  var resynBtn = li.children[3];
  resynBtn._fire('click');
  assert.ok(calledWith !== null);
  assert.equal(calledWith.label, 'Slow');
  assert.equal(calledWith.tempo_pct, 75);
  assert.equal(calledWith.transpose_semitones, -2);
  assert.equal(calledWith.respect_repeats, true);
});

test('renderVariantRow_no_resynth_button_when_no_synthesise_fn', function () {
  var variant = { id: 8, label: 'Full', tempo_pct: 100, transpose_semitones: 0 };
  var li = lib.renderVariantRow(1, variant, '/base', makeBannerEl(), null);
  var hasResynth = li.children.some(function(c) { return c.className === 'variant-resynth-btn'; });
  assert.equal(hasResynth, false, 'WAV-only rows must not expose a re-synthesise button');
});

test('expandAsset_variants_for_wav_only_have_no_resynth_button', async function () {
  globalThis.fetch = fetchStub(200, {
    id: 1, title: 'S', has_pdf: false, has_midi: false,
    variants: [{ id: 10, label: 'Full', tempo_pct: 100, transpose_semitones: 0 }],
    page_tokens: [], bar_coords: [], bar_timings: []
  });
  // Capture the variant list element at createElement time (rows are appended before detailEl.appendChild).
  var capturedVariantList = null;
  var origCreate = globalThis.document.createElement;
  globalThis.document.createElement = function(tag) {
    var el = origCreate(tag);
    if (tag === 'ul') capturedVariantList = el;
    return el;
  };
  var detailEl = makeEl();
  var expandBtn = makeEl(); expandBtn.setAttribute('aria-expanded', 'false');
  await new Promise(function(r) {
    lib.expandAsset(1, detailEl, expandBtn, '/base', makeBannerEl());
    setTimeout(r, 20);
  });
  globalThis.document.createElement = origCreate;
  assert.ok(capturedVariantList !== null, 'expected a variant list to be created');
  assert.equal(capturedVariantList.children.length, 1, 'expected 1 variant row');
  var hasResynth = capturedVariantList.children[0].children.some(function(c) { return c.className === 'variant-resynth-btn'; });
  assert.equal(hasResynth, false, 'WAV-only variant must not have re-synthesise button');
  delete globalThis.fetch;
});

// ---------------------------------------------------------------------------
// Banner tests
// ---------------------------------------------------------------------------

test('show503Banner_unhides_element', function () {
  var bannerEl = makeBannerEl();
  lib.show503Banner(bannerEl);
  assert.equal(bannerEl.hidden, false);
});

test('show503Banner_idempotent', function () {
  var bannerEl = makeBannerEl();
  lib.show503Banner(bannerEl);
  lib.show503Banner(bannerEl);
  assert.equal(bannerEl.hidden, false);
});

test('hide503Banner_hides_element', function () {
  var bannerEl = makeBannerEl();
  bannerEl.hidden = false;
  lib.hide503Banner(bannerEl);
  assert.equal(bannerEl.hidden, true);
});

test('show503Banner_omr_busy_swaps_message', function () {
  var unavailableMsg = makeEl();
  unavailableMsg.hidden = false;
  var busyMsg = makeEl();
  busyMsg.hidden = true;
  var bannerEl = makeBannerEl();
  bannerEl.querySelector = function (sel) {
    if (sel === '.sb-banner-msg--busy') return busyMsg;
    if (sel === '.sb-banner-msg--unavailable') return unavailableMsg;
    return null;
  };
  lib.show503Banner(bannerEl, { code: 'OMR_BUSY' });
  assert.equal(bannerEl.hidden, false);
  assert.equal(busyMsg.hidden, false, 'busy message must be revealed');
  assert.equal(unavailableMsg.hidden, true, 'unavailable message must be hidden');
});

test('show503Banner_other_codes_show_unavailable_message', function () {
  var unavailableMsg = makeEl();
  unavailableMsg.hidden = true;
  var busyMsg = makeEl();
  busyMsg.hidden = false;
  var bannerEl = makeBannerEl();
  bannerEl.querySelector = function (sel) {
    if (sel === '.sb-banner-msg--busy') return busyMsg;
    if (sel === '.sb-banner-msg--unavailable') return unavailableMsg;
    return null;
  };
  lib.show503Banner(bannerEl, { code: 'AUDIVERIS_MISSING' });
  assert.equal(bannerEl.hidden, false);
  assert.equal(busyMsg.hidden, true);
  assert.equal(unavailableMsg.hidden, false);
});

// ---------------------------------------------------------------------------
// VLQ encoding tests
// ---------------------------------------------------------------------------

test('encodeVlq_zero', function () {
  assert.deepEqual(lib.encodeVlq(0), [0x00]);
});

test('encodeVlq_negative_throws', function () {
  assert.throws(function () { lib.encodeVlq(-1); }, RangeError);
});

test('encodeVlq_127', function () {
  assert.deepEqual(lib.encodeVlq(127), [0x7F]);
});

test('encodeVlq_128', function () {
  assert.deepEqual(lib.encodeVlq(128), [0x81, 0x00]);
});

test('encodeVlq_16383', function () {
  assert.deepEqual(lib.encodeVlq(16383), [0xFF, 0x7F]);
});

test('encodeVlq_16384', function () {
  assert.deepEqual(lib.encodeVlq(16384), [0x81, 0x80, 0x00]);
});

test('encodeVlq_4byte_boundary', function () {
  // 2097151 = 0x1FFFFF -> [0xFF, 0xFF, 0x7F] (3 bytes)
  assert.deepEqual(lib.encodeVlq(2097151), [0xFF, 0xFF, 0x7F]);
  // 2097152 = 0x200000 -> [0x81, 0x80, 0x80, 0x00] (4 bytes)
  assert.deepEqual(lib.encodeVlq(2097152), [0x81, 0x80, 0x80, 0x00]);
});

// ---------------------------------------------------------------------------
// serializeMidi — byte-level invariants
// ---------------------------------------------------------------------------

test('serializeMidi_empty_starts_with_MThd', function () {
  var buf = lib.serializeMidi([]);
  assert.equal(buf[0], 0x4D); // M
  assert.equal(buf[1], 0x54); // T
  assert.equal(buf[2], 0x68); // h
  assert.equal(buf[3], 0x64); // d
});

test('serializeMidi_empty_format_type1', function () {
  var buf = lib.serializeMidi([]);
  // bytes 8-9 = format word
  assert.equal(buf[8], 0x00);
  assert.equal(buf[9], 0x01);
});

test('serializeMidi_empty_numtracks_2', function () {
  var buf = lib.serializeMidi([]);
  // bytes 10-11 = numTracks
  assert.equal(buf[10], 0x00);
  assert.equal(buf[11], 0x02);
});

test('serializeMidi_empty_ticks_480_default', function () {
  var buf = lib.serializeMidi([]);
  // bytes 12-13 = ticks/beat
  assert.equal(buf[12], 0x01);
  assert.equal(buf[13], 0xE0); // 480 = 0x01E0
});

test('serializeMidi_empty_tempo_track_has_set_tempo', function () {
  var buf = lib.serializeMidi([]);
  // Tempo MTrk starts at byte 14+8 = 22
  // MTrk header: 4D 54 72 6B at bytes 14..17
  assert.equal(buf[14], 0x4D); // M
  assert.equal(buf[15], 0x54); // T
  assert.equal(buf[16], 0x72); // r
  assert.equal(buf[17], 0x6B); // k
  // Tempo track data starts at byte 22 (after 4-byte length)
  assert.equal(buf[22], 0x00); // delta VLQ
  assert.equal(buf[23], 0xFF); // meta event
  assert.equal(buf[24], 0x51); // set-tempo type
  assert.equal(buf[25], 0x03); // 3 data bytes
});

test('serializeMidi_empty_tempo_track_length_11', function () {
  var buf = lib.serializeMidi([]);
  // Tempo track chunk length at bytes 18-21
  var len = (buf[18] << 24) | (buf[19] << 16) | (buf[20] << 8) | buf[21];
  assert.equal(len, 11);
});

test('serializeMidi_empty_note_track_length_4', function () {
  var buf = lib.serializeMidi([]);
  // Note MTrk header starts after tempo chunk: 14 + 8 + 11 = 33
  var noteHdrStart = 33;
  assert.equal(buf[noteHdrStart], 0x4D);
  assert.equal(buf[noteHdrStart + 1], 0x54);
  assert.equal(buf[noteHdrStart + 2], 0x72);
  assert.equal(buf[noteHdrStart + 3], 0x6B);
  var len = (buf[noteHdrStart + 4] << 24) | (buf[noteHdrStart + 5] << 16) |
            (buf[noteHdrStart + 6] << 8) | buf[noteHdrStart + 7];
  assert.equal(len, 4); // just end-of-track: 00 FF 2F 00
});

test('serializeMidi_tempo_60bpm_encodes_1000000_micros', function () {
  var buf = lib.serializeMidi([], { bpm: 60 });
  // microsPerBeat = 1000000 = 0x0F4240
  assert.equal(buf[26], 0x0F);
  assert.equal(buf[27], 0x42);
  assert.equal(buf[28], 0x40);
});

test('serializeMidi_both_tracks_end_with_end_of_track', function () {
  var buf = lib.serializeMidi([]);
  // Tempo track end-of-track: at bytes 29-32 (22+7 = 29)
  assert.equal(buf[29], 0x00);
  assert.equal(buf[30], 0xFF);
  assert.equal(buf[31], 0x2F);
  assert.equal(buf[32], 0x00);
  // Note track end-of-track: at bytes 41-44 (33+8 = 41 start of data)
  assert.equal(buf[41], 0x00);
  assert.equal(buf[42], 0xFF);
  assert.equal(buf[43], 0x2F);
  assert.equal(buf[44], 0x00);
});

test('serializeMidi_delta_tick_500ms_120bpm_480tpb', function () {
  // 500ms at 120 BPM = 1 beat = 480 ticks
  var events = [{ elapsedMs: 500, type: 'note_on', channel: 0, data1: 60, data2: 80 }];
  var buf = lib.serializeMidi(events, { bpm: 120, ticksPerBeat: 480 });
  // Note track data starts at noteHdrStart + 8 = 41
  var noteDataStart = 41;
  // VLQ for 480: 480 = 0x1E0 -> [0x83, 0x60]
  assert.equal(buf[noteDataStart], 0x83);
  assert.equal(buf[noteDataStart + 1], 0x60);
  assert.equal(buf[noteDataStart + 2], 0x90); // note_on ch0
  assert.equal(buf[noteDataStart + 3], 60);   // middle C
  assert.equal(buf[noteDataStart + 4], 80);   // velocity
});

test('serializeMidi_default_opts_same_as_explicit', function () {
  var evs = [{ elapsedMs: 100, type: 'note_on', channel: 0, data1: 64, data2: 64 }];
  var a = lib.serializeMidi(evs);
  var b = lib.serializeMidi(evs, { ticksPerBeat: 480, bpm: 120 });
  assert.equal(a.length, b.length);
  for (var i = 0; i < a.length; i++) assert.equal(a[i], b[i]);
});

// ---------------------------------------------------------------------------
// serializeMidi — guards
// ---------------------------------------------------------------------------

test('serializeMidi_throws_on_bpm_zero', function () {
  assert.throws(function () { lib.serializeMidi([], { bpm: 0 }); }, RangeError);
});

test('serializeMidi_throws_on_bpm_negative', function () {
  assert.throws(function () { lib.serializeMidi([], { bpm: -1 }); }, RangeError);
});

test('serializeMidi_throws_on_ticksPerBeat_zero', function () {
  assert.throws(function () { lib.serializeMidi([], { ticksPerBeat: 0 }); }, RangeError);
});

test('serializeMidi_throws_on_ticksPerBeat_negative', function () {
  assert.throws(function () { lib.serializeMidi([], { ticksPerBeat: -1 }); }, RangeError);
});

test('serializeMidi_throws_on_ticksPerBeat_above_ppq_limit', function () {
  assert.throws(function () { lib.serializeMidi([], { ticksPerBeat: 32768 }); }, RangeError);
});

test('serializeMidi_accepts_ticksPerBeat_32767', function () {
  var buf = lib.serializeMidi([], { ticksPerBeat: 32767 });
  assert.equal(buf[12], 0x7F);
  assert.equal(buf[13], 0xFF);
});

test('serializeMidi_negative_elapsedMs_clamped_to_tick_0', function () {
  var evNeg = [{ elapsedMs: -500, type: 'note_on', channel: 0, data1: 60, data2: 64 }];
  var evZero = [{ elapsedMs: 0, type: 'note_on', channel: 0, data1: 60, data2: 64 }];
  var a = lib.serializeMidi(evNeg);
  var b = lib.serializeMidi(evZero);
  assert.equal(a.length, b.length);
  for (var i = 0; i < a.length; i++) assert.equal(a[i], b[i]);
});

// ---------------------------------------------------------------------------
// handleMidiMessage — filter and normalization
// ---------------------------------------------------------------------------

function makeMidiState() {
  return {
    recording: true,
    captureStart: 0,
    events: [],
    heldNotes: {},
    port: { onmidimessage: null },
    noteDisplayEl: null,
    statusEl: null,
  };
}

function midiEvt(bytes, timeStamp) {
  return { data: new Uint8Array(bytes), timeStamp: timeStamp || 0 };
}

test('handleMidiMessage_note_on_pushed_and_held', function () {
  var state = makeMidiState();
  var result = lib.handleMidiMessage(state, midiEvt([0x90, 60, 80]));
  assert.equal(result, 'pushed');
  assert.equal(state.events.length, 1);
  assert.equal(state.events[0].type, 'note_on');
  assert.equal(state.events[0].data1, 60);
  assert.equal(state.heldNotes[60], true);
});

test('handleMidiMessage_note_off_pushed_and_released', function () {
  var state = makeMidiState();
  state.heldNotes[60] = true;
  var result = lib.handleMidiMessage(state, midiEvt([0x80, 60, 0]));
  assert.equal(result, 'pushed');
  assert.equal(state.events[0].type, 'note_off');
  assert.equal(state.heldNotes[60], undefined);
});

test('handleMidiMessage_note_on_velocity_zero_normalised_to_note_off', function () {
  var state = makeMidiState();
  state.heldNotes[60] = true;
  lib.handleMidiMessage(state, midiEvt([0x90, 60, 0]));
  assert.equal(state.events[0].type, 'note_off');
  assert.equal(state.heldNotes[60], undefined);
});

test('handleMidiMessage_control_change_pushed', function () {
  var state = makeMidiState();
  var result = lib.handleMidiMessage(state, midiEvt([0xB0, 64, 127]));
  assert.equal(result, 'pushed');
  assert.equal(state.events[0].type, 'control_change');
});

test('handleMidiMessage_program_change_ignored', function () {
  var state = makeMidiState();
  var result = lib.handleMidiMessage(state, midiEvt([0xC0, 40, 0]));
  assert.equal(result, 'ignored');
  assert.equal(state.events.length, 0);
});

test('handleMidiMessage_sysex_ignored', function () {
  var state = makeMidiState();
  var result = lib.handleMidiMessage(state, midiEvt([0xF0, 0x7E, 0xF7]));
  assert.equal(result, 'ignored');
  assert.equal(state.events.length, 0);
});

test('handleMidiMessage_clock_ignored', function () {
  var state = makeMidiState();
  var result = lib.handleMidiMessage(state, midiEvt([0xF8]));
  assert.equal(result, 'ignored');
  assert.equal(state.events.length, 0);
});

test('handleMidiMessage_not_recording_ignored', function () {
  var state = makeMidiState();
  state.recording = false;
  var result = lib.handleMidiMessage(state, midiEvt([0x90, 60, 80]));
  assert.equal(result, 'ignored');
  assert.equal(state.events.length, 0);
});

test('handleMidiMessage_elapsed_ms_computed_from_captureStart', function () {
  var state = makeMidiState();
  state.captureStart = 1000;
  lib.handleMidiMessage(state, midiEvt([0x90, 60, 80], 1500));
  assert.equal(state.events[0].elapsedMs, 500);
});

test('handleMidiMessage_note_display_updated_on_held', function () {
  var displayEl = makeEl();
  var state = makeMidiState();
  state.noteDisplayEl = displayEl;
  lib.handleMidiMessage(state, midiEvt([0x90, 60, 80])); // C4
  assert.ok(displayEl.textContent.indexOf('C4') !== -1);
  lib.handleMidiMessage(state, midiEvt([0x80, 60, 0]));  // release
  assert.ok(displayEl.textContent.indexOf('C4') === -1);
});

test('handleMidiMessage_cap_10000_stops_recording', function () {
  var state = makeMidiState();
  var sentinelHandler = function () {};
  state.port.onmidimessage = sentinelHandler; // pre-set to non-null so detachment is verifiable
  for (var i = 0; i < 10000; i++) {
    state.events.push({ elapsedMs: i, type: 'note_on', channel: 0, data1: 60, data2: 80 });
  }
  var result = lib.handleMidiMessage(state, midiEvt([0x90, 62, 80]));
  assert.equal(result, 'capped');
  assert.equal(state.recording, false);
  assert.equal(state.events.length, 10000); // cap-triggering event NOT pushed
  assert.notEqual(state.port.onmidimessage, sentinelHandler); // handler detached
  assert.equal(state.port.onmidimessage, null);
});

test('handleMidiMessage_cap_shows_status_message', function () {
  var state = makeMidiState();
  var statusEl = makeEl();
  state.statusEl = statusEl;
  for (var i = 0; i < 10000; i++) {
    state.events.push({ elapsedMs: i, type: 'note_on', channel: 0, data1: 60, data2: 80 });
  }
  lib.handleMidiMessage(state, midiEvt([0x90, 62, 80]));
  assert.ok(statusEl.textContent.indexOf('limit') !== -1, 'status should mention limit');
});

// ---------------------------------------------------------------------------
// initMidiRecording — degradation
// ---------------------------------------------------------------------------

test('initMidiRecording_shows_unavailable_when_no_provider', function () {
  var noteEl = makeEl(); noteEl.hidden = true;
  var savedGetEl = globalThis.document.getElementById;
  globalThis.document.getElementById = function (id) {
    if (id === 'midi-unavailable-note') return noteEl;
    return null;
  };
  try {
    lib.initMidiRecording(null, null);
    assert.equal(noteEl.hidden, false);
  } finally {
    globalThis.document.getElementById = savedGetEl;
  }
});

test('initMidiRecording_shows_unavailable_on_rejected_promise', async function () {
  var noteEl = makeEl(); noteEl.hidden = true;
  var savedGetEl = globalThis.document.getElementById;
  globalThis.document.getElementById = function (id) {
    if (id === 'midi-unavailable-note') return noteEl;
    return null;
  };
  var rejectingProvider = function () { return Promise.reject(new Error('permission denied')); };
  try {
    lib.initMidiRecording(null, rejectingProvider);
    await new Promise(function (r) { setTimeout(r, 20); });
    assert.equal(noteEl.hidden, false);
  } finally {
    globalThis.document.getElementById = savedGetEl;
  }
});

test('initMidiRecording_reveals_section_on_access_with_port', async function () {
  var sectionEl = makeEl(); sectionEl.hidden = true;
  var mockPort = { id: 'p1', name: 'Piano', onmidimessage: null };
  var mockInputs = new Map([['p1', mockPort]]);
  var successProvider = function () {
    return Promise.resolve({ inputs: mockInputs, onstatechange: null });
  };
  var savedGetEl = globalThis.document.getElementById;
  globalThis.document.getElementById = function (id) {
    if (id === 'midi-record-section') return sectionEl;
    if (id === 'midi-device-row') return null;
    if (id === 'midi-device-select') return null;
    return null;
  };
  try {
    lib.initMidiRecording(null, successProvider);
    await new Promise(function (r) { setTimeout(r, 20); });
    assert.equal(sectionEl.hidden, false);
  } finally {
    globalThis.document.getElementById = savedGetEl;
  }
});

// ---------------------------------------------------------------------------
// Device picker XSS guard
// ---------------------------------------------------------------------------

test('initMidiRecording_device_picker_uses_textContent', async function () {
  var optionTextContent = null;
  var mockPort1 = { id: 'p1', name: '<script>alert(1)</script>', onmidimessage: null };
  var mockPort2 = { id: 'p2', name: 'Piano 2', onmidimessage: null };
  var mockInputs = new Map([['p1', mockPort1], ['p2', mockPort2]]);
  var provider = function () {
    return Promise.resolve({ inputs: mockInputs, onstatechange: null });
  };
  var appendedTexts = [];
  var deviceSelect = makeEl();
  deviceSelect.replaceChildren = function () { appendedTexts = []; };
  deviceSelect.appendChild = function (opt) {
    if (opt.textContent != null) appendedTexts.push(opt.textContent);
  };
  var savedGetEl = globalThis.document.getElementById;
  globalThis.document.getElementById = function (id) {
    if (id === 'midi-record-section') return makeEl();
    if (id === 'midi-device-row') { var el = makeEl(); el.hidden = true; return el; }
    if (id === 'midi-device-select') return deviceSelect;
    return null;
  };
  try {
    lib.initMidiRecording(null, provider);
    await new Promise(function (r) { setTimeout(r, 20); });
    // XSS string stored as literal text, not parsed as HTML
    assert.ok(appendedTexts.indexOf('<script>alert(1)</script>') !== -1);
  } finally {
    globalThis.document.getElementById = savedGetEl;
  }
});

// ---------------------------------------------------------------------------
// startUpload — no-onSuccess regression
// ---------------------------------------------------------------------------

test('startUpload_no_onSuccess_completes_without_error', async function () {
  globalThis.fetch = fetchStub(201, { id: 42, title: 'T', kind: 'midi' });
  var progressEl = makeEl(); progressEl.hidden = true;
  var errorEl = makeEl(); errorEl.hidden = true;
  var uploadBtn = makeEl();
  var loadCalled = false;
  await new Promise(function (resolve) {
    lib.startUpload({
      files: [{ type: 'audio/midi' }],
      title: 'T',
      uploadBtn: uploadBtn,
      progressEl: progressEl,
      errorEl: errorEl,
      BASE: '/base',
      loadAssets: function () { loadCalled = true; resolve(); },
      listEl: makeEl(), emptyEl: makeEl(), assetsErrorEl: makeEl(), bannerEl: makeBannerEl(),
      // no onSuccess
    });
  });
  assert.equal(loadCalled, true);
  assert.equal(errorEl.hidden, true);
  delete globalThis.fetch;
});

// ---------------------------------------------------------------------------
// serializeMidi — multi-event relative delta encoding
// ---------------------------------------------------------------------------

test('serializeMidi_multi_event_uses_relative_delta_ticks', function () {
  // Two events at 500ms and 1000ms with 120 BPM, 480 tpb.
  // Event 0: absolute tick = 480, delta = 480
  // Event 1: absolute tick = 960, delta = 480 (relative to event 0)
  // VLQ for 480: [0x83, 0x60]
  var events = [
    { elapsedMs: 500, type: 'note_on', channel: 0, data1: 60, data2: 80 },
    { elapsedMs: 1000, type: 'note_off', channel: 0, data1: 60, data2: 0 },
  ];
  var buf = lib.serializeMidi(events, { bpm: 120, ticksPerBeat: 480 });
  // Note track data starts at byte 41 (14 header + 8 MTrk + 11 tempo = 33; + 8 MTrk = 41)
  var noteDataStart = 41;
  // Event 0: VLQ(480) = [0x83, 0x60], status 0x90, note 60, vel 80
  assert.equal(buf[noteDataStart + 0], 0x83);
  assert.equal(buf[noteDataStart + 1], 0x60);
  assert.equal(buf[noteDataStart + 2], 0x90);
  // Event 1: VLQ(480) = [0x83, 0x60] (relative, not 960), status 0x80, note 60, vel 0
  assert.equal(buf[noteDataStart + 5], 0x83);
  assert.equal(buf[noteDataStart + 6], 0x60);
  assert.equal(buf[noteDataStart + 7], 0x80);
});

// ---------------------------------------------------------------------------
// initMidiRecording — onstatechange hotplug
// ---------------------------------------------------------------------------

test('initMidiRecording_onstatechange_reveals_section_when_port_appears', async function () {
  var sectionEl = makeEl(); sectionEl.hidden = true;
  var savedGetEl = globalThis.document.getElementById;
  globalThis.document.getElementById = function (id) {
    if (id === 'midi-record-section') return sectionEl;
    if (id === 'midi-device-row') return null;
    if (id === 'midi-device-select') return null;
    return null;
  };

  var capturedStateChange = null;
  var mockPort = { id: 'p1', name: 'Piano', onmidimessage: null };
  var mockInputsEmpty = new Map();
  var mockInputsWithPort = new Map([['p1', mockPort]]);
  var currentInputs = mockInputsEmpty;

  var mockAccess = {
    get inputs() { return currentInputs; },
    set onstatechange(fn) { capturedStateChange = fn; },
  };

  var provider = function () { return Promise.resolve(mockAccess); };
  try {
    lib.initMidiRecording(null, provider);
    await new Promise(function (r) { setTimeout(r, 20); });

    // Section still hidden — no ports yet
    assert.equal(sectionEl.hidden, true);

    // Device plugged in: update inputs and fire onstatechange
    currentInputs = mockInputsWithPort;
    if (capturedStateChange) capturedStateChange({});
    assert.equal(sectionEl.hidden, false);
  } finally {
    globalThis.document.getElementById = savedGetEl;
  }
});

// ---------------------------------------------------------------------------
// renderSummary — pendingAutoExpandId auto-expand
// ---------------------------------------------------------------------------

test('renderSummary_auto_expands_when_pendingAutoExpandId_matches', async function () {
  var expandFetchCalled = false;
  globalThis.fetch = function (url) {
    if (url.indexOf('/42') !== -1) {
      expandFetchCalled = true;
      return Promise.resolve({ ok: false, status: 404, json: function () { return Promise.resolve({ message: 'nf' }); } });
    }
    return Promise.resolve({ ok: true, status: 200, json: function () { return Promise.resolve([]); } });
  };

  lib._setPendingAutoExpandId(42);
  var asset = { id: 42, title: 'Test', has_pdf: false, has_midi: true, variant_count: 0, created_at: 0 };
  var li = lib.renderSummary(asset, '/base', makeBannerEl());

  // The detail element should be shown (auto-expanded)
  var header = li.children[0];
  var expandBtn = header.children[0];
  assert.equal(expandBtn._attrs['aria-expanded'], 'true');
  assert.equal(li.children[2].hidden, false);

  await new Promise(function (r) { setTimeout(r, 20); });
  assert.equal(expandFetchCalled, true);

  // pendingAutoExpandId should be cleared
  // A second renderSummary for same id should NOT auto-expand
  var li2 = lib.renderSummary(asset, '/base', makeBannerEl());
  var header2 = li2.children[0];
  var expandBtn2 = header2.children[0];
  assert.equal(expandBtn2._attrs['aria-expanded'], 'false');

  delete globalThis.fetch;
});

test('renderSummary_does_not_auto_expand_non_matching_id', function () {
  lib._setPendingAutoExpandId(99);
  var asset = { id: 42, title: 'T', has_pdf: false, has_midi: true, variant_count: 0, created_at: 0 };
  var li = lib.renderSummary(asset, '/base', makeBannerEl());
  var expandBtn = li.children[0].children[0];
  assert.equal(expandBtn._attrs['aria-expanded'], 'false');
  assert.equal(li.children[2].hidden, true);
  lib._setPendingAutoExpandId(null); // cleanup
});

// ---------------------------------------------------------------------------
// Session state isolation — second recording starts clean
// ---------------------------------------------------------------------------

test('handleMidiMessage_second_session_state_is_independent', function () {
  // First session: press C4, hold it
  var state1 = {
    recording: true, captureStart: 0, events: [], heldNotes: {},
    port: { onmidimessage: null }, noteDisplayEl: null, statusEl: null,
  };
  lib.handleMidiMessage(state1, midiEvt([0x90, 60, 80]));
  assert.equal(state1.events.length, 1);
  assert.equal(state1.heldNotes[60], true);

  // Second session: fresh state — no bleed-through from first session
  var state2 = {
    recording: true, captureStart: 0, events: [], heldNotes: {},
    port: { onmidimessage: null }, noteDisplayEl: null, statusEl: null,
  };
  lib.handleMidiMessage(state2, midiEvt([0x90, 62, 80]));
  assert.equal(state2.events.length, 1);
  assert.equal(state2.events[0].data1, 62);
  assert.equal(state2.heldNotes[62], true);
  assert.equal(state2.heldNotes[60], undefined); // no bleed from session 1
  assert.equal(state1.events.length, 1); // session 1 unchanged
});

test('stopMidiCapture_returns_events_and_clears_module_state', function () {
  // stopMidiCapture calls document.getElementById for UI elements; mock it safely.
  var savedGetEl = globalThis.document.getElementById;
  globalThis.document.getElementById = function () { return null; };
  var events = lib.stopMidiCapture(); // idempotent when not recording
  assert.ok(Array.isArray(events));
  globalThis.document.getElementById = savedGetEl;
});

// ---------------------------------------------------------------------------
// Lifecycle integration — start → capture → stop roundtrip
// ---------------------------------------------------------------------------

test('startMidiCapture_stopMidiCapture_full_capture_roundtrip', async function () {
  var mockPort = { id: 'p1', name: 'Piano', onmidimessage: null };
  var mockInputs = new Map([['p1', mockPort]]);
  var provider = function () {
    return Promise.resolve({ inputs: mockInputs, onstatechange: null });
  };
  var savedGetEl = globalThis.document.getElementById;
  globalThis.document.getElementById = function () { return null; };
  try {
    lib.initMidiRecording(null, provider);
    await new Promise(function (r) { setTimeout(r, 20); });

    lib.startMidiCapture();
    assert.ok(mockPort.onmidimessage !== null, 'port handler wired after startMidiCapture');

    // Simulate one MIDI note_on event through the actual wired handler.
    mockPort.onmidimessage({ data: new Uint8Array([0x90, 60, 80]), timeStamp: 500 });

    var events = lib.stopMidiCapture();
    assert.equal(events.length, 1, 'stopMidiCapture returns the captured event');
    assert.equal(events[0].type, 'note_on');
    assert.equal(events[0].data1, 60);
    assert.equal(mockPort.onmidimessage, null, 'port handler detached after stop');

    // Second stop returns empty — state was cleared.
    var events2 = lib.stopMidiCapture();
    assert.equal(events2.length, 0, 'second stopMidiCapture returns empty after state cleared');
  } finally {
    globalThis.document.getElementById = savedGetEl;
  }
});

// ---------------------------------------------------------------------------
// Share modal tests (Sprint 35)
// ---------------------------------------------------------------------------

// Helper: make a share modal DOM environment and reset share state.
function makeShareModalEnv() {
  var elMap = {};
  function makeDialogEl() {
    var el = makeEl();
    el.open = false;
    el.showModal = function () { el.open = true; el.hidden = false; };
    el.close = function () { el.open = false; el.hidden = true; };
    return el;
  }
  elMap['share-modal'] = makeDialogEl();
  elMap['share-modal-title'] = makeEl();
  elMap['share-modal-body'] = makeEl();
  elMap['share-modal-status'] = makeEl();
  elMap['share-modal-save'] = makeEl();
  elMap['share-modal-cancel'] = makeEl();
  var savedGetEl = globalThis.document.getElementById;
  globalThis.document.getElementById = function (id) { return elMap[id] || null; };
  var savedQS = globalThis.document.querySelector;
  globalThis.document.querySelector = function (sel) { return null; };
  lib._resetShareModal();
  lib._setStudentsBase('/teach/test/students');
  return {
    elMap: elMap,
    restore: function () {
      globalThis.document.getElementById = savedGetEl;
      globalThis.document.querySelector = savedQS;
      lib._resetShareModal();
      lib._setStudentsBase('');
    },
  };
}

function settle(n) {
  n = n || 4;
  var p = Promise.resolve();
  for (var i = 0; i < n; i++) {
    p = p.then(function () { return new Promise(function (r) { setImmediate(r); }); });
  }
  return p;
}

test('renderSummary_badge_hidden_when_share_count_zero', function () {
  var asset = { id: 1, title: 'Song', has_pdf: true, has_midi: false, variant_count: 0, share_count: 0, created_at: 0 };
  var li = lib.renderSummary(asset, '/base', makeBannerEl());
  var foundBadge = null;
  function walk(node) {
    if (!node || typeof node !== 'object') return;
    if (node.getAttribute && node.getAttribute('data-share-badge') === '1') { foundBadge = node; }
    (node.children || []).forEach(walk);
  }
  walk(li);
  assert.ok(foundBadge !== null, 'share badge element must be rendered');
  assert.equal(foundBadge.hidden, true, 'share badge must be hidden when share_count = 0');
});

test('renderSummary_badge_visible_with_correct_count', function () {
  var asset = { id: 2, title: 'Piece', has_pdf: true, has_midi: false, variant_count: 0, share_count: 3, created_at: 0 };
  var li = lib.renderSummary(asset, '/base', makeBannerEl());
  var foundBadge = null;
  function walk(node) {
    if (!node || typeof node !== 'object') return;
    if (node.getAttribute && node.getAttribute('data-share-badge') === '2') { foundBadge = node; }
    (node.children || []).forEach(walk);
  }
  walk(li);
  assert.ok(foundBadge !== null, 'share badge must be rendered');
  assert.equal(foundBadge.hidden, false, 'share badge must be visible when share_count > 0');
  assert.ok(foundBadge.textContent.indexOf('3') !== -1, 'badge text must include the count');
  assert.ok(foundBadge.textContent.indexOf('student') !== -1, 'badge text must include "student"');
});

test('initShareModal_cancel_button_closes_dialog', function () {
  var env = makeShareModalEnv();
  lib.initShareModal();
  assert.equal(env.elMap['share-modal'].open, false, 'dialog starts closed');
  env.elMap['share-modal'].showModal();
  assert.equal(env.elMap['share-modal'].open, true, 'dialog opened');
  env.elMap['share-modal-cancel']._fire('click');
  assert.equal(env.elMap['share-modal'].open, false, 'cancel button closes dialog');
  env.restore();
});

test('initShareModal_save_button_calls_saveShareModal', async function () {
  var env = makeShareModalEnv();
  lib.initShareModal();
  // saveShareModal is a no-op when _shareModalAssetId is null — no fetch needed.
  var fetchCalled = false;
  var savedFetch = globalThis.fetch;
  globalThis.fetch = function () { fetchCalled = true; return Promise.resolve({ ok: true, json: function () { return Promise.resolve({}); } }); };
  env.elMap['share-modal-save']._fire('click');
  await settle(2);
  assert.equal(fetchCalled, false, 'save on null state must be no-op (no fetch)');
  globalThis.fetch = savedFetch;
  env.restore();
});

test('initShareModal_escape_key_fires_cancel_event', function () {
  var env = makeShareModalEnv();
  lib.initShareModal();
  env.elMap['share-modal'].showModal();
  assert.equal(env.elMap['share-modal'].open, true);
  env.elMap['share-modal']._fire('cancel');
  assert.equal(env.elMap['share-modal'].open, false, 'cancel event (Escape) closes dialog');
  env.restore();
});

test('openShareModal_renders_checkbox_per_student', async function () {
  var env = makeShareModalEnv();
  var studentsResp = { students: [
    { student_id: 1, display_name: 'Alice', email: 'a@test.com' },
    { student_id: 2, display_name: 'Bob', email: 'b@test.com' },
  ]};
  var sharesResp = [];
  globalThis.fetch = function (url) {
    if (url.indexOf('/students') !== -1) return Promise.resolve({ ok: true, json: function () { return Promise.resolve(studentsResp); } });
    return Promise.resolve({ ok: true, json: function () { return Promise.resolve(sharesResp); } });
  };
  lib.openShareModal(10, 'Test Asset', '/teach/r/library/assets');
  await settle(6);
  var checkboxes = [];
  function walk(node) {
    if (!node || typeof node !== 'object') return;
    if (node.type === 'checkbox') checkboxes.push(node);
    (node.children || []).forEach(walk);
  }
  walk(env.elMap['share-modal-body']);
  assert.equal(checkboxes.length, 2, 'one checkbox per student');
  delete globalThis.fetch;
  env.restore();
});

test('openShareModal_preticks_shared_students', async function () {
  var env = makeShareModalEnv();
  var studentsResp = { students: [
    { student_id: 1, display_name: 'Alice', email: 'a@test.com' },
    { student_id: 2, display_name: 'Bob', email: 'b@test.com' },
  ]};
  var sharesResp = [{ student_id: 1 }]; // student 1 already shared
  globalThis.fetch = function (url) {
    if (url.indexOf('/students') !== -1) return Promise.resolve({ ok: true, json: function () { return Promise.resolve(studentsResp); } });
    return Promise.resolve({ ok: true, json: function () { return Promise.resolve(sharesResp); } });
  };
  lib.openShareModal(11, 'Test', '/teach/r/library/assets');
  await settle(6);
  var checkboxes = [];
  function walk(node) {
    if (!node || typeof node !== 'object') return;
    if (node.type === 'checkbox') checkboxes.push(node);
    (node.children || []).forEach(walk);
  }
  walk(env.elMap['share-modal-body']);
  assert.equal(checkboxes.length, 2, 'two checkboxes');
  var checkedIds = checkboxes.filter(function (cb) { return cb.checked; }).map(function (cb) { return Number(cb.value); });
  assert.ok(checkedIds.indexOf(1) !== -1, 'student 1 must be pre-ticked');
  var uncheckedIds = checkboxes.filter(function (cb) { return !cb.checked; }).map(function (cb) { return Number(cb.value); });
  assert.ok(uncheckedIds.indexOf(2) !== -1, 'student 2 must be unticked');
  delete globalThis.fetch;
  env.restore();
});

test('openShareModal_empty_state_when_no_students', async function () {
  var env = makeShareModalEnv();
  globalThis.fetch = function (url) {
    if (url.indexOf('/students') !== -1) return Promise.resolve({ ok: true, json: function () { return Promise.resolve({ students: [] }); } });
    return Promise.resolve({ ok: true, json: function () { return Promise.resolve([]); } });
  };
  lib.openShareModal(12, 'Empty', '/teach/r/library/assets');
  await settle(6);
  var found = false;
  function walk(node) {
    if (!node || typeof node !== 'object') return;
    if (typeof node.textContent === 'string' && node.textContent.indexOf('No active students') !== -1) found = true;
    (node.children || []).forEach(walk);
  }
  walk(env.elMap['share-modal-body']);
  assert.ok(found, 'empty state message must appear when no students');
  delete globalThis.fetch;
  env.restore();
});

test('openShareModal_shows_error_when_fetch_fails', async function () {
  var env = makeShareModalEnv();
  globalThis.fetch = function () { return Promise.reject(new Error('network fail')); };
  lib.openShareModal(13, 'Fail', '/teach/r/library/assets');
  await settle(6);
  var bodyText = env.elMap['share-modal-body'].textContent;
  assert.ok(bodyText.indexOf('Could not load') !== -1, 'error message must appear in modal body');
  delete globalThis.fetch;
  env.restore();
});

test('openShareModal_title_set_via_textContent', async function () {
  var env = makeShareModalEnv();
  globalThis.fetch = function () { return Promise.resolve({ ok: true, json: function () { return Promise.resolve({ students: [] }); } }); };
  lib.openShareModal(14, 'My <Script> Title', '/teach/r/library/assets');
  await settle(2);
  assert.ok(env.elMap['share-modal-title'].textContent.indexOf('My <Script> Title') !== -1, 'title must be set via textContent');
  delete globalThis.fetch;
  env.restore();
});

test('openShareModal_student_name_rendered_via_textContent_not_innerHTML', async function () {
  var env = makeShareModalEnv();
  var payload = '<img src=x onerror="globalThis._xss_share=true">';
  globalThis._xss_share = false;
  var studentsResp = { students: [{ student_id: 99, display_name: payload, email: 'xss@test.com' }] };
  globalThis.fetch = function (url) {
    if (url.indexOf('/students') !== -1) return Promise.resolve({ ok: true, json: function () { return Promise.resolve(studentsResp); } });
    return Promise.resolve({ ok: true, json: function () { return Promise.resolve([]); } });
  };
  lib.openShareModal(15, 'T', '/teach/r/library/assets');
  await settle(6);
  assert.equal(globalThis._xss_share, false, 'XSS payload in student name must not execute');
  var found = false;
  function walk(node) {
    if (!node || typeof node !== 'object') return;
    if (node.textContent === payload) found = true;
    (node.children || []).forEach(walk);
  }
  walk(env.elMap['share-modal-body']);
  assert.ok(found, 'XSS payload must appear as raw textContent');
  delete globalThis.fetch;
  env.restore();
});

test('saveShareModal_calls_batch_post_for_newly_ticked', async function () {
  var env = makeShareModalEnv();
  // Set up state: 1 student, none originally shared.
  var studentsResp = { students: [{ student_id: 5, display_name: 'New Share', email: 'ns@test.com' }] };
  var postCalled = false;
  globalThis.fetch = function (url, opts) {
    if (url.indexOf('/students') !== -1 && (!opts || !opts.method)) return Promise.resolve({ ok: true, json: function () { return Promise.resolve(studentsResp); } });
    if (opts && opts.method === 'POST' && url.indexOf('/shares') !== -1) {
      postCalled = true;
      return Promise.resolve({ ok: true, json: function () { return Promise.resolve({}); } });
    }
    if (url.indexOf('/shares') !== -1 && (!opts || !opts.method)) return Promise.resolve({ ok: true, json: function () { return Promise.resolve([]); } });
    return Promise.resolve({ ok: true, json: function () { return Promise.resolve({}); } });
  };
  lib.openShareModal(20, 'Test', '/teach/r/library/assets');
  await settle(6);
  // Tick the checkbox.
  var checkboxes = [];
  function findCbs(node) {
    if (!node || typeof node !== 'object') return;
    if (node.type === 'checkbox') checkboxes.push(node);
    (node.children || []).forEach(findCbs);
  }
  findCbs(env.elMap['share-modal-body']);
  assert.equal(checkboxes.length, 1, 'one checkbox');
  checkboxes[0].checked = true;
  // Override querySelectorAll to return the checkbox.
  env.elMap['share-modal-body'].querySelectorAll = function () { return checkboxes; };
  lib.saveShareModal();
  await settle(6);
  assert.ok(postCalled, 'POST must be called for newly ticked student');
  delete globalThis.fetch;
  env.restore();
});

test('saveShareModal_no_op_when_no_changes_skips_request_and_closes', async function () {
  var env = makeShareModalEnv();
  var studentsResp = { students: [{ student_id: 7, display_name: 'Alice', email: 'a@test.com' }] };
  var fetchCount = 0;
  globalThis.fetch = function (url, opts) {
    fetchCount++;
    if (url.indexOf('/students') !== -1 && (!opts || !opts.method)) return Promise.resolve({ ok: true, json: function () { return Promise.resolve(studentsResp); } });
    if (url.indexOf('/shares') !== -1 && (!opts || !opts.method)) return Promise.resolve({ ok: true, json: function () { return Promise.resolve([{ student_id: 7 }]); } });
    return Promise.resolve({ ok: true, json: function () { return Promise.resolve({}); } });
  };
  lib.openShareModal(21, 'T', '/teach/r/library/assets');
  await settle(6);
  var baseCount = fetchCount;
  // Pretick matches originalShareIds (student 7 checked → same as original).
  var checkboxes = [];
  function findCbs(node) {
    if (!node || typeof node !== 'object') return;
    if (node.type === 'checkbox') checkboxes.push(node);
    (node.children || []).forEach(findCbs);
  }
  findCbs(env.elMap['share-modal-body']);
  // checkboxes[0] should already be checked (student_id=7 in shares).
  env.elMap['share-modal-body'].querySelectorAll = function () { return checkboxes; };
  var dialogWasClosed = false;
  var origClose = env.elMap['share-modal'].close;
  env.elMap['share-modal'].close = function () { dialogWasClosed = true; origClose.call(env.elMap['share-modal']); };
  lib.saveShareModal();
  await settle(4);
  assert.equal(fetchCount - baseCount, 0, 'no new fetch must be made when nothing changed');
  assert.ok(dialogWasClosed, 'dialog must close on no-op save');
  delete globalThis.fetch;
  env.restore();
});

test('saveShareModal_calls_delete_for_unticked', async function () {
  var env = makeShareModalEnv();
  var studentsResp = { students: [{ student_id: 3, display_name: 'Bob', email: 'b@test.com' }] };
  var deleteCalled = false;
  globalThis.fetch = function (url, opts) {
    if (url.indexOf('/students') !== -1 && (!opts || !opts.method)) return Promise.resolve({ ok: true, json: function () { return Promise.resolve(studentsResp); } });
    if (url.indexOf('/shares') !== -1 && (!opts || !opts.method)) return Promise.resolve({ ok: true, json: function () { return Promise.resolve([{ student_id: 3 }]); } });
    if (opts && opts.method === 'DELETE') { deleteCalled = true; return Promise.resolve({ ok: true, json: function () { return Promise.resolve({}); } }); }
    return Promise.resolve({ ok: true, json: function () { return Promise.resolve({}); } });
  };
  lib.openShareModal(22, 'T', '/teach/r/library/assets');
  await settle(6);
  // Untick student 3 (was checked).
  var checkboxes = [];
  function findCbs(node) {
    if (!node || typeof node !== 'object') return;
    if (node.type === 'checkbox') checkboxes.push(node);
    (node.children || []).forEach(findCbs);
  }
  findCbs(env.elMap['share-modal-body']);
  checkboxes.forEach(function (cb) { cb.checked = false; }); // untick all
  env.elMap['share-modal-body'].querySelectorAll = function () { return checkboxes; };
  lib.saveShareModal();
  await settle(6);
  assert.ok(deleteCalled, 'DELETE must be called for unticked student');
  delete globalThis.fetch;
  env.restore();
});

test('saveShareModal_updates_badge_text_and_visibility_on_success', async function () {
  var env = makeShareModalEnv();
  var badge = makeEl();
  badge.setAttribute('data-share-badge', '30');
  badge.hidden = true;
  var savedQS = globalThis.document.querySelector;
  globalThis.document.querySelector = function (sel) {
    if (sel.indexOf('data-share-badge="30"') !== -1) return badge;
    return null;
  };
  var studentsResp = { students: [{ student_id: 4, display_name: 'Carol', email: 'c@test.com' }] };
  globalThis.fetch = function (url, opts) {
    if (url.indexOf('/students') !== -1 && (!opts || !opts.method)) return Promise.resolve({ ok: true, json: function () { return Promise.resolve(studentsResp); } });
    if (url.indexOf('/shares') !== -1 && (!opts || !opts.method)) return Promise.resolve({ ok: true, json: function () { return Promise.resolve([]); } });
    return Promise.resolve({ ok: true, json: function () { return Promise.resolve({}); } });
  };
  lib.openShareModal(30, 'T', '/teach/r/library/assets');
  await settle(6);
  var checkboxes = [];
  function findCbs(node) {
    if (!node || typeof node !== 'object') return;
    if (node.type === 'checkbox') checkboxes.push(node);
    (node.children || []).forEach(findCbs);
  }
  findCbs(env.elMap['share-modal-body']);
  checkboxes.forEach(function (cb) { cb.checked = true; });
  env.elMap['share-modal-body'].querySelectorAll = function () { return checkboxes; };
  lib.saveShareModal();
  await settle(6);
  assert.equal(badge.hidden, false, 'badge must be visible after sharing 1 student');
  assert.ok(badge.textContent.indexOf('1') !== -1, 'badge text must include count');
  assert.ok(badge.textContent.indexOf('student') !== -1, 'badge text must include "student"');
  globalThis.document.querySelector = savedQS;
  delete globalThis.fetch;
  env.restore();
});

test('saveShareModal_stays_open_and_shows_error_on_partial_failure', async function () {
  var env = makeShareModalEnv();
  var studentsResp = { students: [{ student_id: 6, display_name: 'Dan', email: 'd@test.com' }] };
  globalThis.fetch = function (url, opts) {
    if (url.indexOf('/students') !== -1 && (!opts || !opts.method)) return Promise.resolve({ ok: true, json: function () { return Promise.resolve(studentsResp); } });
    if (url.indexOf('/shares') !== -1 && (!opts || !opts.method)) return Promise.resolve({ ok: true, json: function () { return Promise.resolve([]); } });
    if (opts && opts.method === 'POST') return Promise.resolve({ ok: false, status: 500, json: function () { return Promise.resolve({}); } });
    return Promise.resolve({ ok: true, json: function () { return Promise.resolve({}); } });
  };
  lib.openShareModal(31, 'T', '/teach/r/library/assets');
  await settle(6);
  var checkboxes = [];
  function findCbs(node) {
    if (!node || typeof node !== 'object') return;
    if (node.type === 'checkbox') checkboxes.push(node);
    (node.children || []).forEach(findCbs);
  }
  findCbs(env.elMap['share-modal-body']);
  checkboxes.forEach(function (cb) { cb.checked = true; });
  env.elMap['share-modal-body'].querySelectorAll = function () { return checkboxes; };
  lib.saveShareModal();
  await settle(6);
  assert.equal(env.elMap['share-modal'].open, true, 'dialog must stay open on failure');
  assert.equal(env.elMap['share-modal-status'].hidden, false, 'error status must be visible');
  assert.ok(env.elMap['share-modal-status'].textContent.indexOf('Save failed') !== -1, 'error message must say "Save failed"');
  delete globalThis.fetch;
  env.restore();
});

test('saveShareModal_exactly_50_newly_ticked_sends_single_chunk', async function () {
  var env = makeShareModalEnv();
  var students = [];
  for (var i = 1; i <= 50; i++) {
    students.push({ student_id: i, display_name: 'S' + i, email: 'u' + i + '@test.com' });
  }
  var studentsResp = { students: students };
  var postBodies = [];
  globalThis.fetch = function (url, opts) {
    if (url.indexOf('/students') !== -1 && (!opts || !opts.method)) return Promise.resolve({ ok: true, json: function () { return Promise.resolve(studentsResp); } });
    if (url.indexOf('/shares') !== -1 && (!opts || !opts.method)) return Promise.resolve({ ok: true, json: function () { return Promise.resolve([]); } });
    if (opts && opts.method === 'POST') {
      postBodies.push(JSON.parse(opts.body));
      return Promise.resolve({ ok: true, json: function () { return Promise.resolve({}); } });
    }
    return Promise.resolve({ ok: true, json: function () { return Promise.resolve({}); } });
  };
  lib.openShareModal(40, 'T', '/teach/r/library/assets');
  await settle(6);
  var checkboxes = [];
  function findCbs(node) {
    if (!node || typeof node !== 'object') return;
    if (node.type === 'checkbox') checkboxes.push(node);
    (node.children || []).forEach(findCbs);
  }
  findCbs(env.elMap['share-modal-body']);
  checkboxes.forEach(function (cb) { cb.checked = true; });
  env.elMap['share-modal-body'].querySelectorAll = function () { return checkboxes; };
  lib.saveShareModal();
  await settle(6);
  assert.equal(postBodies.length, 1, 'exactly 50 newly ticked must send single chunk');
  assert.equal(postBodies[0].student_ids.length, 50, 'single chunk must contain all 50 ids');
  delete globalThis.fetch;
  env.restore();
});

test('saveShareModal_sends_multiple_chunks_when_newly_ticked_exceeds_50', async function () {
  var env = makeShareModalEnv();
  var students = [];
  for (var i = 1; i <= 55; i++) {
    students.push({ student_id: i, display_name: 'S' + i, email: 'u' + i + '@test.com' });
  }
  var studentsResp = { students: students };
  var postBodies = [];
  globalThis.fetch = function (url, opts) {
    if (url.indexOf('/students') !== -1 && (!opts || !opts.method)) return Promise.resolve({ ok: true, json: function () { return Promise.resolve(studentsResp); } });
    if (url.indexOf('/shares') !== -1 && (!opts || !opts.method)) return Promise.resolve({ ok: true, json: function () { return Promise.resolve([]); } });
    if (opts && opts.method === 'POST') {
      postBodies.push(JSON.parse(opts.body));
      return Promise.resolve({ ok: true, json: function () { return Promise.resolve({}); } });
    }
    return Promise.resolve({ ok: true, json: function () { return Promise.resolve({}); } });
  };
  lib.openShareModal(41, 'T', '/teach/r/library/assets');
  await settle(6);
  var checkboxes = [];
  function findCbs(node) {
    if (!node || typeof node !== 'object') return;
    if (node.type === 'checkbox') checkboxes.push(node);
    (node.children || []).forEach(findCbs);
  }
  findCbs(env.elMap['share-modal-body']);
  checkboxes.forEach(function (cb) { cb.checked = true; });
  env.elMap['share-modal-body'].querySelectorAll = function () { return checkboxes; };
  lib.saveShareModal();
  await settle(6);
  assert.equal(postBodies.length, 2, '55 newly ticked must send 2 chunks (50 + 5)');
  var totalIds = postBodies.reduce(function (acc, b) { return acc + b.student_ids.length; }, 0);
  assert.equal(totalIds, 55, 'total ids across chunks must be 55');
  delete globalThis.fetch;
  env.restore();
});
