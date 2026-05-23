"""File: sidecar/app.py
Purpose: Production Flask sidecar — stateless HTTP service for OMR, MIDI extraction,
         WAV synthesis, PDF rasterisation, and bar-timing/coord computation.
Role: Internal service called only by the Rust server. Never internet-facing.
      All state lives in the caller; this service accepts bytes in, returns bytes/JSON out.
Exports: Flask app (WSGI entry point)
Depends: flask, pipeline, ghostscript (gs), Audiveris (Java), FluidSynth
Invariants: Every non-/healthz endpoint requires Authorization: Bearer <SIDECAR_SECRET>.
            SIDECAR_SECRET must be set at startup; missing → process exits.
            Upload size is capped at MAX_UPLOAD_BYTES (env: SIDECAR_MAX_UPLOAD_BYTES) before processing.
            All temp files are cleaned up even on error.
            Audiveris-using endpoints (/omr, /bar-coords) share a process-wide
            BoundedSemaphore (env: SIDECAR_OMR_CONCURRENCY, default 1). When
            saturated they return 503/OMR_BUSY so the server can surface the
            "Sheet music tools unavailable" banner instead of queuing requests
            that would exhaust JVM heap.
            Runtime probes: at startup a background thread runs each binary once to
            verify it actually works (not just that it is on PATH). Results are
            cached in _runtime_probe_results and merged into /healthz. A binary
            that is on PATH but fails its runtime probe is reported as "degraded".
Last updated: Sprint 37 (2026-05-23) -- /omr-multi endpoint for multi-PDF assets; startup runtime probes to healthz
"""
from __future__ import annotations

import base64
import io
import json
import os
import shutil
import subprocess
import sys
import tempfile
import threading
import zipfile
from functools import wraps
from pathlib import Path

from flask import Flask, Response, jsonify, request

from pipeline import (
    AudiverisMissing,
    FluidSynthMissing,
    compute_bar_timings,
    extract_bar_coords_for_output,
    extract_bar_coords_from_svgs,
    extract_measure_coords,
    extract_parts_midi,
    list_parts,
    midi_to_wav,
    pdf_to_musicxml,
    rasterize_pdf_for_display,
    render_parts_to_svgs,
)

# ---------------------------------------------------------------------------
# Configuration
# ---------------------------------------------------------------------------

_secret = os.environ.get("SIDECAR_SECRET", "")
if not _secret:
    if os.environ.get("SIDECAR_ALLOW_NO_SECRET") != "1":
        print("FATAL: SIDECAR_SECRET env var is not set", file=sys.stderr)
        sys.exit(1)

PIANO_SF2 = os.environ.get("PIANO_SF2", "/opt/sf2/piano.sf2")

_SIDECAR_UPLOAD_CEILING_BYTES = 500 * 1024 * 1024  # 500 MB hard ceiling
_raw_upload_cap = os.environ.get("SIDECAR_MAX_UPLOAD_BYTES", str(50 * 1024 * 1024))
try:
    MAX_UPLOAD_BYTES = int(_raw_upload_cap)
    if not 1 <= MAX_UPLOAD_BYTES <= _SIDECAR_UPLOAD_CEILING_BYTES:
        raise ValueError(f"must be 1 to {_SIDECAR_UPLOAD_CEILING_BYTES}")
except (ValueError, TypeError) as _exc:
    print(f"FATAL: SIDECAR_MAX_UPLOAD_BYTES={_raw_upload_cap!r} is invalid: {_exc}", file=sys.stderr)
    sys.exit(1)
MAX_PAGES = 40
MAX_DPI = 300
MIN_DPI = 1
MAX_PART_INDICES = 32
TEMPO_PCT_MIN = 25
TEMPO_PCT_MAX = 300
TRANSPOSE_MIN = -12
TRANSPOSE_MAX = 12

# Audiveris is JVM-bound with a ~500MB resident heap and runs CPU-hot for
# seconds-to-minutes per PDF. One in-flight job per process is the safe
# default for the prod Container App; operators with more headroom can
# raise SIDECAR_OMR_CONCURRENCY. The semaphore is process-local — if you
# run multiple gunicorn workers the effective ceiling is N_workers × this.
_raw_omr_concurrency = os.environ.get("SIDECAR_OMR_CONCURRENCY", "1")
try:
    OMR_CONCURRENCY = int(_raw_omr_concurrency)
    if OMR_CONCURRENCY < 1:
        raise ValueError("must be >= 1")
