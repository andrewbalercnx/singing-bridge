// File: web/assets/dashboard.js
// Purpose: Teacher dashboard — fetch and render recordings, library summary, and students panel;
//          wire room-name display and "Enter Room" button.
// Role: Standalone IIFE; no session-ui.js or WebRTC dependencies.
// Exports: renderStudents, renderStudentsError, _buildPendingRow (CommonJS guard for tests)
// Depends: DOM (fetch, textContent), /api/recordings, /teach/:slug/library/assets,
//          /teach/:slug/students
// Invariants: all server-supplied strings rendered via .textContent only (no innerHTML);
//             recording, library, and students fetches are independent — one failure does not suppress the others.
//             active list capped at 10 with +N more indicator; pending invitations capped at 20.
//             revoke button disabled on first click (double-submit prevention).
//             _buildPendingRow: resend/cancel buttons disabled on first click (double-submit prevention).
// Last updated: Sprint 35 (2026-05-22) -- invite button, expiry, resend, cancel for pending invitations

(function () {
  'use strict';

  // Extract slug: /teach/<slug>/dashboard → ['', 'teach', '<slug>', 'dashboard']
  var slug = location.pathname.split('/')[2] || '';

  // Room name in nav
  var roomNameEl = document.getElementById('room-name');
  if (roomNameEl) roomNameEl.textContent = slug ? slug.toUpperCase() : '';

  // "Enter Room" → session page
  var enterBtn = document.getElementById('enter-room-btn');
  if (enterBtn) enterBtn.href = '/teach/' + slug + '/session';

  // "Log out" → POST /auth/logout then redirect home
  var logoutBtn = document.getElementById('logout-btn');
  if (logoutBtn) {
    logoutBtn.addEventListener('click', function () {
      fetch('/auth/logout', { method: 'POST', credentials: 'same-origin' })
        .finally(function () { window.location.href = '/'; });
    });
  }

  // History link
  var historyLink = document.getElementById('history-link');
  if (historyLink) historyLink.href = '/teach/' + slug + '/history';

  // ---- Recordings panel ----

  var recordingsList = document.getElementById('recordings-list');

  function renderRecordings(items) {
    if (!recordingsList) return;
    recordingsList.replaceChildren();
    if (!items || items.length === 0) {
      var empty = document.createElement('p');
      empty.className = 'sb-dashboard-loading';
      empty.textContent = 'No recordings yet.';
      recordingsList.appendChild(empty);
      return;
    }
    var ul = document.createElement('ul');
    ul.className = 'sb-list';
    items.slice(0, 8).forEach(function (rec) {
      var li = document.createElement('li');
      li.className = 'sb-list__item';
      var title = document.createElement('span');
      title.className = 'sb-list__title';
      title.textContent = rec.student_email || 'Unknown student';
      var meta = document.createElement('span');
      meta.className = 'sb-list__meta';
      var date = rec.created_at ? new Date(rec.created_at).toLocaleDateString() : '';
      var dur = rec.duration_s ? Math.round(rec.duration_s) + 's' : '';
      meta.textContent = [date, dur].filter(Boolean).join(' · ');
      var spacer = document.createElement('span');
      spacer.className = 'sb-list__spacer';
      li.append(title, meta, spacer);
      ul.appendChild(li);
    });
    if (items.length > 8) {
      var more = document.createElement('p');
      more.className = 'sb-dashboard-loading';
      more.textContent = '+' + (items.length - 8) + ' more — view all in Recordings.';
      recordingsList.append(ul, more);
    } else {
      recordingsList.appendChild(ul);
    }
  }

  function renderRecordingsError() {
    if (!recordingsList) return;
    var p = document.createElement('p');
    p.className = 'sb-dashboard-loading';
    p.textContent = 'Could not load recordings.';
    recordingsList.replaceChildren(p);
  }

  fetch('/api/recordings', { credentials: 'include' })
    .then(function (r) {
      if (!r.ok) throw new Error('recordings ' + r.status);
      return r.json();
    })
    .then(renderRecordings)
    .catch(renderRecordingsError);

  // ---- Library panel ----

  var librarySummary = document.getElementById('library-summary');
  var libraryLink = document.getElementById('library-link');
  if (libraryLink) libraryLink.href = '/teach/' + slug + '/library';
  var recordingsLink = document.getElementById('recordings-link');
  if (recordingsLink) recordingsLink.href = '/teach/' + slug + '/recordings';

  function renderLibrary(items) {
    if (!librarySummary) return;
    librarySummary.replaceChildren();
    if (!items || items.length === 0) {
      var empty = document.createElement('p');
      empty.className = 'sb-dashboard-loading';
      empty.textContent = 'No tracks in library yet.';
      librarySummary.appendChild(empty);
      return;
    }
    var ul = document.createElement('ul');
    ul.className = 'sb-list';
    items.slice(0, 5).forEach(function (asset) {
      var li = document.createElement('li');
      li.className = 'sb-list__item';
      var title = document.createElement('span');
      title.className = 'sb-list__title';
      title.textContent = asset.title || 'Untitled';
      var meta = document.createElement('span');
      meta.className = 'sb-list__meta';
      var varCount = typeof asset.variant_count === 'number' ? asset.variant_count : 0;
      meta.textContent = varCount === 1 ? '1 variant' : varCount + ' variants';
      var spacer = document.createElement('span');
      spacer.className = 'sb-list__spacer';
      li.append(title, meta, spacer);
      ul.appendChild(li);
    });
    if (items.length > 5) {
      var more = document.createElement('p');
      more.className = 'sb-dashboard-loading';
      more.textContent = '+' + (items.length - 5) + ' more — manage in library.';
      librarySummary.append(ul, more);
    } else {
      librarySummary.appendChild(ul);
    }
  }

  function renderLibraryError() {
    if (!librarySummary) return;
    var p = document.createElement('p');
    p.className = 'sb-dashboard-loading';
    p.textContent = 'Could not load library.';
    librarySummary.replaceChildren(p);
  }

  if (slug) {
    fetch('/teach/' + slug + '/library/assets', { credentials: 'include' })
      .then(function (r) {
        if (!r.ok) throw new Error('library ' + r.status);
        return r.json();
      })
      .then(renderLibrary)
      .catch(renderLibraryError);
  }

  // ---- Students panel ----

  var studentsList = document.getElementById('students-list');

  function _buildStudentRow(s, slug) {
    var li = document.createElement('li');
    li.className = 'sb-list__item';
    var name = document.createElement('span');
    name.className = 'sb-list__title';
    name.textContent = s.display_name || s.email;
    var meta = document.createElement('span');
    meta.className = 'sb-list__meta';
    meta.textContent = s.session_count === 1 ? '1 session' : s.session_count + ' sessions';
    var spacer = document.createElement('span');
    spacer.className = 'sb-list__spacer';
    var revokeBtn = document.createElement('button');
    revokeBtn.type = 'button';
    revokeBtn.className = 'sb-btn sb-btn--sm sb-btn--ghost';
    revokeBtn.textContent = 'Revoke';
    var revokeStatus = document.createElement('span');
    revokeStatus.className = 'sb-list__meta';
    revokeStatus.hidden = true;
    revokeBtn.addEventListener('click', function () {
      if (revokeBtn.disabled) return;
      revokeBtn.disabled = true;
      fetch('/teach/' + slug + '/students/' + s.student_id + '/revoke', {
        method: 'POST',
        credentials: 'include',
      }).then(function (r) {
        if (!r.ok) throw new Error('revoke failed');
        if (li.parentNode) li.parentNode.removeChild(li);
      }).catch(function () {
        revokeBtn.disabled = false;
        revokeStatus.textContent = 'Could not revoke';
        revokeStatus.hidden = false;
      });
    });
    li.append(name, meta, spacer, revokeBtn, revokeStatus);
    return li;
  }

  function _buildPendingRow(inv, slug, onRemove) {
    var li = document.createElement('li');
    li.className = 'sb-list__item';

    var email = document.createElement('span');
    email.className = 'sb-list__title';
    email.textContent = inv.invited_email; // textContent — XSS guard

    var expiry = document.createElement('span');
    expiry.className = 'sb-list__meta';
    var expiryDate = new Date(inv.expires_at * 1000).toLocaleDateString();
    expiry.textContent = 'Expires ' + expiryDate; // textContent — XSS guard

    var spacer = document.createElement('span');
    spacer.className = 'sb-list__spacer';

    var rowStatus = document.createElement('span');
    rowStatus.className = 'sb-list__meta';
    rowStatus.hidden = true;

    var resendBtn = document.createElement('button');
    resendBtn.type = 'button';
    resendBtn.className = 'sb-btn sb-btn--sm sb-btn--ghost';
    resendBtn.textContent = 'Resend';
    resendBtn.addEventListener('click', function () {
      if (resendBtn.disabled) return;
      resendBtn.disabled = true;
      rowStatus.hidden = true;
      fetch('/teach/' + slug + '/students/invitations/' + inv.invitation_id + '/resend', {
        method: 'POST',
        credentials: 'include',
      }).then(function (r) {
        if (!r.ok) throw new Error('resend failed ' + r.status);
        resendBtn.disabled = false;
        rowStatus.textContent = 'Sent';
        rowStatus.hidden = false;
      }).catch(function () {
        resendBtn.disabled = false;
        rowStatus.textContent = 'Resend failed';
        rowStatus.hidden = false;
      });
    });

    var cancelBtn = document.createElement('button');
    cancelBtn.type = 'button';
    cancelBtn.className = 'sb-btn sb-btn--sm sb-btn--ghost';
    cancelBtn.textContent = 'Cancel';
    cancelBtn.addEventListener('click', function () {
      if (cancelBtn.disabled) return;
      cancelBtn.disabled = true;
      rowStatus.hidden = true;
      fetch('/teach/' + slug + '/students/invitations/' + inv.invitation_id, {
        method: 'DELETE',
        credentials: 'include',
      }).then(function (r) {
        if (!r.ok) throw new Error('cancel failed ' + r.status);
        if (onRemove) onRemove();
        else if (li.parentNode) li.parentNode.removeChild(li);
      }).catch(function () {
        cancelBtn.disabled = false;
        rowStatus.textContent = 'Cancel failed';
        rowStatus.hidden = false;
      });
    });

    li.append(email, expiry, spacer, resendBtn, cancelBtn, rowStatus);
    return li;
  }

  function renderStudents(data) {
    if (!studentsList) return;
    studentsList.replaceChildren();

    // Invite button always shown first, regardless of student/invitation count.
    var inviteBtn = document.createElement('a');
    inviteBtn.href = '/teach/' + slug + '/students/invite';
    inviteBtn.className = 'sb-btn sb-btn--sm sb-mt-2';
    inviteBtn.textContent = 'Invite student';
    studentsList.appendChild(inviteBtn);

    var students = (data && data.students) || [];
    var pending = (data && data.pending_invitations) || [];
    if (students.length === 0 && pending.length === 0) {
      var empty = document.createElement('p');
      empty.className = 'sb-dashboard-loading';
      empty.textContent = 'No students yet.';
      studentsList.appendChild(empty);
      return;
    }
    if (students.length > 0) {
      var activeHeader = document.createElement('h3');
      activeHeader.textContent = 'Active students';
      studentsList.appendChild(activeHeader);
      var ul = document.createElement('ul');
      ul.className = 'sb-list';
      var cap = 10;
      students.slice(0, cap).forEach(function (s) {
        ul.appendChild(_buildStudentRow(s, slug));
      });
      studentsList.appendChild(ul);
      if (students.length > cap) {
        var more = document.createElement('p');
        more.className = 'sb-dashboard-loading';
        more.textContent = '+' + (students.length - cap) + ' more';
        studentsList.appendChild(more);
      }
    }
    if (pending.length > 0) {
      var pendingHeader = document.createElement('h3');
      pendingHeader.textContent = 'Pending invitations';
      studentsList.appendChild(pendingHeader);
      var pul = document.createElement('ul');
      pul.className = 'sb-list';
      pending.slice(0, 20).forEach(function (inv) {
        var invLi = pul; // captured for removal
        pul.appendChild(_buildPendingRow(inv, slug, function () {
          var liEl = pul.querySelector('[data-inv-id="' + inv.invitation_id + '"]');
          if (liEl && liEl.parentNode) liEl.parentNode.removeChild(liEl);
        }));
        // Tag the just-appended li for removal lookup.
        var last = pul.lastChild;
        if (last) last.setAttribute('data-inv-id', String(inv.invitation_id));
      });
      studentsList.appendChild(pul);
    }
  }

  function renderStudentsError() {
    if (!studentsList) return;
    var p = document.createElement('p');
    p.className = 'sb-dashboard-loading';
    p.textContent = 'Could not load students.';
    studentsList.replaceChildren(p);
  }

  if (slug) {
    fetch('/teach/' + slug + '/students', { credentials: 'include' })
      .then(function (r) {
        if (!r.ok) throw new Error('students ' + r.status);
        return r.json();
      })
      .then(renderStudents)
      .catch(renderStudentsError);
  }

  // Expose for tests under CommonJS guard (module.exports is set outside IIFE).
  if (typeof module !== 'undefined') {
    module.exports = { renderStudents: renderStudents, renderStudentsError: renderStudentsError, _buildPendingRow: _buildPendingRow };
  }
}());
