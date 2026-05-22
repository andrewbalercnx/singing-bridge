// File: web/assets/student-library.js
// Purpose: Student library page: teacher-shared accompaniments + own audio uploads.
// Role: Client-side logic for /student/library.
// Exports: MAX_UPLOAD_BYTES, renderSharedItem, renderOwnTrack, startTitleRename,
//          handleUpload, loadShared, loadOwn, init
// Last updated: Sprint 36 (2026-05-22) -- initial implementation

(function (factory) {
  'use strict';
  var mod = factory();
  if (typeof module === 'object' && module.exports) {
    module.exports = mod;
  }
  if (typeof window !== 'undefined') {
    window.sbStudentLibrary = mod;
  }
})(function () {
  'use strict';

  // client pre-check; keep in sync with server DefaultBodyLimit
  var MAX_UPLOAD_BYTES = 100 * 1024 * 1024;

  // ---------------------------------------------------------------------------
  // DOM helper
  // ---------------------------------------------------------------------------

  function el(tag) {
    return document.createElement(tag);
  }

  // ---------------------------------------------------------------------------
  // Render: teacher-shared accompaniments
  // ---------------------------------------------------------------------------

  function renderSharedItem(item) {
    // Use Number() (not parseInt) — parseInt('7abc', 10) returns 7, passing isInteger.
    var id = Number(item.accompaniment_id);
    var li = el('li');

    var titleEl = el('span');
    titleEl.textContent = item.title;  // XSS: textContent only
    li.appendChild(titleEl);

    var byEl = el('span');
    byEl.textContent = 'Shared by ' + item.teacher_email;  // XSS: textContent only
    li.appendChild(byEl);

    if (item.has_score) {
      var badge = el('span');
      badge.className = 'sb-score-badge';
      badge.textContent = 'score available';
      li.appendChild(badge);
    }

    if (Number.isInteger(id) && id > 0) {
      var link = el('a');
      link.href = '/student/practice?shared=' + id;  // strict integer guard applied
      link.textContent = 'Open in Practice Room';
      li.appendChild(link);
    }

    return li;
  }

  // ---------------------------------------------------------------------------
  // Render: own track row
  // ---------------------------------------------------------------------------

  function renderOwnTrack(track) {
    var id = Number(track.id);  // Number() rejects partial strings like '7abc'; parseInt does not
    var li = el('li');

    var titleEl = el('span');
    titleEl.textContent = track.title;  // XSS: textContent only
    titleEl.className = 'sb-track-title';
    (function (capturedId) {
      titleEl.addEventListener('click', function () {
        startTitleRename(titleEl, capturedId, li);
      });
    }(track.id));
    li.appendChild(titleEl);

    if (Number.isInteger(id) && id > 0) {
      var practiceLink = el('a');
      practiceLink.href = '/student/practice?own=' + id;  // strict integer guard applied
      practiceLink.textContent = 'Open in Practice Room';
      li.appendChild(practiceLink);
    }

    var deleteBtn = el('button');
    deleteBtn.textContent = 'Delete';
    (function (capturedId) {
      deleteBtn.addEventListener('click', function () {
        if (!confirm('Delete this track?')) return;
        fetch('/api/student/library/own/' + capturedId, { method: 'DELETE' })
          .then(function (r) {
            if (r.ok) li.remove();
          })
          .catch(function () {});
      });
    }(track.id));
    li.appendChild(deleteBtn);

    return li;
  }

  // ---------------------------------------------------------------------------
  // Inline title rename
  // ---------------------------------------------------------------------------

  function startTitleRename(titleEl, assetId, li) {
    var prev = titleEl.textContent;
    var input = el('input');
    input.value = prev;
    titleEl.hidden = true;
    li.appendChild(input);

    var done = false;

    function commit() {
      if (done) return;
      done = true;
      var newTitle = input.value;
      input.remove();
      titleEl.hidden = false;
      if (newTitle === prev) return;
      fetch('/api/student/library/own/' + assetId + '/title', {
        method: 'PATCH',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ title: newTitle }),
      }).then(function (r) {
        if (r.ok) {
          titleEl.textContent = newTitle;  // XSS: textContent only
        } else {
          titleEl.textContent = prev;
          _showRenameError();
        }
      }).catch(function () {
        titleEl.textContent = prev;
        _showRenameError();
      });
    }

    function cancel() {
      if (done) return;
      done = true;
      input.remove();
      titleEl.hidden = false;
      titleEl.textContent = prev;
    }

    input.addEventListener('blur', commit);
    input.addEventListener('keydown', function (e) {
      if (e.key === 'Enter') {
        input.removeEventListener('blur', commit);
        commit();
      } else if (e.key === 'Escape') {
        input.removeEventListener('blur', commit);
        cancel();
      }
    });
  }

  function _showRenameError() {
    var errEl = typeof document !== 'undefined'
      ? document.getElementById('sb-error')
      : null;
    if (errEl) {
      errEl.textContent = 'Could not rename track.';  // XSS: textContent only
      errEl.hidden = false;
    }
  }

  // ---------------------------------------------------------------------------
  // Upload
  // ---------------------------------------------------------------------------

  function _wireXhrHandlers(xhr, listEl, dropZoneEl, progressEl, errorEl) {
    if (progressEl) {
      xhr.upload.addEventListener('progress', function (e) {
        if (e.total) {
          var pct = Math.round((e.loaded / e.total) * 100);
          progressEl.value = pct;
          progressEl.style = progressEl.style || {};
          progressEl.style.width = pct + '%';
        }
      });
    }

    xhr.addEventListener('load', function () {
      if (xhr.status === 201) {
        var track;
        try { track = JSON.parse(xhr.responseText); } catch (e) { track = null; }
        if (track) {
          var li = renderOwnTrack(track);
          listEl.prepend(li);
        }
        if (dropZoneEl && dropZoneEl.value !== undefined) dropZoneEl.value = '';
        if (errorEl) errorEl.hidden = true;
      } else {
        if (errorEl) {
          errorEl.textContent = 'Upload failed.';  // XSS: textContent only
          errorEl.hidden = false;
        }
      }
    });

    xhr.addEventListener('error', function () {
      if (errorEl) {
        errorEl.textContent = 'Network error during upload.';  // XSS: textContent only
        errorEl.hidden = false;
      }
    });
  }

  function handleUpload(file, listEl, dropZoneEl, progressEl, errorEl) {
    if (file.type !== 'audio/wav' && file.type !== 'audio/mpeg') {
      if (errorEl) {
        errorEl.textContent = 'Only WAV and MP3 files are allowed.';
        errorEl.hidden = false;
      }
      return;
    }
    if (file.size > MAX_UPLOAD_BYTES) {
      if (errorEl) {
        errorEl.textContent = 'File too large (max 100 MB).';
        errorEl.hidden = false;
      }
      return;
    }

    var xhr = new XMLHttpRequest();
    xhr.open('POST', '/api/student/library/upload');
    // Strip code points > U+00FF (non-Latin-1) before setRequestHeader to avoid TypeError.
    var rawTitle = (file.name || '').replace(/\.[^.]+$/, '') || 'Untitled';
    xhr.setRequestHeader('X-Title', rawTitle.replace(/[^\x00-\xff]/g, '_').trim() || 'Untitled');
    _wireXhrHandlers(xhr, listEl, dropZoneEl, progressEl, errorEl);
    xhr.send(file);
  }

  // ---------------------------------------------------------------------------
  // Load sections from API
  // ---------------------------------------------------------------------------

  function loadShared(listEl, emptyEl) {
    fetch('/api/student/library/shared')
      .then(function (r) { return r.json(); })
      .then(function (data) {
        var items = (data && data.shared) || [];
        if (items.length === 0) {
          if (emptyEl) emptyEl.hidden = false;
        } else {
          items.forEach(function (item) { listEl.appendChild(renderSharedItem(item)); });
        }
      })
      .catch(function () {
        if (emptyEl) emptyEl.hidden = false;
      });
  }

  function loadOwn(listEl, emptyEl) {
    fetch('/api/student/library/own')
      .then(function (r) { return r.json(); })
      .then(function (data) {
        var assets = (data && data.assets) || [];
        if (assets.length === 0) {
          if (emptyEl) emptyEl.hidden = false;
        } else {
          assets.forEach(function (track) { listEl.appendChild(renderOwnTrack(track)); });
        }
      })
      .catch(function () {
        if (emptyEl) emptyEl.hidden = false;
      });
  }

  // ---------------------------------------------------------------------------
  // init
  // ---------------------------------------------------------------------------

  function init() {
    var sharedSection = document.getElementById('sb-shared');
    var ownSection = document.getElementById('sb-own');

    if (sharedSection) {
      var sharedList = el('ul');
      var sharedEmpty = el('p');
      sharedEmpty.textContent = "Your teacher hasn't shared any tracks with you yet.";
      sharedEmpty.hidden = true;
      sharedSection.appendChild(sharedList);
      sharedSection.appendChild(sharedEmpty);
      loadShared(sharedList, sharedEmpty);
    }

    if (ownSection) {
      var ownList = el('ul');
      var ownEmpty = el('p');
      ownEmpty.textContent = 'Upload your first audio track to practise with.';
      ownEmpty.hidden = true;

      var progressEl = el('progress');
      var errorEl = el('p');
      errorEl.id = 'sb-error';
      errorEl.hidden = true;

      var uploadInput = el('input');
      uploadInput.type = 'file';
      uploadInput.accept = 'audio/wav,audio/mpeg';
      uploadInput.addEventListener('change', function () {
        if (uploadInput.files && uploadInput.files[0]) {
          handleUpload(uploadInput.files[0], ownList, uploadInput, progressEl, errorEl);
        }
      });

      ownSection.appendChild(uploadInput);
      ownSection.appendChild(progressEl);
      ownSection.appendChild(errorEl);
      ownSection.appendChild(ownList);
      ownSection.appendChild(ownEmpty);
      loadOwn(ownList, ownEmpty);
    }
  }

  if (typeof document !== 'undefined') {
    document.addEventListener('DOMContentLoaded', init);
  }

  return {
    MAX_UPLOAD_BYTES: MAX_UPLOAD_BYTES,
    renderSharedItem: renderSharedItem,
    renderOwnTrack: renderOwnTrack,
    startTitleRename: startTitleRename,
    handleUpload: handleUpload,
    loadShared: loadShared,
    loadOwn: loadOwn,
    init: init,
  };
});