except (ValueError, TypeError) as _exc:
    print(f"FATAL: SIDECAR_OMR_CONCURRENCY={_raw_omr_concurrency!r} is invalid: {_exc}", file=sys.stderr)
    sys.exit(1)
_omr_semaphore = threading.BoundedSemaphore(OMR_CONCURRENCY)

# ---------------------------------------------------------------------------
# Runtime probes — run once at startup in a background thread.
# Verifies each binary actually executes, not just that it is on PATH.
# Results are merged into /healthz; a binary that exists but cannot run is
# reported as "degraded" so the Rust server's healthz returns 503.
# ---------------------------------------------------------------------------
_runtime_probe_results: dict = {}
_runtime_probes_ready = threading.Event()


def _probe_binary_runtime(cmd: str | None, args: list, timeout: int) -> dict:
    """Run cmd with args and return status dict. Accepts non-zero exit codes —
    any output (stdout/stderr) means the binary started successfully."""
    if cmd is None:
        return {"status": "missing"}
    try:
        r = subprocess.run(
            [cmd] + args,
            capture_output=True,
            text=True,
            timeout=timeout,
        )
        if r.stdout or r.stderr or r.returncode == 0:
            return {"status": "ok"}
        return {"status": "degraded", "exit_code": r.returncode}
    except subprocess.TimeoutExpired:
        return {"status": "degraded", "detail": f"timed out after {timeout}s"}
    except FileNotFoundError:
        return {"status": "missing"}
    except Exception as e:
        return {"status": "degraded", "detail": str(e)[:200]}


def _init_runtime_probes() -> None:
    """Probe each binary once and cache results. Called in a daemon thread."""
    audiveris_cmd = os.environ.get("AUDIVERIS_CMD") or shutil.which("audiveris")
    fluidsynth_cmd = shutil.which("fluidsynth")
    gs_cmd = shutil.which("gs") or shutil.which("ghostscript")

    _runtime_probe_results.update({
        "audiveris": _probe_binary_runtime(audiveris_cmd, ["-help"], timeout=30),
        "fluidsynth": _probe_binary_runtime(fluidsynth_cmd, ["--version"], timeout=5),
        "ghostscript": _probe_binary_runtime(gs_cmd, ["--version"], timeout=5),
    })
    _runtime_probes_ready.set()
    # Logged after Flask app is created.


app = Flask(__name__)
app.config["MAX_CONTENT_LENGTH"] = MAX_UPLOAD_BYTES

# Start runtime probes in background so they don't delay first request.
threading.Thread(target=_init_runtime_probes, daemon=True, name="runtime-probes").start()


# ---------------------------------------------------------------------------
# Helpers
# ---------------------------------------------------------------------------

def _upload_mb() -> int:
    return MAX_UPLOAD_BYTES // (1024 * 1024)


def error_resp(code: str, message: str, status: int) -> tuple[Response, int]:
    return jsonify({"error": message, "code": code}), status


def require_auth(f):
    @wraps(f)
    def decorated(*args, **kwargs):
        auth = request.headers.get("Authorization", "")
        if not _secret or not auth.startswith("Bearer ") or auth[7:] != _secret:
            return error_resp("UNAUTHORIZED", "Invalid or missing bearer token", 401)
        return f(*args, **kwargs)
    return decorated


def require_omr_slot(f):
    """Acquire a slot in _omr_semaphore for the duration of the request.

    Returns 503/OMR_BUSY immediately when saturated rather than queuing —
    the server maps 503 to the user-visible "Sheet music tools unavailable"
    banner, which is the right UX cue for retry-shortly. Always release in
    a finally block so an exception in the handler doesn't leak the slot.
    """
    @wraps(f)
    def decorated(*args, **kwargs):
        if not _omr_semaphore.acquire(blocking=False):
            return error_resp(
                "OMR_BUSY",
                "OMR is currently busy. Please wait for the in-progress job to finish, then try again.",
                503,
            )
        try:
            return f(*args, **kwargs)
        finally:
            _omr_semaphore.release()
    return decorated


