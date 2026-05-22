// File: web/assets/tests/student-auth.test.js
// Purpose: Unit tests for student-auth.js: hash extraction, form auto-submit,
//          history cleanup, and XSS safety of hidden input assignment.
// Last updated: Sprint 32D (2026-05-22) -- add malformed-fragment and null-DOM guard tests

'use strict';

const test = require('node:test');
const assert = require('node:assert/strict');

// ---------------------------------------------------------------------------
// Minimal DOM + browser API stubs
// ---------------------------------------------------------------------------

function makeForm() {
    let submitted = false;
    return {
        tag: 'form',
        submit() { submitted = true; },
        get submitted() { return submitted; },
    };
}

function makeInput() {
    let _value = '';
    let _innerHTML = null; // sentinel — must never be set
    return {
        tag: 'input',
        get value() { return _value; },
        set value(v) { _value = v; },
        get innerHTML() { return _innerHTML; },
        set innerHTML(v) { _innerHTML = v; },
        get outerHTML() { return _innerHTML; },
        set outerHTML(v) { _innerHTML = v; },
    };
}

function makeStatus() {
    return { tag: 'p', textContent: '' };
}

function loadScript(hash, historyStub) {
    const form = makeForm();
    const inputEl = makeInput();
    const status = makeStatus();
    const history = historyStub || { calls: [], replaceState(...args) { this.calls.push(args); } };

    global.window = { location: { hash } };
    global.location = { hash };
    global.history = history;
    global.document = {
        getElementById(id) {
            if (id === 'student-auth-form') return form;
            if (id === 'student-auth-token') return inputEl;
            if (id === 'status') return status;
            return null;
        },
    };

    const key = require.resolve('../student-auth.js');
    delete require.cache[key];
    require('../student-auth.js');

    return { form, inputEl, status, history };
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

test('student-auth extracts token from hash and submits form', () => {
    const rawToken = 'abc123def456';
    const { form, inputEl } = loadScript(`#token=${rawToken}`);
    assert.equal(inputEl.value, rawToken, 'hidden input value should be the raw token');
    assert.ok(form.submitted, 'form.submit() should have been called');
});

test('student-auth with empty hash does not submit form', () => {
    const { form, status } = loadScript('');
    assert.ok(!form.submitted, 'form.submit() must not be called when hash is empty');
    assert.ok(status.textContent.length > 0, 'status text should be updated when hash is missing');
});

test('student-auth clears token from history before submit', () => {
    const rawToken = 'tokenxyz';
    const eventLog = [];
    const history = {
        replaceState(...args) { eventLog.push({ event: 'replaceState', args }); },
    };
    const form = makeForm();
    const inputEl = makeInput();
    const status = makeStatus();
    const origSubmit = form.submit.bind(form);
    form.submit = function () { eventLog.push({ event: 'submit' }); origSubmit(); };

    global.window = { location: { hash: `#token=${rawToken}` } };
    global.location = { hash: `#token=${rawToken}` };
    global.history = history;
    global.document = {
        getElementById(id) {
            if (id === 'student-auth-form') return form;
            if (id === 'student-auth-token') return inputEl;
            if (id === 'status') return status;
            return null;
        },
    };
    const key = require.resolve('../student-auth.js');
    delete require.cache[key];
    require('../student-auth.js');

    assert.ok(form.submitted, 'form should be submitted');
    assert.equal(eventLog.length, 2, 'exactly replaceState + submit should be recorded');
    assert.equal(eventLog[0].event, 'replaceState', 'replaceState must be called first');
    assert.equal(eventLog[0].args[2], '/student/auth', 'history should be replaced with /student/auth');
    assert.equal(eventLog[1].event, 'submit', 'form.submit must be called second');
});

test('student-auth sets input value not innerHTML', () => {
    const rawToken = '<script>alert(1)</script>';
    const encoded = encodeURIComponent(rawToken);
    const { inputEl } = loadScript(`#token=${encoded}`);
    // value must be set via assignment to .value (safe), not via innerHTML/outerHTML
    assert.equal(inputEl.value, rawToken, 'decodeURIComponent applied to .value');
    assert.equal(inputEl.innerHTML, null, 'innerHTML must never be assigned');
    assert.equal(inputEl.outerHTML, null, 'outerHTML must never be assigned');
});

test('student-auth with malformed percent-encoding does not throw and shows error', () => {
    // %ZZ is an invalid percent-encoded sequence; decodeURIComponent throws URIError
    const { form, status } = loadScript('#token=%ZZ');
    assert.ok(!form.submitted, 'form.submit() must not be called on malformed token');
    assert.ok(status.textContent.length > 0, 'status text should be set to an error message');
});

test('student-auth with null form element does not throw', () => {
    const status = makeStatus();
    global.window = { location: { hash: '#token=abc' } };
    global.location = { hash: '#token=abc' };
    global.history = { replaceState() {} };
    global.document = {
        getElementById(id) {
            if (id === 'status') return status;
            return null; // form and inputEl are missing
        },
    };
    const key = require.resolve('../student-auth.js');
    delete require.cache[key];
    assert.doesNotThrow(() => require('../student-auth.js'), 'should not throw when DOM elements are missing');
    assert.ok(status.textContent.length > 0, 'status should be updated with an error message');
});
