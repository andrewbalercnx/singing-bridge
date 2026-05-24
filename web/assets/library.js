// File: web/assets/library.js
// Purpose: Teacher accompaniment library page — load, upload, OMR flow, synthesis modal,
//          variant management, and Web MIDI keyboard recording.
// Role: Page-level script for /teach/:slug/library.
// Exports: window.sbLibrary / module.exports (test harness)
// Depends: fetch API, Web MIDI API (optional — graceful degradation if absent)
// Invariants: all server-supplied strings rendered via .textContent only (no innerHTML);
//             upload fires raw file body (not FormData) with X-Title header;
//             503 responses show sidecar banner except for upload, delete, and expandAsset;
//             synthesise() validates client-side before fetch (defense-in-depth; modal also validates);
//             MIDI port.name set via .textContent only (no innerHTML);
//             serializeMidi is a pure function — no side effects, no DOM access;
//             openSynthModal submit handler registered once at init — no listener accumulation.
//             initShareModal handler registered once at init — no listener accumulation.
//             share modal: student display_name and asset title rendered via textContent (XSS guard).
//             _resetShareModal zeroes all _shareModal* state between openings.
// Last updated: Sprint 37 (2026-05-24) -- audio device picker mounted in topbar

(function (root, factory) {
  'use strict';
  var mod = factory();
  if (typeof module === 'object' && module.exports) {
    module.exports = mod;
  }
  if (typeof window !== 'undefined') {
    window.sbLibrary = mod;
  }
})(typeof globalThis !== 'undefined' ? globalThis : this, function () {
  'use strict';

  var BASE = '';

  // Module-level synthesis modal state — set by openSynthModal, read by submit handler.
  var _modalAssetId = null;
  var _modalHasMidi = false;
  var _modalVariantListEl = null;
  var _modalResynFn = null;     // (variant) => void — passed to renderVariantRow for new rows
  var _modalMakeViewFn = null;  // (variant) => () => void — builds viewScoreFn for new rows
  var _modalBannerEl = null;
  var _modalBase = '';

  // Module-level score modal state — set by openScoreModal.
  var _scoreAudio = null;
  var _scoreTimings = [];    // [{bar, time_s}] at accompaniment's natural tempo
  var _scoreBarCoords = [];  // [{bar, page, x_frac, y_frac, w_frac, h_frac}]
  var _scoreTempoPct = 100;

  // Module-level MIDI recording state.
  var _midiState = {
    recording: false,
    captureStart: 0,
    events: [],
    heldNotes: {},
    port: null,
    noteDisplayEl: null,
    statusEl: null,
  };
  var _midiAccess = null;
  var _pendingAutoExpandId = null;

  // Module-level share modal state.
  var _shareModalAssetId = null;
  var _shareModalBase = null;
  var _studentsBase = '';
  var _originalShareIds = null;
  var SHARE_BATCH_SIZE = 50;

  // ---------------------------------------------------------------------------
  // Banner
  // ---------------------------------------------------------------------------

  // body (optional) is the parsed JSON from the failing 503 response. The
  // sidecar uses code OMR_BUSY for "another job is in progress, please wait";
  // anything else (AUDIVERIS_MISSING, OMR_FAILED) is treated as unavailability
  // and the message must not encourage retry.
  function show503Banner(bannerEl, body) {
    if (!bannerEl) return;
    var code = body && body.code;
    var busyEl = bannerEl.querySelector && bannerEl.querySelector('.sb-banner-msg--busy');
    var unavailableEl = bannerEl.querySelector && bannerEl.querySelector('.sb-banner-msg--unavailable');
    if (code === 'OMR_BUSY') {
      if (busyEl) busyEl.hidden = false;
      if (unavailableEl) unavailableEl.hidden = true;
    } else {
      if (busyEl) busyEl.hidden = true;
      if (unavailableEl) unavailableEl.hidden = false;
    }
    bannerEl.hidden = false;
  }

  function hide503Banner(bannerEl) {
    if (bannerEl) bannerEl.hidden = true;
  }

  // ---------------------------------------------------------------------------
  // OMR list polling (DB-backed queue — state is in DB, not localStorage)
  // ---------------------------------------------------------------------------

  var _listPollTimer = null;
  var _listPollBase = null;
  var _listPollEl = null;
  var _listPollEmptyEl = null;
  var _listPollErrorEl = null;
  var _listPollBannerEl = null;

  function startListPolling(base, listEl, emptyEl, errorEl, bannerEl) {
    if (_listPollTimer !== null) return;
    _listPollBase = base;
    _listPollEl = listEl;
    _listPollEmptyEl = emptyEl;
    _listPollErrorEl = errorEl;
    _listPollBannerEl = bannerEl;
    _listPollTimer = setInterval(function () {
      _refreshOmrSlots();
    }, 5000);
  }

  function stopListPolling() {
    if (_listPollTimer !== null) {
      clearInterval(_listPollTimer);
      _listPollTimer = null;
    }
  }

  function _refreshOmrSlots() {
    if (!_listPollBase || !_listPollEl) { stopListPolling(); return; }
    fetch(_listPollBase)
      .then(function (r) { return r.json().then(function (d) { return { ok: r.ok, data: d }; }); })
      .then(function (res) {
        if (!res.ok) return;
        var hasActive = false;
        res.data.forEach(function (asset) {
          var slot = _listPollEl.querySelector('[data-omr-id="' + asset.id + '"]');
          if (slot) updateOmrSlot(slot, asset);
          if (asset.omr_state === 'queued' || asset.omr_state === 'running') hasActive = true;
          // If job just finished and the row is expanded, refresh the detail.
          if (asset.omr_state === 'done') {
            var row = _listPollEl.querySelector('[data-id="' + asset.id + '"]');
            if (row) {
              var expandBtn = row.querySelector('.asset-expand-btn');
              if (expandBtn && expandBtn.getAttribute('aria-expanded') === 'true') {
                var detailEl = row.querySelector('.asset-detail');
                if (detailEl && detailEl.querySelector('.omr-queued-msg')) {
                  // Was queued/running when expanded — refresh.
                  detailEl.textContent = '';
                  expandAsset(asset.id, detailEl, expandBtn, _listPollBase, _listPollBannerEl);
                }
              }
            }
          }
        });
        if (!hasActive) stopListPolling();
      })
      .catch(function () { /* network hiccup — keep polling */ });
  }

  // Render an OMR status badge in the asset list header (XSS-safe via textContent).
  function renderOmrSlot(asset) {
    var el = document.createElement('span');
    el.className = 'omr-status-slot';
    el.setAttribute('data-omr-id', String(asset.id));
    updateOmrSlot(el, asset);
    return el;
  }

  function updateOmrSlot(el, asset) {
    if (asset.omr_state === 'queued') {
      el.className = 'omr-status-slot omr-status-slot--queued';
      el.textContent = 'Reading queued';
    } else if (asset.omr_state === 'running') {
      el.className = 'omr-status-slot omr-status-slot--running';
      el.textContent = 'Reading score…';
    } else if (asset.omr_state === 'failed') {
      el.className = 'omr-status-slot omr-status-slot--failed';
      el.textContent = 'Score reading failed — tap to retry';
    } else {
      el.className = 'omr-status-slot';
      el.textContent = '';
    }
  }

  // ---------------------------------------------------------------------------
  // Asset list
  // ---------------------------------------------------------------------------

  function loadAssets(base, listEl, emptyEl, errorEl, bannerEl) {
    fetch(base)
      .then(function (r) { return r.json().then(function (d) { return { ok: r.ok, status: r.status, data: d }; }); })
      .then(function (res) {
        if (!res.ok) {
          errorEl.hidden = false;
          errorEl.textContent = (res.data && res.data.message) || 'Failed to load assets';
          return;
        }
        listEl.replaceChildren();
        emptyEl.hidden = res.data.length > 0;
        var hasActive = false;
        res.data.forEach(function (asset) {
          listEl.appendChild(renderSummary(asset, base, bannerEl));
          if (asset.omr_state === 'queued' || asset.omr_state === 'running') hasActive = true;
        });
        if (hasActive) startListPolling(base, listEl, emptyEl, errorEl, bannerEl);
      })
      .catch(function (err) {
        errorEl.hidden = false;
        errorEl.textContent = 'Failed to load assets: ' + err.message;
      });
  }

  function _buildExpandToggle(asset, base, bannerEl) {
    var expandBtn = document.createElement('button');
    expandBtn.type = 'button';
    expandBtn.className = 'asset-expand-btn';
    expandBtn.setAttribute('aria-expanded', 'false');
    expandBtn.textContent = '▸ ' + asset.title;

    var detailEl = document.createElement('div');
    detailEl.className = 'asset-detail';
    detailEl.hidden = true;

    var expanded = false;
    expandBtn.addEventListener('click', function () {
      if (!expanded) {
        expanded = true;
        expandBtn.setAttribute('aria-expanded', 'true');
        detailEl.hidden = false;
        expandAsset(asset.id, detailEl, expandBtn, base, bannerEl);
      } else {
        expanded = false;
        expandBtn.setAttribute('aria-expanded', 'false');
        detailEl.hidden = true;
      }
    });

    return { expandBtn: expandBtn, detailEl: detailEl,
             setExpanded: function (v) { expanded = v; } };
  }

  function renderSummary(asset, base, bannerEl) {
    var li = document.createElement('li');
    li.className = 'asset-row';
    li.setAttribute('data-id', String(asset.id));

    var header = document.createElement('div');
    header.className = 'asset-header';

    var toggle = _buildExpandToggle(asset, base, bannerEl);
    var expandBtn = toggle.expandBtn;
    var detailEl = toggle.detailEl;

    var kind = asset.has_pdf ? 'PDF' : asset.has_midi ? 'MIDI' : 'WAV';
    var date = new Date(asset.created_at * 1000).toLocaleDateString();
    var meta = document.createElement('span');
    meta.className = 'asset-meta';
    var countSpan = document.createElement('span');
    countSpan.className = 'asset-variant-count';
    countSpan.textContent = String(asset.variant_count);
    meta.appendChild(document.createTextNode(kind + ' · '));
    meta.appendChild(countSpan);
    meta.appendChild(document.createTextNode((asset.variant_count === 1 ? ' version · ' : ' versions · ') + date));

    var deleteBtn = document.createElement('button');
    deleteBtn.type = 'button';
    deleteBtn.className = 'asset-delete-btn';
    deleteBtn.textContent = 'Delete';

    var shareControls = _buildShareControls(asset, base);

    deleteBtn.addEventListener('click', function () {
      confirmDelete(asset.id, asset.title, li, base, globalThis.confirm, globalThis.alert);
    });

    var omrSlot = renderOmrSlot(asset);
    // On mobile the failed slot is the only visible tappable area — wire it to expand.
    if (asset.omr_state === 'failed') {
      omrSlot.setAttribute('role', 'button');
      omrSlot.setAttribute('tabindex', '0');
      (function (btn) {
        omrSlot.addEventListener('click', function () { btn.click(); });
        omrSlot.addEventListener('keydown', function (e) {
          if (e.key === 'Enter' || e.key === ' ') { e.preventDefault(); btn.click(); }
        });
      }(expandBtn));
    }
    header.appendChild(expandBtn);
    header.appendChild(meta);
    header.appendChild(omrSlot);
    header.appendChild(shareControls.shareBtn);
    header.appendChild(deleteBtn);

    var titleRow = document.createElement('div');
    titleRow.className = 'asset-title-row';
    titleRow.appendChild(shareControls.shareBadge);

    li.appendChild(header);
    li.appendChild(titleRow);
    li.appendChild(detailEl);

    // Auto-expand if this row is the result of a MIDI keyboard upload.
    if (_pendingAutoExpandId !== null && asset.id === _pendingAutoExpandId) {
      _pendingAutoExpandId = null;
      toggle.setExpanded(true);
      expandBtn.setAttribute('aria-expanded', 'true');
      detailEl.hidden = false;
      expandAsset(asset.id, detailEl, expandBtn, base, bannerEl);
    }

    return li;
  }

  // ---------------------------------------------------------------------------
  // Asset detail (expand)
  // ---------------------------------------------------------------------------

  function buildOmrSection(id, omrState, variantListEl, base, bannerEl, onRasterised, makeViewFn) {
    var statusEl = document.createElement('p');
    statusEl.className = 'omr-status';
    statusEl.setAttribute('aria-live', 'polite');

    var section = document.createElement('section');
    section.className = 'omr-flow';

    var omrBtn = document.createElement('button');
    omrBtn.type = 'button';
    omrBtn.className = 'omr-btn';

    if (omrState === 'queued') {
      omrBtn.textContent = 'Reading queued\u2026';
      omrBtn.disabled = true;
      section.classList.add('omr-queued-msg');
    } else if (omrState === 'running') {
      omrBtn.textContent = 'Reading score\u2026';
      omrBtn.disabled = true;
      section.classList.add('omr-queued-msg');
    } else {
      var initialLabel = omrState === 'failed' ? 'Retry' : omrState === 'done' ? 'Re\u2011read score' : 'Read score';
      omrBtn.textContent = initialLabel;
      omrBtn.addEventListener('click', function () {
        omrBtn.disabled = true;
        omrBtn.textContent = 'Starting\u2026';
        runOmr(id, omrBtn, statusEl, variantListEl, base, bannerEl, onRasterised, makeViewFn, initialLabel);
      });
    }

    var partPickerEl = document.createElement('div');
    partPickerEl.className = 'part-picker';
    partPickerEl.hidden = true;

    section.appendChild(omrBtn);
    section.appendChild(partPickerEl);
    section.appendChild(statusEl);
    return section;
  }

  function expandAsset(id, detailEl, expandBtn, base, bannerEl) {
    detailEl.hidden = false;
    expandBtn.setAttribute('aria-expanded', 'true');
    fetch(base + '/' + id)
      .then(function (r) { return r.json().then(function (d) { return { ok: r.ok, status: r.status, data: d }; }); })
      .then(function (res) {
        if (!res.ok) {
          detailEl.textContent = (res.data && res.data.message) || 'Failed to load asset';
          return;
        }
        var detail = res.data;
        detailEl.textContent = '';

        var variantListEl = document.createElement('ul');
        variantListEl.className = 'variant-list';

        // Re-synthesise callback opens the modal pre-filled with existing variant values.
        function makeResynFn(listEl) {
          return function (variant) {
            openSynthModal(id, null, true, listEl, {
              label: variant.label,
              tempo_pct: variant.tempo_pct,
              transpose_semitones: variant.transpose_semitones,
            }, base, bannerEl);
          };
        }

        // viewScoreFn — opens score modal pre-selecting the given variant.
        // When the variant has its own score_page_tokens, those are used (per-variant SVG pages).
        // Falls back to asset-level score pages if the variant has none yet.
        // Kept in a closure so rasterise() can swap in fresh page_tokens after it completes.
        var _detail = detail; // mutable ref updated after rasterise
        function makeViewScoreFn(variant) {
          return function () {
            var hasVariantPages = variant.score_page_tokens && variant.score_page_tokens.length > 0;
            // Use per-variant SVG bar coords when available; they match the verovio page layout.
            // Fall back to asset-level PDF bar coords only when showing the original raster pages.
            var scoreDetail = Object.assign({}, _detail, {
              score_page_tokens: hasVariantPages
                ? variant.score_page_tokens
                : (_detail.score_page_tokens || []),
              bar_coords: (hasVariantPages && variant.score_bar_coords && variant.score_bar_coords.length > 0)
                ? variant.score_bar_coords
                : (_detail.bar_coords || []),
            });
            openScoreModal(scoreDetail, base, variant.id, true);
          };
        }

        // Asset-level "View Score" button — shown for any PDF asset.
        // First click triggers rasterise (ghostscript, ~5-30s) if pages haven't been generated yet.
        var assetScoreBtn = document.createElement('button');
        assetScoreBtn.type = 'button';
        assetScoreBtn.className = 'sb-btn sb-btn--ghost view-score-btn sb-mt-2';
        assetScoreBtn.textContent = 'View Score';
        assetScoreBtn.hidden = !detail.has_pdf;
        assetScoreBtn.addEventListener('click', function() {
          if (_detail.page_tokens && _detail.page_tokens.length > 0) {
            openScoreModal(_detail, base, null, false);
            return;
          }
          // Pages not yet generated — rasterise on demand then open.
          assetScoreBtn.disabled = true;
          assetScoreBtn.textContent = 'Preparing…';
          rasterise(id, { textContent: '' }, base, bannerEl, function(freshDetail) {
            _detail = freshDetail;
            assetScoreBtn.textContent = 'View Score';
            assetScoreBtn.disabled = false;
            openScoreModal(_detail, base, null, false);
          }, function() {
            assetScoreBtn.textContent = 'View Score';
            assetScoreBtn.disabled = false;
          });
        });
        detailEl.appendChild(assetScoreBtn);

        if (detail.has_pdf) {
          // Wrap rasterise so we can reveal the score button and update _detail on completion.
          var omrSection = buildOmrSection(id, detail.omr_state || 'not_started', variantListEl, base, bannerEl, function onRasterised(freshDetail) {
            _detail = freshDetail;
            assetScoreBtn.hidden = false;
            // Update all variant-row score buttons (token URLs are now valid).
            var scoreBtns = variantListEl.querySelectorAll('.variant-score-btn');
            for (var i = 0; i < scoreBtns.length; i++) { scoreBtns[i].hidden = false; }
          }, makeViewScoreFn);
          detailEl.appendChild(omrSection);
        }

        // "New variant" button (shown only when MIDI exists — parts already extracted).
        if (detail.has_midi) {
          var newVariantBtn = document.createElement('button');
          newVariantBtn.type = 'button';
          newVariantBtn.className = 'new-variant-btn sb-btn sb-btn--ghost sb-mt-2';
          newVariantBtn.setAttribute('data-asset-id', String(id));
          newVariantBtn.textContent = '+ New version';
          newVariantBtn.addEventListener('click', function () {
            openSynthModal(id, detail.parts && detail.parts.length > 0 ? detail.parts : null, true, variantListEl, null, base, bannerEl, detail.has_musicxml ? makeViewScoreFn : null);
          });
          detailEl.appendChild(newVariantBtn);
        }

        // Variant list — re-synthesise only available when MIDI exists.
        // Variant score button shown when MIDI exists (parts were selected); pages may still be rendering.
        if (detail.variants) {
          detail.variants.forEach(function (variant) {
            var resynCb = detail.has_midi ? makeResynFn(variantListEl) : null;
            var viewFn = detail.has_musicxml ? makeViewScoreFn(variant) : null;
            var assetHasPages = !!(detail.score_page_tokens && detail.score_page_tokens.length > 0);
            variantListEl.appendChild(renderVariantRow(id, variant, base, bannerEl, resynCb, viewFn, assetHasPages));
          });
        }
        detailEl.appendChild(variantListEl);
      })
      .catch(function (err) {
        detailEl.textContent = 'Failed to load asset: ' + err.message;
      });
  }

  // Show the "New variant" button on an already-expanded card after first MIDI creation.
  function showNewVariantButton(assetId, variantListEl, base, bannerEl) {
    var allBtns = document.querySelectorAll('.new-variant-btn');
    var btn = null;
    for (var i = 0; i < allBtns.length; i++) {
      if (allBtns[i].getAttribute('data-asset-id') === String(assetId)) {
        btn = allBtns[i];
        break;
      }
    }
    if (btn) {
      btn.hidden = false;
      return;
    }
    // Button doesn't exist yet (asset was has_pdf only at expand time) — create and insert.
    var detailEls = document.querySelectorAll('.asset-detail');
    var targetDetail = null;
    for (var i = 0; i < detailEls.length; i++) {
      var row = detailEls[i].closest('[data-id]');
      if (row && row.getAttribute('data-id') === String(assetId)) {
        targetDetail = detailEls[i];
        break;
      }
    }
    if (!targetDetail) return;
    var newBtn = document.createElement('button');
    newBtn.type = 'button';
    newBtn.className = 'new-variant-btn sb-btn sb-btn--ghost sb-mt-2';
    newBtn.setAttribute('data-asset-id', String(assetId));
    newBtn.textContent = '+ New version';
    newBtn.addEventListener('click', function () {
      openSynthModal(assetId, null, true, variantListEl, null, base, bannerEl);
    });
    var list = targetDetail.querySelector('.variant-list');
    if (list) {
      targetDetail.insertBefore(newBtn, list);
    } else {
      targetDetail.appendChild(newBtn);
    }
  }

  // ---------------------------------------------------------------------------
  // OMR flow (DB-backed queue)
  // ---------------------------------------------------------------------------

  function runOmr(assetId, omrBtn, statusEl, variantListEl, base, bannerEl, onRasterised, makeViewFn, restoreLabel) {
    fetch(base + '/' + assetId + '/parts', { method: 'POST' })
      .then(function (r) { return r.json().then(function (d) { return { ok: r.ok, status: r.status, data: d }; }); })
      .then(function (res) {
        if (res.status === 409) {
          // Already done \u2014 should not normally happen from the UI, but handle gracefully.
          omrBtn.textContent = 'Already read';
          return;
        }
        if (!res.ok) {
          omrBtn.disabled = false;
          omrBtn.textContent = restoreLabel || 'Read score';
          if (res.status === 503) show503Banner(bannerEl, res.data);
          statusEl.textContent = (res.data && res.data.message) || 'Failed to start';
          return;
        }
        // 200 (already queued/running) or 202 (newly queued).
        omrBtn.textContent = 'Reading queued\u2026';
        omrBtn.disabled = true;
        // Update the list-row slot immediately (XSS-safe via textContent in updateOmrSlot).
        var row = document.querySelector('[data-id="' + assetId + '"]');
        if (row) {
          var slot = row.querySelector('[data-omr-id="' + assetId + '"]');
          if (slot) updateOmrSlot(slot, { omr_state: res.data.omr_state || 'queued' });
        }
        // Start list polling to detect completion.
        if (_listPollBase) startListPolling(_listPollBase, _listPollEl, _listPollEmptyEl, _listPollErrorEl, _listPollBannerEl);
      })
      .catch(function (err) {
        omrBtn.disabled = false;
        omrBtn.textContent = restoreLabel || 'Read score';
        statusEl.textContent = 'Failed: ' + err.message;
      });
  }

  function extractMidi(assetId, partIndices, statusEl, onSuccess, onFailure, base, bannerEl) {
    fetch(base + '/' + assetId + '/midi', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ part_indices: partIndices }),
    })
      .then(function (r) { return r.json().then(function (d) { return { ok: r.ok, status: r.status, data: d }; }); })
      .then(function (res) {
        if (!res.ok) {
          if (res.status === 503) show503Banner(bannerEl, res.data);
          statusEl.textContent = (res.data && res.data.message) || 'MIDI extraction failed';
          if (onFailure) onFailure();
          return;
        }
        statusEl.textContent = res.data.bar_count + ' bars extracted';
        if (onSuccess) onSuccess();
      })
      .catch(function (err) {
        statusEl.textContent = 'MIDI extraction failed: ' + err.message;
        if (onFailure) onFailure();
      });
  }

  function rasterise(assetId, statusEl, base, bannerEl, onRasterised, onError) {
    fetch(base + '/' + assetId + '/rasterise', { method: 'POST' })
      .then(function (r) { return r.json().then(function (d) { return { ok: r.ok, status: r.status, data: d }; }); })
      .then(function (res) {
        if (!res.ok) {
          if (res.status === 503) show503Banner(bannerEl, res.data);
          statusEl.textContent = (res.data && res.data.message) || 'Failed to prepare score';
          if (onError) onError();
          return;
        }
        statusEl.textContent = res.data.page_count + ' pages rasterised';
        // Fetch fresh detail (with page_tokens) and notify caller.
        if (onRasterised) {
          fetch(base + '/' + assetId)
            .then(function (r) { return r.ok ? r.json() : null; })
            .then(function (d) { if (d) onRasterised(d); })
            .catch(function () { if (onError) onError(); });
        }
      })
      .catch(function (err) {
        statusEl.textContent = 'Failed to prepare score: ' + err.message;
        if (onError) onError();
      });
  }

  // ---------------------------------------------------------------------------
  // Synthesise
  // ---------------------------------------------------------------------------

  function synthesise(assetId, req, statusEl, variantListEl, base, bannerEl, resynFn, makeViewFn) {
    if (!req.label || !req.label.trim()) {
      if (statusEl) statusEl.textContent = 'Label is required';
      return;
    }
    if (!Number.isInteger(req.tempo_pct) || req.tempo_pct < 25 || req.tempo_pct > 300) {
      if (statusEl) statusEl.textContent = 'Tempo must be between 25 and 300';
      return;
    }
    if (!Number.isInteger(req.transpose_semitones) || req.transpose_semitones < -12 || req.transpose_semitones > 12) {
      if (statusEl) statusEl.textContent = 'Transpose must be between -12 and 12';
      return;
    }

    fetch(base + '/' + assetId + '/variants', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify(req),
    })
      .then(function (r) { return r.json().then(function (d) { return { ok: r.ok, status: r.status, data: d }; }); })
      .then(function (res) {
        if (!res.ok) {
          if (res.status === 503) show503Banner(bannerEl, res.data);
          if (statusEl) statusEl.textContent = (res.data && res.data.message) || 'Audio creation failed';
          return;
        }
        var displayReq = {
          id: res.data.id,
          label: res.data.label,
          token: res.data.token,
          tempo_pct: req.tempo_pct,
          transpose_semitones: req.transpose_semitones,
          respect_repeats: req.respect_repeats,
          score_page_tokens: [],
        };
        if (variantListEl) {
          var rowResynFn = resynFn || function (rReq) {
            synthesise(assetId, rReq, statusEl, variantListEl, base, bannerEl);
          };
          var rowViewFn = makeViewFn ? makeViewFn(displayReq) : null;
          variantListEl.prepend(renderVariantRow(assetId, displayReq, base, bannerEl, rowResynFn, rowViewFn));
          var assetRow = typeof variantListEl.closest === 'function' ? variantListEl.closest('.asset-row') : null;
          updateVariantCount(assetRow, +1);
        }
      })
      .catch(function (err) {
        if (statusEl) statusEl.textContent = 'Audio creation failed: ' + err.message;
      });
  }

  function renderVariantRow(assetId, variant, base, bannerEl, synthesiseFn, viewScoreFn, assetHasPages) {
    var li = document.createElement('li');
    li.className = 'variant-row';

    var labelEl = document.createElement('span');
    labelEl.className = 'variant-label-text';
    labelEl.textContent = variant.label;

    var metaEl = document.createElement('span');
    metaEl.className = 'variant-meta';
    metaEl.textContent = variant.tempo_pct + '% · ' + (variant.transpose_semitones >= 0 ? '+' : '') + variant.transpose_semitones + ' semitones';

    var audio = document.createElement('audio');
    audio.className = 'variant-audio';
    audio.controls = true;
    audio.preload = 'none';
    audio.src = '/api/media/' + variant.token;

    var deleteBtn = document.createElement('button');
    deleteBtn.type = 'button';
    deleteBtn.className = 'variant-delete-btn';
    deleteBtn.textContent = 'Delete';
    deleteBtn.addEventListener('click', function () {
      confirmDeleteVariant(assetId, variant.id, li, base, globalThis.confirm, globalThis.alert);
    });

    li.appendChild(labelEl);
    li.appendChild(metaEl);
    li.appendChild(audio);
    if (synthesiseFn) {
      var resynBtn = document.createElement('button');
      resynBtn.type = 'button';
      resynBtn.className = 'variant-resynth-btn';
      resynBtn.textContent = 'Update audio';
      resynBtn.addEventListener('click', function () {
        synthesiseFn({
          label: variant.label,
          tempo_pct: variant.tempo_pct,
          transpose_semitones: variant.transpose_semitones,
          respect_repeats: variant.respect_repeats || false,
        });
      });
      li.appendChild(resynBtn);
    }
    if (viewScoreFn) {
      var scoreStatus = variant.score_render_status || 'pending';
      var hasPages = (variant.score_page_tokens && variant.score_page_tokens.length > 0) || assetHasPages;
      if (scoreStatus === 'done' || hasPages) {
        var scoreBtn = document.createElement('button');
        scoreBtn.type = 'button';
        scoreBtn.className = 'variant-score-btn';
        scoreBtn.textContent = 'View Score';
        scoreBtn.addEventListener('click', function () { viewScoreFn(); });
        li.appendChild(scoreBtn);
      } else if (scoreStatus === 'failed') {
        var retryBtn = document.createElement('button');
        retryBtn.type = 'button';
        retryBtn.className = 'variant-score-btn variant-score-btn--retry';
        retryBtn.textContent = 'Retry';
        retryBtn.addEventListener('click', function () {
          retryBtn.disabled = true;
          retryBtn.textContent = 'Retrying\u2026';
          fetch(base + '/' + assetId + '/variants/' + variant.id + '/render-score', { method: 'POST' })
            .then(function (r) { return r.json().then(function (d) { return { ok: r.ok, data: d }; }); })
            .then(function (res) {
              if (!res.ok) {
                retryBtn.disabled = false;
                retryBtn.textContent = 'Retry';
                return;
              }
              // Replace the retry button with a "rendering" indicator while polling.
              retryBtn.replaceWith(document.createTextNode('Preparing score view\u2026'));
            })
            .catch(function () {
              retryBtn.disabled = false;
              retryBtn.textContent = 'Retry';
            });
        });
        li.appendChild(retryBtn);
      } else {
        // pending or rendering — informational text only
        var renderingText = document.createElement('span');
        renderingText.className = 'variant-score-rendering';
        renderingText.textContent = 'Preparing score view\u2026';
        li.appendChild(renderingText);
      }
    }
    li.appendChild(deleteBtn);
    return li;
  }

  // ---------------------------------------------------------------------------
  // Delete
  // ---------------------------------------------------------------------------

  function updateVariantCount(assetRow, delta) {
    if (!assetRow) return;
    var countEl = assetRow.querySelector('.asset-variant-count');
    if (!countEl) return;
    var n = parseInt(countEl.textContent, 10);
    if (!isNaN(n)) countEl.textContent = String(Math.max(0, n + delta));
  }

  function doDelete(url, li, confirmFn, prompt, alertFn, onRemoved) {
    if (!confirmFn(prompt)) return;
    fetch(url, { method: 'DELETE' })
      .then(function (r) {
        if (r.status === 204) { li.remove(); if (onRemoved) onRemoved(); return; }
        return r.json().then(function (d) { alertFn((d && d.message) || 'Delete failed'); });
      })
      .catch(function (err) { alertFn('Delete failed: ' + err.message); });
  }

  function confirmDelete(assetId, title, li, base, confirmFn, alertFn) {
    var safeTitle = title.replace(/[\r\n]/g, ' ');
    doDelete(base + '/' + assetId, li, confirmFn, 'Delete "' + safeTitle + '"? This cannot be undone.', alertFn);
  }

  function confirmDeleteVariant(assetId, variantId, variantLi, base, confirmFn, alertFn) {
    var assetRow = variantLi.closest('.asset-row');
    doDelete(base + '/' + assetId + '/variants/' + variantId, variantLi, confirmFn, 'Delete this variant?', alertFn, function () {
      updateVariantCount(assetRow, -1);
    });
  }

  // ---------------------------------------------------------------------------
  // Upload
  // ---------------------------------------------------------------------------

  function startUpload(opts) {
    var files = opts.files;  // Array-like; may be single or multiple PDFs
    var title = (opts.title || '').trim();
    var progressEl = opts.progressEl;
    var errorEl = opts.errorEl;
    var uploadBtn = opts.uploadBtn;
    var base = opts.BASE;
    var loadAssetsFn = opts.loadAssets;
    var listEl = opts.listEl;
    var emptyEl = opts.emptyEl;
    var assetsErrorEl = opts.assetsErrorEl;
    var bannerEl = opts.bannerEl;

    errorEl.hidden = true;
    if (!files || files.length === 0) {
      errorEl.hidden = false;
      errorEl.textContent = 'Please select a file';
      return;
    }
    if (!title) {
      errorEl.hidden = false;
      errorEl.textContent = 'Title is required';
      return;
    }
    var encoded = new TextEncoder().encode(title);
    if (encoded.length > 255) {
      errorEl.hidden = false;
      errorEl.textContent = 'Title is too long (max 255 bytes)';
      return;
    }

    // Multi-PDF: all files must be PDFs.
    if (files.length > 1) {
      for (var i = 0; i < files.length; i++) {
        if (!files[i].name.toLowerCase().endsWith('.pdf') && files[i].type !== 'application/pdf') {
          errorEl.hidden = false;
          errorEl.textContent = 'When uploading multiple files, all must be PDFs';
          return;
        }
      }
    }

    progressEl.hidden = false;
    uploadBtn.disabled = true;

    var fetchPromise;
    if (files.length > 1) {
      // Multi-PDF: use multipart form upload.
      var fd = new FormData();
      fd.append('title', title);
      for (var j = 0; j < files.length; j++) {
        fd.append('pdf_' + (j + 1), files[j]);
      }
      fetchPromise = fetch(base + '/multi', { method: 'POST', body: fd });
    } else {
      // Single file: use existing raw body upload.
      var file = files[0];
      fetchPromise = fetch(base, {
        method: 'POST',
        headers: { 'X-Title': title, 'Content-Type': file.type || 'application/octet-stream' },
        body: file,
      });
    }

    fetchPromise
      .then(function (r) { return r.json().then(function (d) { return { ok: r.ok, status: r.status, data: d }; }); })
      .then(function (res) {
        progressEl.hidden = true;
        uploadBtn.disabled = false;
        if (!res.ok) {
          errorEl.hidden = false;
          errorEl.textContent = (res.data && res.data.message) || 'Upload failed';
          return;
        }
        if (opts.clearTitle) opts.clearTitle();
        opts.clearFile && opts.clearFile();
        // onSuccess must run before loadAssets so _pendingAutoExpandId is set before renderSummary.
        if (opts.onSuccess) opts.onSuccess(res.data);
        loadAssetsFn(base, listEl, emptyEl, assetsErrorEl, bannerEl);
      })
      .catch(function (err) {
        progressEl.hidden = true;
        uploadBtn.disabled = false;
        errorEl.hidden = false;
        errorEl.textContent = 'Upload failed: ' + err.message;
      });
  }

  // ---------------------------------------------------------------------------
  // Browser-only file upload init
  // ---------------------------------------------------------------------------

  function initUpload(bannerEl) {
    var dropZone = document.getElementById('drop-zone');
    var fileInput = document.getElementById('file-input');
    var uploadBtn = document.getElementById('upload-btn');
    var titleInput = document.getElementById('title-input');
    var progressEl = document.getElementById('upload-progress');
    var errorEl = document.getElementById('upload-error');
    var multiHint = document.getElementById('multi-pdf-hint');
    var listEl = document.getElementById('asset-list');
    var emptyEl = document.getElementById('assets-empty');
    var assetsErrorEl = document.getElementById('assets-error');
    var pendingFiles = null;  // FileList or array

    function setPendingFiles(fileList) {
      pendingFiles = fileList && fileList.length ? fileList : null;
      if (multiHint) multiHint.hidden = !pendingFiles || pendingFiles.length <= 1;
    }

    dropZone.addEventListener('dragover', function (e) {
      e.preventDefault();
      dropZone.classList.add('drop-zone--active');
    });
    dropZone.addEventListener('dragenter', function (e) {
      e.preventDefault();
      dropZone.classList.add('drop-zone--active');
    });
    dropZone.addEventListener('dragleave', function () {
      dropZone.classList.remove('drop-zone--active');
    });
    dropZone.addEventListener('drop', function (e) {
      e.preventDefault();
      dropZone.classList.remove('drop-zone--active');
      if (e.dataTransfer.files.length) setPendingFiles(e.dataTransfer.files);
    });
    fileInput.addEventListener('change', function () {
      if (fileInput.files.length) setPendingFiles(fileInput.files);
    });
    uploadBtn.addEventListener('click', function () {
      startUpload({
        files: pendingFiles,
        title: titleInput.value,
        uploadBtn: uploadBtn,
        progressEl: progressEl,
        errorEl: errorEl,
        BASE: BASE,
        loadAssets: loadAssets,
        listEl: listEl,
        emptyEl: emptyEl,
        assetsErrorEl: assetsErrorEl,
        bannerEl: bannerEl,
        clearTitle: function () { titleInput.value = ''; },
        clearFile: function () { setPendingFiles(null); fileInput.value = ''; },
      });
    });
  }

  // ---------------------------------------------------------------------------
  // Score modal (sheet music + audio playthrough)
  // ---------------------------------------------------------------------------

  function initScoreModal() {
    var dialog = document.getElementById('score-modal');
    if (!dialog) return;
    document.getElementById('score-modal-close').addEventListener('click', function () {
      dialog.close();
    });
    // Clicking the backdrop (the dialog element itself, not its content) closes the modal.
    dialog.addEventListener('click', function (e) {
      if (e.target === dialog) dialog.close();
    });
    dialog.addEventListener('close', function () {
      if (_scoreAudio) { _scoreAudio.pause(); }
    });
  }

  function openScoreModal(detail, base, preSelectVariantId, useScorePages) {
    var dialog = document.getElementById('score-modal');
    if (!dialog) return;

    _scoreTimings = Array.isArray(detail.bar_timings) ? detail.bar_timings : [];
    _scoreBarCoords = Array.isArray(detail.bar_coords) ? detail.bar_coords : [];
    _scoreTempoPct = 100;

    document.getElementById('score-modal-title').textContent = detail.title;

    // Variant selector
    var variantSel = document.getElementById('score-modal-variant-select');
    variantSel.textContent = '';
    var hasVariants = detail.variants && detail.variants.length > 0;
    document.getElementById('score-modal-audio-section').hidden = !hasVariants;
    if (hasVariants) {
      detail.variants.forEach(function (v) {
        var opt = document.createElement('option');
        opt.value = '/api/media/' + v.token;
        opt.setAttribute('data-tempo', String(v.tempo_pct));
        opt.setAttribute('data-variant-id', String(v.id));
        opt.textContent = v.label + ' \u2014 ' + v.tempo_pct + '%';
        variantSel.appendChild(opt);
      });
      // Pre-select the requested variant, falling back to the first.
      var selectedIdx = 0;
      if (preSelectVariantId != null) {
        for (var vi = 0; vi < variantSel.options.length; vi++) {
          if (variantSel.options[vi].getAttribute('data-variant-id') === String(preSelectVariantId)) {
            selectedIdx = vi; break;
          }
        }
      }
      variantSel.selectedIndex = selectedIdx;
      _scoreTempoPct = parseInt(variantSel.options[selectedIdx].getAttribute('data-tempo'), 10) || 100;
    }

    // Audio element — rebuild fresh each open
    var audioContainer = document.getElementById('score-modal-audio-container');
    audioContainer.textContent = '';
    var audioEl = document.createElement('audio');
    audioEl.className = 'score-modal__audio';
    audioEl.controls = true;
    audioEl.preload = 'none';
    audioEl.src = hasVariants ? variantSel.value : '';
    audioContainer.appendChild(audioEl);
    _scoreAudio = audioEl;

    variantSel.onchange = function () {
      var selOpt = variantSel.options[variantSel.selectedIndex];
      _scoreTempoPct = parseInt(selOpt.getAttribute('data-tempo'), 10) || 100;
      audioEl.pause();
      audioEl.src = variantSel.value;
      audioEl.load();
    };

    audioEl.addEventListener('timeupdate', scoreHighlightBar);
    audioEl.addEventListener('ended', scoreClearHighlights);
    audioEl.addEventListener('seeked', scoreHighlightBar);

    // Pages — use score_page_tokens (SVG, selected voices) or page_tokens (full PDF raster).
    var pageTokens = useScorePages ? (detail.score_page_tokens || []) : (detail.page_tokens || []);
    var pagesEl = document.getElementById('score-modal-pages');
    pagesEl.textContent = '';
    if (pageTokens.length === 0) {
      var msg = document.createElement('p');
      msg.className = 'score-modal__no-pages';
      msg.textContent = useScorePages ? 'Score rendering in progress\u2026' : 'No pages available.';
      pagesEl.appendChild(msg);
    } else {
      pageTokens.forEach(function (token, pageIdx) {
        var wrapper = document.createElement('div');
        wrapper.className = 'score-page';
        wrapper.setAttribute('data-page', String(pageIdx));
        var img = document.createElement('img');
        img.src = '/api/media/' + token;
        img.className = 'score-page__img';
        img.alt = 'Page ' + (pageIdx + 1);
        var canvas = document.createElement('canvas');
        canvas.className = 'score-page__overlay';
        img.addEventListener('load', function () {
          canvas.width = img.naturalWidth;
          canvas.height = img.naturalHeight;
        });
        wrapper.appendChild(img);
        wrapper.appendChild(canvas);
        pagesEl.appendChild(wrapper);
      });
    }

    dialog.showModal();
  }

  function scoreHighlightBar() {
    if (!_scoreAudio || !_scoreTimings.length || !_scoreBarCoords.length) return;
    var scaledTime = _scoreAudio.currentTime * (_scoreTempoPct / 100);

    var currentBar = _scoreTimings[0].bar;
    for (var i = 0; i < _scoreTimings.length; i++) {
      if (_scoreTimings[i].time_s <= scaledTime) {
        currentBar = _scoreTimings[i].bar;
      } else { break; }
    }

    var coord = null;
    for (var j = 0; j < _scoreBarCoords.length; j++) {
      if (_scoreBarCoords[j].bar === currentBar) { coord = _scoreBarCoords[j]; break; }
    }
    if (!coord) return;

    var pages = document.querySelectorAll('.score-page');
    var pagesEl = document.getElementById('score-modal-pages');
    for (var k = 0; k < pages.length; k++) {
      var canvas = pages[k].querySelector('.score-page__overlay');
      if (!canvas || !canvas.width) continue;
      var ctx = canvas.getContext('2d');
      ctx.clearRect(0, 0, canvas.width, canvas.height);
      if (parseInt(pages[k].getAttribute('data-page'), 10) === coord.page) {
        ctx.fillStyle = 'rgba(255, 200, 0, 0.42)';
        ctx.fillRect(
          coord.x_frac * canvas.width,
          coord.y_frac * canvas.height,
          coord.w_frac * canvas.width,
          coord.h_frac * canvas.height
        );
        // Smooth-scroll the pages container so the highlighted measure sits
        // in the upper third of the viewport, leaving room for upcoming bars.
        if (pagesEl) {
          var pageRect = pages[k].getBoundingClientRect();
          var containerRect = pagesEl.getBoundingClientRect();
          var highlightTopRel = (pageRect.top - containerRect.top) + coord.y_frac * pageRect.height;
          var desiredOffset = pagesEl.clientHeight * 0.3;
          pagesEl.scrollBy({
            top: highlightTopRel - desiredOffset,
            behavior: 'smooth',
          });
        }
      }
    }
  }

  function scoreClearHighlights() {
    var canvases = document.querySelectorAll('.score-page__overlay');
    for (var i = 0; i < canvases.length; i++) {
      var c = canvases[i];
      if (c.width) c.getContext('2d').clearRect(0, 0, c.width, c.height);
    }
  }

  // ---------------------------------------------------------------------------
  // MIDI helpers (pure functions — no DOM, no module state)
  // ---------------------------------------------------------------------------

  // Standard variable-length quantity encoding (MIDI spec section 1).
  // Throws RangeError for negative values to surface upstream delta-timing bugs.
  function encodeVlq(value) {
    if (value < 0) throw new RangeError('encodeVlq: value must be >= 0');
    if (value === 0) return [0x00];
    var bytes = [];
    bytes.push(value & 0x7F);
    value = value >>> 7;
    while (value > 0) {
      bytes.push((value & 0x7F) | 0x80);
      value = value >>> 7;
    }
    bytes.reverse();
    return bytes;
  }

  function midiNoteToName(note) {
    var names = ['C', 'C#', 'D', 'D#', 'E', 'F', 'F#', 'G', 'G#', 'A', 'A#', 'B'];
    return names[note % 12] + (Math.floor(note / 12) - 1);
  }

  // Serialize captured events to a Type-1 MIDI file (Uint8Array).
  // opts: { ticksPerBeat?: number (default 480), bpm?: number (default 120) }
  // Throws RangeError for bpm <= 0 or ticksPerBeat <= 0.
  // Negative elapsedMs values are clamped to 0.
  function serializeMidi(events, opts) {
    var ticksPerBeat = (opts && opts.ticksPerBeat != null) ? opts.ticksPerBeat : 480;
    var bpm = (opts && opts.bpm != null) ? opts.bpm : 120;
    if (typeof ticksPerBeat !== 'number' || ticksPerBeat <= 0) {
      throw new RangeError('ticksPerBeat must be > 0');
    }
    if (ticksPerBeat > 32767) {
      throw new RangeError('ticksPerBeat must be <= 32767 (MIDI PPQ limit)');
    }
    if (typeof bpm !== 'number' || bpm <= 0) {
      throw new RangeError('bpm must be > 0');
    }

    var microsPerBeat = Math.round(60000000 / bpm);
    var msPerBeat = 60000 / bpm;

    // Track 0: tempo + end-of-track (11 bytes)
    var tempoBytes = [
      0x00,                               // delta VLQ = 0
      0xFF, 0x51, 0x03,                   // set-tempo meta event
      (microsPerBeat >>> 16) & 0xFF,
      (microsPerBeat >>> 8) & 0xFF,
      microsPerBeat & 0xFF,
      0x00, 0xFF, 0x2F, 0x00,             // end-of-track
    ];

    // Track 1: note events + end-of-track
    var noteBytes = [];
    var lastTick = 0;
    for (var i = 0; i < events.length; i++) {
      var ev = events[i];
      var elapsedMs = Math.max(0, ev.elapsedMs != null ? ev.elapsedMs : 0);
      var tick = Math.round(elapsedMs * ticksPerBeat / msPerBeat);
      var delta = tick - lastTick;
      lastTick = tick;
      var vlq = encodeVlq(delta);
      for (var j = 0; j < vlq.length; j++) noteBytes.push(vlq[j]);
      var statusByte;
      if (ev.type === 'note_on') {
        statusByte = 0x90 | (ev.channel & 0x0F);
      } else if (ev.type === 'note_off') {
        statusByte = 0x80 | (ev.channel & 0x0F);
      } else {
        statusByte = 0xB0 | (ev.channel & 0x0F);
      }
      noteBytes.push(statusByte, ev.data1 & 0xFF, ev.data2 & 0xFF);
    }
    noteBytes.push(0x00, 0xFF, 0x2F, 0x00); // end-of-track

    var totalSize = 14 + 8 + tempoBytes.length + 8 + noteBytes.length;
    var buf = new Uint8Array(totalSize);
    var pos = 0;

    function w32(v) {
      buf[pos++] = (v >>> 24) & 0xFF;
      buf[pos++] = (v >>> 16) & 0xFF;
      buf[pos++] = (v >>> 8) & 0xFF;
      buf[pos++] = v & 0xFF;
    }
    function w16(v) {
      buf[pos++] = (v >>> 8) & 0xFF;
      buf[pos++] = v & 0xFF;
    }
    function wArr(arr) {
      for (var k = 0; k < arr.length; k++) buf[pos++] = arr[k];
    }

    // MThd
    buf[pos++] = 0x4D; buf[pos++] = 0x54; buf[pos++] = 0x68; buf[pos++] = 0x64;
    w32(6);
    w16(1);             // format: Type-1
    w16(2);             // numTracks: 2
    w16(ticksPerBeat);

    // MTrk (tempo)
    buf[pos++] = 0x4D; buf[pos++] = 0x54; buf[pos++] = 0x72; buf[pos++] = 0x6B;
    w32(tempoBytes.length);
    wArr(tempoBytes);

    // MTrk (notes)
    buf[pos++] = 0x4D; buf[pos++] = 0x54; buf[pos++] = 0x72; buf[pos++] = 0x6B;
    w32(noteBytes.length);
    wArr(noteBytes);

    return buf;
  }

  // ---------------------------------------------------------------------------
  // MIDI recording — message handler (exported for unit tests)
  // ---------------------------------------------------------------------------

  // Process a single MIDI message against an explicit state object.
  // state: { recording, captureStart, events, heldNotes, port, noteDisplayEl, statusEl }
  // evt: { data: Uint8Array-like, timeStamp: number }
  // Returns: 'ignored' | 'pushed' | 'capped'
  function handleMidiMessage(state, evt) {
    if (!state.recording) return 'ignored';
    var data = evt.data;
    if (!data || data.length < 1) return 'ignored';

    var status = data[0] & 0xFF;
    var statusType = status & 0xF0;
    var channel = status & 0x0F;

    // Accept note_off (0x8n), note_on (0x9n), control_change (0xBn) only.
    if (statusType !== 0x80 && statusType !== 0x90 && statusType !== 0xB0) return 'ignored';

    var data1 = data.length > 1 ? (data[1] & 0xFF) : 0;
    var data2 = data.length > 2 ? (data[2] & 0xFF) : 0;
    var elapsedMs = Math.max(0, (evt.timeStamp != null ? evt.timeStamp : 0) - state.captureStart);

    var type;
    if (statusType === 0x90 && data2 > 0) {
      type = 'note_on';
    } else if (statusType === 0x80 || statusType === 0x90) {
      // note_off or note_on with velocity 0 (normalised to note_off)
      type = 'note_off';
    } else {
      type = 'control_change';
    }

    // Auto-stop at event cap; do NOT push the cap-triggering event.
    if (state.events.length >= 10000) {
      state.recording = false;
      if (state.port) state.port.onmidimessage = null;
      if (state.statusEl) {
        state.statusEl.textContent = 'Recording limit reached (10 000 events). Click Stop to save.';
      }
      return 'capped';
    }

    state.events.push({ elapsedMs: elapsedMs, type: type, channel: channel, data1: data1, data2: data2 });

    if (type === 'note_on') {
      state.heldNotes[data1] = true;
    } else if (type === 'note_off') {
      delete state.heldNotes[data1];
    }

    if (state.noteDisplayEl) {
      var held = Object.keys(state.heldNotes).map(Number).sort(function (a, b) { return a - b; });
      state.noteDisplayEl.textContent = held.length > 0 ? held.map(midiNoteToName).join(' ') : '';
    }

    return 'pushed';
  }

  // ---------------------------------------------------------------------------
  // MIDI recording — device management and capture lifecycle
  // ---------------------------------------------------------------------------

  function getMidiInputs() {
    if (!_midiAccess) return [];
    var inputs = [];
    _midiAccess.inputs.forEach(function (port) { inputs.push(port); });
    return inputs;
  }

  function updateMidiDevicePicker() {
    var inputs = getMidiInputs();
    var section = document.getElementById('midi-record-section');
    var deviceRow = document.getElementById('midi-device-row');
    var deviceSelect = document.getElementById('midi-device-select');

    if (inputs.length === 0) return;

    if (section) section.hidden = false;

    if (!deviceRow || !deviceSelect) return;
    deviceRow.hidden = inputs.length <= 1;
    if (inputs.length > 1) {
      deviceSelect.replaceChildren();
      inputs.forEach(function (port) {
        var option = document.createElement('option');
        option.value = port.id;
        option.textContent = port.name; // XSS safe: textContent only, never innerHTML
        deviceSelect.appendChild(option);
      });
    }
  }

  // accessProvider: optional injectable for tests; defaults to navigator.requestMIDIAccess.
  function initMidiRecording(bannerEl, accessProvider) {
    var requestAccess = accessProvider ||
      (typeof navigator !== 'undefined' && navigator.requestMIDIAccess &&
        navigator.requestMIDIAccess.bind(navigator));

    if (!requestAccess) {
      var noteEl = document.getElementById('midi-unavailable-note');
      if (noteEl) noteEl.hidden = false;
      return;
    }
    requestAccess({ sysex: false }).then(function (access) {
      _midiAccess = access;
      _midiAccess.onstatechange = function () {
        updateMidiDevicePicker();
      };
      updateMidiDevicePicker();
    }).catch(function () {
      var noteEl = document.getElementById('midi-unavailable-note');
      if (noteEl) noteEl.hidden = false;
    });
  }

  function getSelectedPort() {
    var inputs = getMidiInputs();
    if (inputs.length === 0) return null;
    if (inputs.length === 1) return inputs[0];
    var select = document.getElementById('midi-device-select');
    if (select && select.value) {
      for (var i = 0; i < inputs.length; i++) {
        if (inputs[i].id === select.value) return inputs[i];
      }
    }
    return inputs[0];
  }

  function startMidiCapture() {
    var port = getSelectedPort();
    if (!port) return;

    _midiState.recording = true;
    _midiState.captureStart = typeof performance !== 'undefined' ? performance.now() : 0;
    _midiState.events = [];
    _midiState.heldNotes = {};
    _midiState.port = port;
    _midiState.noteDisplayEl = document.getElementById('midi-note-display');
    _midiState.statusEl = document.getElementById('midi-error');

    port.onmidimessage = function (evt) {
      handleMidiMessage(_midiState, evt);
    };

    var recordBtn = document.getElementById('midi-record-btn');
    var stopBtn = document.getElementById('midi-stop-btn');
    if (recordBtn) recordBtn.hidden = true;
    if (stopBtn) stopBtn.hidden = false;
    if (_midiState.noteDisplayEl) {
      _midiState.noteDisplayEl.textContent = '';
      _midiState.noteDisplayEl.hidden = false;
    }
    if (_midiState.statusEl) _midiState.statusEl.hidden = true;
  }

  // Stops recording, detaches the MIDI handler, returns a copy of captured events.
  function stopMidiCapture() {
    _midiState.recording = false;
    if (_midiState.port) {
      _midiState.port.onmidimessage = null;
    }
    var result = _midiState.events.slice();
    _midiState.events = [];
    _midiState.heldNotes = {};

    var recordBtn = document.getElementById('midi-record-btn');
    var stopBtn = document.getElementById('midi-stop-btn');
    var noteDisplay = document.getElementById('midi-note-display');
    if (recordBtn) recordBtn.hidden = false;
    if (stopBtn) stopBtn.hidden = true;
    if (noteDisplay) noteDisplay.hidden = true;

    return result;
  }

  // ---------------------------------------------------------------------------
  // MIDI upload
  // ---------------------------------------------------------------------------

  function initMidiUploadControls(bannerEl) {
    var midiRecordBtn = document.getElementById('midi-record-btn');
    var midiStopBtn = document.getElementById('midi-stop-btn');
    var midiTitleInput = document.getElementById('midi-title-input');
    var midiProgressEl = document.getElementById('midi-upload-progress');
    var midiErrorEl = document.getElementById('midi-error');
    var listEl = document.getElementById('asset-list');
    var emptyEl = document.getElementById('assets-empty');
    var assetsErrorEl = document.getElementById('assets-error');

    if (midiRecordBtn) {
      midiRecordBtn.addEventListener('click', function () {
        startMidiCapture();
      });
    }

    if (midiStopBtn) {
      midiStopBtn.addEventListener('click', function () {
        var events = stopMidiCapture();
        var midiBytes;
        try {
          midiBytes = serializeMidi(events);
        } catch (e) {
          if (midiErrorEl) {
            midiErrorEl.hidden = false;
            midiErrorEl.textContent = 'MIDI serialization failed: ' + e.message;
          }
          return;
        }
        var blob = new Blob([midiBytes], { type: 'audio/midi' });
        startUpload({
          file: blob,
          title: midiTitleInput ? midiTitleInput.value : '',
          uploadBtn: midiRecordBtn,
          progressEl: midiProgressEl,
          errorEl: midiErrorEl,
          BASE: BASE,
          loadAssets: loadAssets,
          listEl: listEl,
          emptyEl: emptyEl,
          assetsErrorEl: assetsErrorEl,
          bannerEl: bannerEl,
          clearTitle: function () { if (midiTitleInput) midiTitleInput.value = ''; },
          onSuccess: function (data) {
            if (data && data.id != null) _pendingAutoExpandId = data.id;
          },
        });
      });
    }
  }

  // ---------------------------------------------------------------------------
  // Synthesis modal
  // ---------------------------------------------------------------------------

  function openSynthModal(assetId, parts, hasMidi, variantListEl, prefill, base, bannerEl, makeViewFn) {
    var dialog = document.getElementById('synth-modal');
    if (!dialog) return;

    // Guard: cannot synthesise without either existing MIDI/musicxml or parts to extract from.
    if (!hasMidi && (!parts || parts.length === 0)) {
      return;
    }

    // Store state for the submit handler.
    _modalAssetId = assetId;
    _modalHasMidi = hasMidi;
    _modalVariantListEl = variantListEl;
    _modalBase = base;
    _modalBannerEl = bannerEl;
    _modalMakeViewFn = makeViewFn || null;
    _modalResynFn = function (variant) {
      openSynthModal(assetId, null, true, variantListEl, {
        label: variant.label,
        tempo_pct: variant.tempo_pct,
        transpose_semitones: variant.transpose_semitones,
      }, base, bannerEl);
    };

    // Populate / reset form.
    var labelInput = document.getElementById('synth-modal-label');
    var tempoInput = document.getElementById('synth-modal-tempo');
    var transposeInput = document.getElementById('synth-modal-transpose');
    var voicesSection = dialog.querySelector('.synth-modal__voices');
    var voiceList = document.getElementById('synth-modal-voice-list');
    var voicesError = document.getElementById('synth-modal-voices-error');
    var statusP = document.getElementById('synth-modal-status');
    var submitBtn = document.getElementById('synth-modal-submit');

    if (labelInput) labelInput.value = prefill ? prefill.label : '';
    if (tempoInput) tempoInput.value = prefill ? String(prefill.tempo_pct) : '100';
    if (transposeInput) transposeInput.value = prefill ? String(prefill.transpose_semitones) : '0';
    if (statusP) { statusP.textContent = ''; statusP.hidden = true; }
    if (submitBtn) { submitBtn.disabled = false; submitBtn.textContent = 'Create Backing Track'; }
    if (voicesError) { voicesError.textContent = ''; voicesError.hidden = true; }

    // Voice checkboxes — shown when parts list is available (both first-time OMR and
    // re-synth after OMR has been run). This allows per-variant part selection.
    if (voicesSection) {
      if (parts && parts.length > 0) {
        voiceList.replaceChildren();
        parts.forEach(function (part) {
          var li = document.createElement('li');
          var lbl = document.createElement('label');
          var cb = document.createElement('input');
          cb.type = 'checkbox';
          cb.value = String(part.index); // backend-authoritative index (not array position)
          cb.checked = true;
          var span = document.createElement('span');
          span.textContent = part.name; // .textContent only — no innerHTML
          lbl.appendChild(cb);
          lbl.appendChild(span);
          li.appendChild(lbl);
          voiceList.appendChild(li);
        });
        voicesSection.hidden = false;
      } else {
        voicesSection.hidden = true;
      }
    }

    dialog.showModal();
  }

  // Submit handler body — extracted to keep initSynthModal under the logic-length threshold.
  function handleSynthSubmit(dialog, submitBtn, statusP, showError, resetSubmitBtn) {
    if (!statusP) return;
    statusP.hidden = true;

    var labelInput = document.getElementById('synth-modal-label');
    var tempoInput = document.getElementById('synth-modal-tempo');
    var transposeInput = document.getElementById('synth-modal-transpose');
    var voicesSection = dialog.querySelector('.synth-modal__voices');
    var voicesError = document.getElementById('synth-modal-voices-error');

    var label = labelInput ? labelInput.value : '';
    var tempo = tempoInput ? Number(tempoInput.value) : NaN;
    var transpose = transposeInput ? Number(transposeInput.value) : NaN;

    var nameErrorEl = document.getElementById('synth-modal-name-error');
    if (nameErrorEl) nameErrorEl.hidden = true;
    if (!label || !label.trim()) {
      if (nameErrorEl) { nameErrorEl.textContent = 'Name is required'; nameErrorEl.hidden = false; }
      else { showError('Name is required'); }
      return;
    }
    if (!Number.isInteger(tempo) || tempo < 25 || tempo > 300) { showError('Tempo must be between 25 and 300'); return; }
    if (!Number.isInteger(transpose) || transpose < -12 || transpose > 12) { showError('Transpose must be between \u221212 and +12'); return; }

    // Collect selected part indices from the voice picker (shown for both new-OMR and re-synth with parts).
    var checkedIndices = [];
    if (voicesSection && !voicesSection.hidden) {
      var checked = voicesSection.querySelectorAll('input[type=checkbox]:checked');
      if (!_modalHasMidi && checked.length === 0) {
        // Only mandatory when this is the first synthesis (no MIDI yet).
        if (voicesError) { voicesError.textContent = 'Select at least one part'; voicesError.hidden = false; }
        return;
      }
      checked.forEach(function (cb) { checkedIndices.push(Number(cb.value)); });
    }

    submitBtn.disabled = true;
    submitBtn.textContent = 'Creating audio\u2026';

    // Build the request object. Include part_indices when the voice picker is visible
    // so the server can extract a fresh per-variant MIDI for this part combination.
    var req = { label: label.trim(), tempo_pct: tempo, transpose_semitones: transpose, respect_repeats: false };
    if (checkedIndices.length > 0) {
      req.part_indices = checkedIndices;
    }
    var assetId = _modalAssetId;
    var hasMidi = _modalHasMidi;
    var variantListEl = _modalVariantListEl;
    var resynFn = _modalResynFn;
    var makeViewFn = _modalMakeViewFn;
    var base = _modalBase;
    var bannerEl = _modalBannerEl;

    var wrappedList = {
      prepend: function (el) {
        if (variantListEl) {
          variantListEl.prepend(el);
          updateVariantCount(variantListEl.closest('.asset-row'), +1);
        }
        dialog.close();
        if (!hasMidi) showNewVariantButton(assetId, variantListEl, base, bannerEl);
      }
    };

    function doSynth() {
      // statusProxy intercepts textContent assignments so that any error message
      // written by synthesise() also re-enables the submit button.
      var statusProxy = { _el: statusP };
      Object.defineProperty(statusProxy, 'textContent', {
        get: function () { return statusProxy._el ? statusProxy._el.textContent : ''; },
        set: function (v) {
          if (statusProxy._el) { statusProxy._el.textContent = v; statusProxy._el.hidden = !v; }
          if (v) resetSubmitBtn();
        },
      });
      synthesise(assetId, req, statusProxy, wrappedList, base, bannerEl, resynFn, makeViewFn);
    }

    if (!hasMidi) {
      // Legacy path: no musicxml yet — extract asset-level MIDI first, then synthesise.
      extractMidi(assetId, checkedIndices, statusP,
        function onSuccess() { doSynth(); },
        function onFailure() { resetSubmitBtn(); },
        base, bannerEl
      );
    } else {
      // musicxml (or raw MIDI) already exists — synthesise directly.
      // part_indices is included in req when a voice selection was made.
      doSynth();
    }
  }

  // ---------------------------------------------------------------------------
  // Share modal
  // ---------------------------------------------------------------------------

  function _buildShareControls(asset, base) {
    var shareBtn = document.createElement('button');
    shareBtn.type = 'button';
    shareBtn.className = 'asset-share-btn';
    shareBtn.setAttribute('aria-label', 'Share ' + asset.title + ' with students');
    shareBtn.textContent = 'Share';
    shareBtn.addEventListener('click', function () {
      openShareModal(asset.id, asset.title, base);
    });

    var shareBadge = document.createElement('span');
    shareBadge.className = 'asset-share-badge';
    shareBadge.setAttribute('data-share-badge', String(asset.id));
    if (asset.share_count > 0) {
      shareBadge.hidden = false;
      shareBadge.textContent = 'Shared with ' + asset.share_count +
        (asset.share_count === 1 ? ' student' : ' students');
    } else {
      shareBadge.hidden = true;
    }
    return { shareBtn: shareBtn, shareBadge: shareBadge };
  }

  function _renderShareCheckboxes(students, currentShareIds, bodyEl) {
    bodyEl.textContent = '';
    if (students.length === 0) {
      var empty = document.createElement('p');
      empty.textContent = 'No active students yet. Invite a student from the dashboard.';
      bodyEl.appendChild(empty);
      return;
    }
    var ul = document.createElement('ul');
    ul.className = 'share-modal__student-list';
    students.forEach(function (s) {
      var li = document.createElement('li');
      var label = document.createElement('label');
      label.className = 'share-modal__student-label';
      var cb = document.createElement('input');
      cb.type = 'checkbox';
      cb.value = String(s.student_id);
      cb.checked = currentShareIds.has(s.student_id);
      var nameSpan = document.createElement('span');
      nameSpan.textContent = s.display_name || s.email; // textContent — XSS guard
      label.appendChild(cb);
      label.appendChild(nameSpan);
      li.appendChild(label);
      ul.appendChild(li);
    });
    bodyEl.appendChild(ul);
  }

  function initShareModal() {
    var dialog = document.getElementById('share-modal');
    if (!dialog) return;

    var cancelBtn = document.getElementById('share-modal-cancel');
    var saveBtn = document.getElementById('share-modal-save');

    if (cancelBtn) {
      cancelBtn.addEventListener('click', function () { dialog.close(); });
    }
    dialog.addEventListener('cancel', function () { dialog.close(); });
    if (saveBtn) {
      saveBtn.addEventListener('click', saveShareModal);
    }
  }

  function openShareModal(assetId, assetTitle, base) {
    var dialog = document.getElementById('share-modal');
    var titleEl = document.getElementById('share-modal-title');
    var bodyEl = document.getElementById('share-modal-body');
    var statusEl = document.getElementById('share-modal-status');
    var saveBtn = document.getElementById('share-modal-save');
    if (!dialog) return;

    _shareModalAssetId = assetId;
    _shareModalBase = base;

    if (titleEl) titleEl.textContent = 'Share: ' + assetTitle; // textContent — XSS guard
    if (bodyEl) bodyEl.textContent = 'Loading…';
    if (statusEl) { statusEl.hidden = true; statusEl.textContent = ''; }
    if (saveBtn) { saveBtn.disabled = false; saveBtn.textContent = 'Save'; }

    dialog.showModal();

    Promise.all([
      fetch(_studentsBase, { credentials: 'include' }).then(function (r) {
        if (!r.ok) throw new Error('students ' + r.status);
        return r.json();
      }),
      fetch(base + '/' + assetId + '/shares', { credentials: 'include' }).then(function (r) {
        if (!r.ok) throw new Error('shares ' + r.status);
        return r.json();
      }),
    ]).then(function (results) {
      var students = (results[0] && results[0].students) || [];
      var shares = results[1] || [];
      var shareIds = new Set(shares.map(function (s) { return s.student_id; }));
      _originalShareIds = shareIds;
      if (bodyEl) _renderShareCheckboxes(students, shareIds, bodyEl);
    }).catch(function (err) {
      if (bodyEl) {
        bodyEl.textContent = 'Could not load students: ' + err.message;
      }
    });
  }

  function saveShareModal() {
    var dialog = document.getElementById('share-modal');
    var bodyEl = document.getElementById('share-modal-body');
    var statusEl = document.getElementById('share-modal-status');
    var saveBtn = document.getElementById('share-modal-save');

    if (!_shareModalAssetId || !_originalShareIds) return;

    var checkboxes = bodyEl ? bodyEl.querySelectorAll('input[type=checkbox]') : [];
    var tickedIds = new Set();
    Array.prototype.forEach.call(checkboxes, function (cb) {
      if (cb.checked) tickedIds.add(Number(cb.value));
    });

    // No-op: if ticked set equals _originalShareIds, close without any request.
    if (tickedIds.size === _originalShareIds.size) {
      var same = true;
      tickedIds.forEach(function (id) { if (!_originalShareIds.has(id)) same = false; });
      if (same) { if (dialog) dialog.close(); return; }
    }

    var newlyTicked = [];
    tickedIds.forEach(function (id) { if (!_originalShareIds.has(id)) newlyTicked.push(id); });
    var unticked = [];
    _originalShareIds.forEach(function (id) { if (!tickedIds.has(id)) unticked.push(id); });

    if (saveBtn) { saveBtn.disabled = true; saveBtn.textContent = 'Saving…'; }
    if (statusEl) { statusEl.hidden = true; statusEl.textContent = ''; }

    _executeSaveDiff(_shareModalAssetId, _shareModalBase, newlyTicked, unticked, tickedIds,
                     saveBtn, statusEl, dialog);
  }

  function _executeSaveDiff(assetId, base, newlyTicked, unticked, tickedIds,
                             saveBtn, statusEl, dialog) {
    var chunks = [];
    for (var i = 0; i < newlyTicked.length; i += SHARE_BATCH_SIZE) {
      chunks.push(newlyTicked.slice(i, i + SHARE_BATCH_SIZE));
    }
    var postRequests = chunks.map(function (chunk) {
      return fetch(base + '/' + assetId + '/shares', {
        method: 'POST',
        credentials: 'include',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ student_ids: chunk }),
      }).then(function (r) {
        if (!r.ok) throw new Error('share POST ' + r.status);
      });
    });
    var deleteRequests = unticked.map(function (id) {
      return fetch(base + '/' + assetId + '/shares/' + id, {
        method: 'DELETE',
        credentials: 'include',
      }).then(function (r) {
        if (!r.ok) throw new Error('share DELETE ' + r.status);
      });
    });

    Promise.all(postRequests.concat(deleteRequests)).then(function () {
      var newCount = tickedIds.size;
      var badge = document.querySelector('[data-share-badge="' + assetId + '"]');
      if (badge) {
        if (newCount > 0) {
          badge.textContent = 'Shared with ' + newCount + (newCount === 1 ? ' student' : ' students');
          badge.hidden = false;
        } else {
          badge.textContent = '';
          badge.hidden = true;
        }
      }
      if (dialog) dialog.close();
    }).catch(function (err) {
      if (saveBtn) { saveBtn.disabled = false; saveBtn.textContent = 'Save'; }
      if (statusEl) {
        statusEl.textContent = 'Save failed: ' + err.message;
        statusEl.hidden = false;
      }
    });
  }

  function _resetShareModal() {
    _shareModalAssetId = null;
    _shareModalBase = null;
    _originalShareIds = null;
  }

  // ---------------------------------------------------------------------------
  // Synth modal
  // ---------------------------------------------------------------------------

  function initSynthModal() {
    var dialog = document.getElementById('synth-modal');
    if (!dialog) return;

    // Fallback for browsers without native <dialog> support.
    if (typeof HTMLDialogElement === 'undefined') {
      dialog.setAttribute('role', 'dialog');
      dialog.setAttribute('aria-modal', 'true');
      dialog.showModal = function () { this.removeAttribute('hidden'); this.setAttribute('open', ''); };
      dialog.close = function () { this.setAttribute('hidden', ''); this.removeAttribute('open'); };
      dialog.setAttribute('hidden', '');
    }

    var submitBtn = document.getElementById('synth-modal-submit');
    var cancelBtn = document.getElementById('synth-modal-cancel');
    var statusP = document.getElementById('synth-modal-status');

    function showError(msg) {
      if (statusP) { statusP.textContent = msg; statusP.hidden = false; }
    }
    function resetSubmitBtn() {
      if (submitBtn) { submitBtn.disabled = false; submitBtn.textContent = 'Create Backing Track'; }
    }

    if (cancelBtn) {
      cancelBtn.addEventListener('click', function () { dialog.close(); });
    }

    // Submit registered once — reads module-scoped _modal* vars.
    if (submitBtn) {
      submitBtn.addEventListener('click', function () {
        handleSynthSubmit(dialog, submitBtn, statusP, showError, resetSubmitBtn);
      });
    }
  }

  // ---------------------------------------------------------------------------
  // Page init
  // ---------------------------------------------------------------------------

  function init() {
    var slug = location.pathname.replace(/^\/teach\//, '').replace(/\/library.*$/, '');
    BASE = '/teach/' + slug + '/library/assets';
    _studentsBase = '/teach/' + slug + '/students';
    document.getElementById('back-link').href = '/teach/' + slug + '/dashboard';
    var bannerEl = document.getElementById('sidecar-banner');
    document.getElementById('sidecar-banner-close')
      .addEventListener('click', function () { hide503Banner(bannerEl); });
    if (window.sbDevicePicker) window.sbDevicePicker.mount('audio-device-picker');
    initUpload(bannerEl);
    initShareModal();
    initSynthModal();
    initScoreModal();
    initMidiRecording(bannerEl);
    initMidiUploadControls(bannerEl);
    loadAssets(
      BASE,
      document.getElementById('asset-list'),
      document.getElementById('assets-empty'),
      document.getElementById('assets-error'),
      bannerEl
    );
  }

  if (typeof document !== 'undefined') {
    init();
  }

  return {
    loadAssets: loadAssets,
    renderSummary: renderSummary,
    renderOmrSlot: renderOmrSlot,
    updateOmrSlot: updateOmrSlot,
    renderVariantRow: renderVariantRow,
    expandAsset: expandAsset,
    runOmr: runOmr,
    startListPolling: startListPolling,
    stopListPolling: stopListPolling,
    extractMidi: extractMidi,
    rasterise: rasterise,
    synthesise: synthesise,
    openSynthModal: openSynthModal,
    initSynthModal: initSynthModal,
    confirmDelete: confirmDelete,
    confirmDeleteVariant: confirmDeleteVariant,
    show503Banner: show503Banner,
    hide503Banner: hide503Banner,
    startUpload: startUpload,
    // MIDI — exported for unit tests
    encodeVlq: encodeVlq,
    serializeMidi: serializeMidi,
    handleMidiMessage: handleMidiMessage,
    initMidiRecording: initMidiRecording,
    startMidiCapture: startMidiCapture,
    stopMidiCapture: stopMidiCapture,
    // Share modal
    openShareModal: openShareModal,
    saveShareModal: saveShareModal,
    initShareModal: initShareModal,
    _buildShareControls: _buildShareControls,
    _renderShareCheckboxes: _renderShareCheckboxes,
    _resetShareModal: _resetShareModal,
    _setStudentsBase: function (url) { _studentsBase = url; },
    // Test-only hooks
    _setPendingAutoExpandId: function (id) { _pendingAutoExpandId = id; },
    _setModalState: function (s) {
      if (s.assetId !== undefined) _modalAssetId = s.assetId;
      if (s.hasMidi !== undefined) _modalHasMidi = s.hasMidi;
      if (s.variantListEl !== undefined) _modalVariantListEl = s.variantListEl;
      if (s.resynFn !== undefined) _modalResynFn = s.resynFn;
      if (s.base !== undefined) _modalBase = s.base;
      if (s.bannerEl !== undefined) _modalBannerEl = s.bannerEl;
    },
  };
});