def _get_file(field: str) -> bytes | None:
    f = request.files.get(field)
    if f is None:
        return None
    return f.read(MAX_UPLOAD_BYTES + 1)


def _require_file(field: str):
    data = _get_file(field)
    if data is None:
        return None, error_resp("INVALID_PARAMS", f"Missing field: {field}", 422)
    if len(data) > MAX_UPLOAD_BYTES:
        return None, error_resp("PAYLOAD_TOO_LARGE", f"Upload exceeds {_upload_mb()} MB", 413)
    return data, None


def _int_field(field: str, default: int | None = None) -> tuple[int | None, tuple | None]:
    val = request.form.get(field)
    if val is None:
        if default is not None:
            return default, None
        return None, error_resp("INVALID_PARAMS", f"Missing field: {field}", 422)
    try:
        return int(val), None
    except ValueError:
        return None, error_resp("INVALID_PARAMS", f"{field} must be an integer", 422)


# ---------------------------------------------------------------------------
# Routes
# ---------------------------------------------------------------------------

@app.route("/ping", methods=["POST"])
@require_auth
def ping():
    """Authenticated liveness check — verifies SIDECAR_SECRET is correct."""
    return jsonify({"status": "ok"})


@app.route("/healthz")
def healthz():
    def _probe(cmd_env: str, *candidates: str) -> dict:
        override = os.environ.get(cmd_env)
        if override:
            found = shutil.which(override) or override
            return {"status": "ok", "path": found}
        for name in candidates:
            path = shutil.which(name)
            if path:
                return {"status": "ok", "path": path}
        return {"status": "missing", "candidates": list(candidates)}

    audiveris = _probe("AUDIVERIS_CMD", "audiveris")
    fluidsynth = _probe("", "fluidsynth")
    ghostscript = _probe("", "gs", "ghostscript")

    sf2_path = PIANO_SF2
    sf2 = {"status": "ok", "path": sf2_path} if Path(sf2_path).exists() else {"status": "missing", "path": sf2_path}

    # Merge runtime probe results once the background thread has completed.
    # A binary on PATH that fails its runtime probe is reported as "degraded"
    # so the Rust server's /healthz returns 503.
    if _runtime_probes_ready.is_set():
        for key, component in [
            ("audiveris", audiveris),
            ("fluidsynth", fluidsynth),
            ("ghostscript", ghostscript),
        ]:
            probe = _runtime_probe_results.get(key, {})
            component["runtime"] = probe.get("status", "unknown")
            if "detail" in probe:
                component["runtime_detail"] = probe["detail"]
            if "exit_code" in probe:
                component["runtime_exit_code"] = probe["exit_code"]
            # Degrade the overall component status if the runtime check failed.
            if component.get("status") == "ok" and probe.get("status") not in ("ok",):
                component["status"] = "degraded"

    all_ok = all(
        d["status"] == "ok"
        for d in [audiveris, fluidsynth, ghostscript, sf2]
    )
    return jsonify({
        "status": "ok" if all_ok else "degraded",
        "runtime_probes_ready": _runtime_probes_ready.is_set(),
        "audiveris": audiveris,
        "fluidsynth": fluidsynth,
        "ghostscript": ghostscript,
        "sf2": sf2,
    }), 200


