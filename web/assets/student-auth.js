// File: web/assets/student-auth.js
// Purpose: Fragment-based token extraction and form auto-submit for student auth
// Role: Client-side auth handoff — reads #token from URL fragment and POSTs to /student/auth
// Exports: none (IIFE)
// Depends: /student/auth page (student-auth-form, student-auth-token, status elements)
// Last updated: Sprint 32D (2026-05-22) -- initial: fragment-based student auth token extraction

'use strict';
(function () {
    var m = window.location.hash.match(/^#token=([^&]+)$/);
    var status = document.getElementById('status');
    if (!m) {
        if (status) status.textContent = 'Sign-in link is missing or invalid. Please request a new one.';
        return;
    }
    var form = document.getElementById('student-auth-form');
    var inputEl = document.getElementById('student-auth-token');
    if (!form || !inputEl) {
        if (status) status.textContent = 'Page error. Please refresh and try again.';
        return;
    }
    var token;
    try {
        token = decodeURIComponent(m[1]);
    } catch (_) {
        if (status) status.textContent = 'Sign-in link is malformed. Please request a new one.';
        return;
    }
    inputEl.value = token;
    history.replaceState(null, '', '/student/auth');
    form.submit();
}());
