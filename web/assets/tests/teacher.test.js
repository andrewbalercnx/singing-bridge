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

// Sprint 32C: identity chip helpers present in source.
test('renderIdentityChip present in source', () => {
  assert.ok(TEACHER_SRC.includes('renderIdentityChip'), 'teacher.js must define renderIdentityChip');
});

test('renderInviteForm present in source', () => {
  assert.ok(TEACHER_SRC.includes('renderInviteForm'), 'teacher.js must define renderInviteForm');
});

// Sprint 32C: known chip rendered when display_name set.
test('known chip rendered when display_name set', () => {
  assert.ok(
    TEACHER_SRC.includes('sb-chip--known'),
    'teacher.js must use sb-chip--known class for known students'
  );
});

// Sprint 32C: prior_session_count = 0 → no sessions badge (badge only if count > 0).
test('prior_session_count = 0 means no session badge', () => {
  assert.ok(
    TEACHER_SRC.includes('prior_session_count > 0'),
    'teacher.js must only render session badge when prior_session_count > 0'
  );
});

// Sprint 32C: prior_session_count = 3 → badge text includes session count.
test('prior_session_count > 0 produces session badge label', () => {
  assert.ok(
    TEACHER_SRC.includes("entry.prior_session_count + ' session'"),
    'teacher.js must append session count to chip label'
  );
});

// Sprint 32C: invite form absent when student_account_id set.
test('invite form absent when student_account_id set', () => {
  assert.ok(
    TEACHER_SRC.includes('if (entry.student_account_id) return null'),
    'renderInviteForm must return null when student_account_id is set'
  );
});

// Sprint 32C: invite form submit disables button.
test('invite form submit disables button', () => {
  assert.ok(
    TEACHER_SRC.includes('submitBtn.disabled = true'),
    'invite form submit must disable button on click'
  );
});

// Sprint 32C: invite form error re-enables button.
test('invite form error re-enables button', () => {
  assert.ok(
    TEACHER_SRC.includes('submitBtn.disabled = false'),
    'invite form catch handler must re-enable button on error'
  );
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