@app.route("/omr", methods=["POST"])
@require_auth
@require_omr_slot
def omr():
    pdf_bytes, err = _require_file("pdf")
    if err:
        return err

    with tempfile.TemporaryDirectory() as tmp:
        tmp_path = Path(tmp)
        pdf_path = tmp_path / "input.pdf"
        pdf_path.write_bytes(pdf_bytes)

        try:
            xml_path = pdf_to_musicxml(pdf_path, tmp_path / "omr_out")
        except AudiverisMissing as e:
            return error_resp("AUDIVERIS_MISSING", str(e), 503)
        except subprocess.CalledProcessError as e:
            detail = (e.stderr or e.output or "").strip()[-800:]
            app.logger.error("Audiveris stderr: %s", detail)
            return error_resp("OMR_FAILED", f"Audiveris exit {e.returncode}: {detail}", 422)
        except RuntimeError as e:
            err_str = str(e)
            if "timed out" in err_str.lower():
                app.logger.error("OMR timeout: %s", err_str)
                return error_resp("OMR_TIMEOUT", err_str, 422)
            app.logger.error("OMR runtime error: %s", err_str)
            return error_resp("OMR_FAILED", err_str, 422)

        musicxml_bytes = xml_path.read_bytes()
        page_count = _count_pdf_pages(pdf_path)

        # Extract parts (cheap — just parses MusicXML with music21).
        try:
            parts = [p.to_dict() for p in list_parts(xml_path)]
        except Exception as e:
            app.logger.warning("list_parts failed: %s", e)
            parts = []

        # Extract bar coords while the .omr files are still alive in the tempdir.
        try:
            raw_coords = extract_bar_coords_for_output(tmp_path / "omr_out")
            bar_coords = [
                {
                    "bar": c["bar_seq"],
                    "page": c["page"] - 1,  # 0-based to match /bar_coords + the browser DOM
                    "x_frac": c["x_frac"],
                    "y_frac": c["y_frac"],
                    "w_frac": c["w_frac"],
                    "h_frac": c["h_frac"],
                }
                for c in raw_coords
            ]
        except Exception as e:
            app.logger.warning("extract_bar_coords_for_output failed: %s", e)
            bar_coords = []

    return jsonify({
        "musicxml": base64.b64encode(musicxml_bytes).decode(),
        "page_count": page_count,
        "parts": parts,
        "bar_coords": bar_coords,
    })


@app.route("/omr-multi", methods=["POST"])
@require_auth
@require_omr_slot
def omr_multi():
    """OMR multiple PDFs as one continuous score.

    Accepts pdf_1, pdf_2, ... form fields in order.
    Processes each PDF independently through Audiveris then merges the
    MusicXML and bar_coords with sequential page numbering, returning
    the same JSON shape as /omr.
    """
    from pipeline.audiveris import _merge_musicxml_pages

    pdf_parts: list[bytes] = []
    i = 1
    while True:
        f = request.files.get(f"pdf_{i}")
        if f is None:
            break
        data = f.read()
        if data:
            pdf_parts.append(data)
        i += 1

    if not pdf_parts:
        return error_resp("MISSING_FILE", "No PDFs provided (expected pdf_1, pdf_2, ...)", 422)

    with tempfile.TemporaryDirectory() as tmp:
        tmp_path = Path(tmp)
        xml_paths: list[Path] = []
        all_bar_coords: list[dict] = []
        total_pages = 0

        for idx, pdf_bytes in enumerate(pdf_parts, start=1):
            pdf_path = tmp_path / f"input_{idx}.pdf"
            pdf_path.write_bytes(pdf_bytes)
            out_dir = tmp_path / f"omr_{idx}"
            out_dir.mkdir()

            try:
                xml_path = pdf_to_musicxml(pdf_path, out_dir)
            except AudiverisMissing as e:
                return error_resp("AUDIVERIS_MISSING", str(e), 503)
            except subprocess.CalledProcessError as e:
                detail = (e.stderr or e.output or "").strip()[-800:]
                app.logger.error("Audiveris stderr (part %d): %s", idx, detail)
                return error_resp("OMR_FAILED", f"Audiveris exit {e.returncode}: {detail}", 422)
            except RuntimeError as e:
                err_str = str(e)
                if "timed out" in err_str.lower():
                    return error_resp("OMR_TIMEOUT", err_str, 422)
                return error_resp("OMR_FAILED", err_str, 422)

            xml_paths.append(xml_path)
            page_count = _count_pdf_pages(pdf_path)

            raw_coords = extract_bar_coords_for_output(out_dir)
            for c in raw_coords:
                all_bar_coords.append({
                    "bar": c["bar_seq"],
                    "page": c["page"] - 1 + total_pages,  # 0-based + offset from prior PDFs
                    "x_frac": c["x_frac"],
                    "y_frac": c["y_frac"],
                    "w_frac": c["w_frac"],
                    "h_frac": c["h_frac"],
                })
            total_pages += page_count

        merged_xml_path = tmp_path / "merged.musicxml"
        try:
            _merge_musicxml_pages(xml_paths, merged_xml_path)
        except Exception as e:
            return error_resp("OMR_FAILED", f"MusicXML merge failed: {e}", 422)

        musicxml_bytes = merged_xml_path.read_bytes()

        try:
            parts = [p.to_dict() for p in list_parts(merged_xml_path)]
        except Exception as e:
            app.logger.warning("list_parts failed (omr-multi): %s", e)
            parts = []

    return jsonify({
        "musicxml": base64.b64encode(musicxml_bytes).decode(),
        "page_count": total_pages,
        "parts": parts,
        "bar_coords": all_bar_coords,
    })


@app.route("/list-parts", methods=["POST"])
@require_auth
def list_parts_route():
    xml_bytes, err = _require_file("musicxml")
    if err:
        return err

    with tempfile.TemporaryDirectory() as tmp:
        xml_path = Path(tmp) / "score.musicxml"
        xml_path.write_bytes(xml_bytes)

        try:
            parts = list_parts(xml_path)
        except Exception as e:
            return error_resp("INVALID_MUSICXML", f"Could not parse MusicXML: {e}", 422)

    return jsonify([p.to_dict() for p in parts])


@app.route("/extract-midi", methods=["POST"])
@require_auth
def extract_midi():
    xml_bytes, err = _require_file("musicxml")
    if err:
        return err

    raw_indices = request.form.get("part_indices")
    if not raw_indices:
        return error_resp("INVALID_PART_INDICES", "Missing part_indices", 422)
    try:
        part_indices = json.loads(raw_indices)
        if not isinstance(part_indices, list) or not part_indices:
            raise ValueError("empty")
        if len(part_indices) > MAX_PART_INDICES:
            raise ValueError("too many")
        part_indices = [int(i) for i in part_indices]
    except (ValueError, TypeError) as e:
        return error_resp("INVALID_PART_INDICES", f"Invalid part_indices: {e}", 422)

    with tempfile.TemporaryDirectory() as tmp:
        tmp_path = Path(tmp)
        xml_path = tmp_path / "score.musicxml"
        xml_path.write_bytes(xml_bytes)
        midi_path = tmp_path / "output.mid"

        try:
            extract_parts_midi(xml_path, part_indices, midi_path)
        except IndexError as e:
            return error_resp("INVALID_PART_INDICES", str(e), 422)
        except Exception as e:
            return error_resp("INVALID_MUSICXML", f"Could not extract MIDI: {e}", 422)

        midi_bytes = midi_path.read_bytes()

    return Response(midi_bytes, mimetype="audio/midi")


@app.route("/render-score", methods=["POST"])
@require_auth
def render_score():
    xml_bytes, err = _require_file("musicxml")
    if err:
        return err

    raw_indices = request.form.get("part_indices")
    if not raw_indices:
        return error_resp("INVALID_PART_INDICES", "Missing part_indices", 422)
    try:
        part_indices = json.loads(raw_indices)
        if not isinstance(part_indices, list) or not part_indices:
            raise ValueError("empty or non-list")
        if len(part_indices) > MAX_PART_INDICES:
            raise ValueError("too many")
        part_indices = [int(i) for i in part_indices]
    except (ValueError, TypeError) as e:
        return error_resp("INVALID_PART_INDICES", f"Invalid part_indices: {e}", 422)

    raw_transpose = request.form.get("transpose_semitones", "0")
    try:
        transpose_semitones = int(raw_transpose)
        if not (-12 <= transpose_semitones <= 12):
            raise ValueError
    except (TypeError, ValueError):
        return error_resp("INVALID_PARAMS", "transpose_semitones must be an integer between -12 and 12", 422)

    with tempfile.TemporaryDirectory() as tmp:
        xml_path = Path(tmp) / "score.musicxml"
        xml_path.write_bytes(xml_bytes)

        try:
            svgs = render_parts_to_svgs(xml_path, part_indices, transpose_semitones=transpose_semitones)
        except ImportError as e:
            return error_resp("VEROVIO_MISSING", str(e), 503)
        except IndexError as e:
            return error_resp("INVALID_PART_INDICES", str(e), 422)
        except Exception as e:
            return error_resp("INVALID_MUSICXML", f"Could not render score: {e}", 422)

        try:
            bar_coords = extract_bar_coords_from_svgs(svgs)
        except Exception as e:
            app.logger.warning("extract_bar_coords_from_svgs failed: %s", e)
            bar_coords = []

        buf = io.BytesIO()
        with zipfile.ZipFile(buf, "w", zipfile.ZIP_DEFLATED) as zf:
            for i, svg_str in enumerate(svgs):
                zf.writestr(f"page_{i + 1:04d}.svg", svg_str.encode("utf-8"))
            zf.writestr("bar_coords.json", json.dumps(bar_coords).encode("utf-8"))
        zip_bytes = buf.getvalue()

    return Response(zip_bytes, mimetype="application/zip")


@app.route("/list-parts", methods=["POST"])
@require_auth
def list_parts_endpoint():
    """Return the parts list for a MusicXML file (no Audiveris/FluidSynth required)."""
    xml_bytes, err = _require_file("musicxml")
    if err:
        return err

    with tempfile.TemporaryDirectory() as tmp:
        xml_path = Path(tmp) / "score.musicxml"
        xml_path.write_bytes(xml_bytes)
        try:
            parts = list_parts(xml_path)
        except Exception as e:
            return error_resp("INVALID_MUSICXML", f"Could not parse parts: {e}", 422)

    return jsonify({"parts": [{"index": p.index, "name": p.name, "instrument": p.instrument, "has_notes": p.has_notes} for p in parts]})


@app.route("/midi-to-musicxml", methods=["POST"])
@require_auth
def midi_to_musicxml():
    """Convert a MIDI file to MusicXML using music21 and return the result plus a parts list."""
    midi_bytes, err = _require_file("midi")
    if err:
        return err

    with tempfile.TemporaryDirectory() as tmp:
        tmp_path = Path(tmp)
        midi_path = tmp_path / "input.mid"
        midi_path.write_bytes(midi_bytes)
        xml_path = tmp_path / "output.musicxml"

        try:
            from music21 import converter as m21conv
            score = m21conv.parse(str(midi_path))
            score.write("musicxml", fp=str(xml_path))
        except Exception as e:
            return error_resp("INVALID_MIDI", f"Could not convert MIDI to MusicXML: {e}", 422)

        musicxml_bytes = xml_path.read_bytes()

        try:
            parts = [p.to_dict() for p in list_parts(xml_path)]
        except Exception as e:
            app.logger.warning("list_parts failed on MIDI-derived MusicXML: %s", e)
            parts = []

    return jsonify({
        "musicxml": base64.b64encode(musicxml_bytes).decode(),
        "parts": parts,
    })


@app.route("/bar-timings", methods=["POST"])
@require_auth
def bar_timings():
    midi_bytes, err = _require_file("midi")
    if err:
        return err

    with tempfile.TemporaryDirectory() as tmp:
        tmp_path = Path(tmp)
        # bar_timings works from musicxml (via compute_bar_timings), but we
        # need to extract timing from the MIDI's embedded tempo. Use mido to
        # compute timings directly from the MIDI tick structure.
        midi_path = tmp_path / "input.mid"
        midi_path.write_bytes(midi_bytes)

        try:
            timings = _midi_to_bar_timings(midi_path)
        except Exception as e:
            return error_resp("INVALID_MIDI", f"Could not parse MIDI: {e}", 422)

    return jsonify({"timings": timings})


@app.route("/bar-coords", methods=["POST"])
@require_auth
@require_omr_slot
def bar_coords():
    pdf_bytes, err = _require_file("pdf")
    if err:
        return err

    with tempfile.TemporaryDirectory() as tmp:
        tmp_path = Path(tmp)
        pdf_path = tmp_path / "input.pdf"
        pdf_path.write_bytes(pdf_bytes)

        page_count = _count_pdf_pages(pdf_path)
        if page_count > MAX_PAGES:
            return error_resp("PAGE_COUNT_EXCEEDED", f"PDF has {page_count} pages (max {MAX_PAGES})", 422)

        try:
            pdf_to_musicxml(pdf_path, tmp_path / "omr_out")
        except AudiverisMissing as e:
            return error_resp("AUDIVERIS_MISSING", str(e), 503)
        except subprocess.CalledProcessError as e:
            detail = (e.stderr or e.output or "").strip()[-800:]
            app.logger.error("Audiveris stderr (bar-coords): %s", detail)
            return error_resp("OMR_FAILED", f"Audiveris exit {e.returncode}: {detail}", 422)
        except RuntimeError as e:
            app.logger.error("OMR runtime error (bar-coords): %s", e)
            return error_resp("OMR_FAILED", str(e), 422)

        try:
            raw_coords = extract_bar_coords_for_output(tmp_path / "omr_out")
        except Exception as e:
            return error_resp("OMR_FAILED", f"Could not extract coords: {e}", 422)
        if not raw_coords:
            return error_resp("OMR_FAILED", "Audiveris produced no bar coords", 422)

    coords = [
        {
            "bar": c["bar_seq"],
            "page": c["page"] - 1,  # 0-based
            "x_frac": c["x_frac"],
            "y_frac": c["y_frac"],
            "w_frac": c["w_frac"],
            "h_frac": c["h_frac"],
        }
        for c in raw_coords
    ]
    return jsonify({"coords": coords, "dpi": 150})


@app.route("/rasterise", methods=["POST"])
@require_auth
def rasterise():
    pdf_bytes, err = _require_file("pdf")
    if err:
        return err

    dpi, err = _int_field("dpi", default=150)
    if err:
        return err
    if dpi <= 0:
        return error_resp("INVALID_PARAMS", "dpi must be positive", 422)
    if dpi > MAX_DPI:
        return error_resp("DPI_EXCEEDED", f"DPI {dpi} exceeds maximum {MAX_DPI}", 422)

    with tempfile.TemporaryDirectory() as tmp:
        tmp_path = Path(tmp)
        pdf_path = tmp_path / "input.pdf"
        pdf_path.write_bytes(pdf_bytes)

        page_count = _count_pdf_pages(pdf_path)
        if page_count > MAX_PAGES:
            return error_resp("PAGE_COUNT_EXCEEDED", f"PDF has {page_count} pages (max {MAX_PAGES})", 422)

        pages_dir = tmp_path / "pages"
        pages_dir.mkdir()
        try:
            pages = _rasterise_pdf(pdf_path, pages_dir, dpi)
        except RuntimeError as e:
            return error_resp("OMR_FAILED", str(e), 503)

        buf = io.BytesIO()
        with zipfile.ZipFile(buf, "w", zipfile.ZIP_DEFLATED) as zf:
            for page_path in sorted(pages):
                zf.write(page_path, page_path.name)
        zip_bytes = buf.getvalue()

    return Response(zip_bytes, mimetype="application/zip")


@app.route("/synthesise", methods=["POST"])
@require_auth
def synthesise():
    midi_bytes, err = _require_file("midi")
    if err:
        return err

    tempo_pct, err = _int_field("tempo_pct", default=100)
    if err:
        return err
    if not (TEMPO_PCT_MIN <= tempo_pct <= TEMPO_PCT_MAX):
        return error_resp("INVALID_PARAMS", f"tempo_pct must be {TEMPO_PCT_MIN}–{TEMPO_PCT_MAX}", 422)

    transpose, err = _int_field("transpose_semitones", default=0)
    if err:
        return err
    if not (TRANSPOSE_MIN <= transpose <= TRANSPOSE_MAX):
        return error_resp("INVALID_PARAMS", f"transpose_semitones must be {TRANSPOSE_MIN}–{TRANSPOSE_MAX}", 422)

    respect_repeats_raw, err = _int_field("respect_repeats", default=0)
    if err:
        return err
    if respect_repeats_raw not in (0, 1):
        return error_resp("INVALID_PARAMS", "respect_repeats must be 0 or 1", 422)

    with tempfile.TemporaryDirectory() as tmp:
        tmp_path = Path(tmp)
        midi_path = tmp_path / "input.mid"
        midi_path.write_bytes(midi_bytes)
        wav_path = tmp_path / "output.wav"

        try:
            midi_to_wav(
                midi_path,
                wav_path,
                Path(PIANO_SF2),
                tempo=tempo_pct,
                transpose=transpose,
            )
        except FluidSynthMissing as e:
            return error_resp("FLUIDSYNTH_MISSING", str(e), 503)
        except subprocess.CalledProcessError as e:
            return error_resp("FLUIDSYNTH_MISSING", f"FluidSynth failed: {e}", 503)

        wav_bytes = wav_path.read_bytes()

    return Response(wav_bytes, mimetype="audio/wav")


# ---------------------------------------------------------------------------
# Internal helpers
# ---------------------------------------------------------------------------

def _count_pdf_pages(pdf_path: Path) -> int:
    import shutil
    gs = shutil.which("gs") or shutil.which("ghostscript")
    if gs is None:
        return 1  # can't count; let downstream fail if actually too large
    result = subprocess.run(
        [gs, "-dNOPAUSE", "-dBATCH", "-sDEVICE=nullpage", str(pdf_path)],
        capture_output=True, text=True,
    )
    # gs prints "Page N" for each page; count them
    pages = result.stderr.count("Page ")
    return pages if pages > 0 else 1


def _rasterise_pdf(pdf_path: Path, out_dir: Path, dpi: int) -> list[Path]:
    import shutil
    gs = shutil.which("gs") or shutil.which("ghostscript")
    if gs is None:
        raise RuntimeError("ghostscript not found; cannot rasterise PDF")
    pattern = str(out_dir / "page_%04d.png")
    subprocess.run(
        [gs, "-dNOPAUSE", "-dBATCH", "-sDEVICE=png16m",
         f"-r{dpi}", f"-sOutputFile={pattern}", str(pdf_path)],
        check=True, capture_output=True, text=True,
    )
    return sorted(out_dir.glob("page_*.png"))


def _midi_to_bar_timings(midi_path: Path) -> list[dict]:
    """Compute bar start times from MIDI tick structure and tempo events."""
    import mido

    try:
        mid = mido.MidiFile(str(midi_path))
    except Exception as e:
        raise ValueError(f"Cannot parse MIDI: {e}") from e

    ticks_per_beat = mid.ticks_per_beat
    if ticks_per_beat <= 0:
        raise ValueError("Invalid ticks_per_beat")

    # Collect tempo changes from all tracks (type 0/1 have tempo in track 0).
    tempo_map: list[tuple[int, int]] = []  # (abs_tick, us_per_beat)
    for track in mid.tracks:
        abs_tick = 0
        for msg in track:
            abs_tick += msg.time
            if msg.type == "set_tempo":
                tempo_map.append((abs_tick, msg.tempo))

    tempo_map.sort(key=lambda x: x[0])
    if not tempo_map:
        tempo_map = [(0, 500000)]  # 120 BPM default

    def ticks_to_seconds(tick: int) -> float:
        t = 0.0
        prev_tick = 0
        prev_tempo = tempo_map[0][1]
        for t_tick, t_tempo in tempo_map:
            if t_tick >= tick:
                break
            t += (min(t_tick, tick) - prev_tick) * prev_tempo / (ticks_per_beat * 1_000_000)
            prev_tick = t_tick
            prev_tempo = t_tempo
        t += (tick - prev_tick) * prev_tempo / (ticks_per_beat * 1_000_000)
        return t

    # Collect time signature changes.
    ts_map: list[tuple[int, int, int]] = []  # (abs_tick, numerator, denominator)
    for track in mid.tracks:
        abs_tick = 0
        for msg in track:
            abs_tick += msg.time
            if msg.type == "time_signature":
                ts_map.append((abs_tick, msg.numerator, msg.denominator))
    ts_map.sort(key=lambda x: x[0])
    if not ts_map:
        ts_map = [(0, 4, 4)]

    def ts_at(tick: int) -> tuple[int, int]:
        num, den = ts_map[0][1], ts_map[0][2]
        for t_tick, t_num, t_den in ts_map:
            if t_tick <= tick:
                num, den = t_num, t_den
        return num, den

    # Walk through bars.
    end_tick = max(
        sum(msg.time for msg in track)
        for track in mid.tracks
    ) if mid.tracks else 0

    timings: list[dict] = []
    bar = 1
    current_tick = 0
    while current_tick <= end_tick + ticks_per_beat:
        num, den = ts_at(current_tick)
        bar_ticks = int(ticks_per_beat * num * 4 / den)
        timings.append({
            "bar": bar,
            "time_s": round(ticks_to_seconds(current_tick), 4),
        })
        current_tick += bar_ticks
        bar += 1
        if bar > 2000:  # safety cap
            break

    return timings


# ---------------------------------------------------------------------------
# Error handlers
# ---------------------------------------------------------------------------

@app.errorhandler(413)
def payload_too_large(e):
    return error_resp("PAYLOAD_TOO_LARGE", f"Upload exceeds {_upload_mb()} MB", 413)


if __name__ == "__main__":
    app.run(host="0.0.0.0", port=5050)
