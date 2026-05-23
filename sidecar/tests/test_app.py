"""File: sidecar/tests/test_app.py
Purpose: Integration tests for the production sidecar Flask app.
         All external binaries (Audiveris, FluidSynth, ghostscript) are
         stubbed via env vars so tests run in CI without external dependencies.
Last updated: Sprint 37 (2026-05-23) -- update healthz test for runtime_probes_ready field; status can be ok or degraded
"""
import base64
import json
import os
import sys
import zipfile
from io import BytesIO
from pathlib import Path

import pytest

# Allow running tests from the sidecar/ directory.
sys.path.insert(0, str(Path(__file__).parent.parent))

FIXTURE_DIR = Path(__file__).parent / "fixtures"
TWO_PART_XML = FIXTURE_DIR / "two_part.musicxml"

SECRET = "test-secret-for-sidecar-tests"


@pytest.fixture(autouse=True)
def set_env(monkeypatch):
    monkeypatch.setenv("SIDECAR_SECRET", SECRET)
    monkeypatch.setenv("SIDECAR_ALLOW_NO_SECRET", "1")
    # Stub external binaries
    monkeypatch.setenv("AUDIVERIS_CMD", "false")   # always fails → OMR_FAILED
    monkeypatch.setenv("FLUIDSYNTH_CMD", "true")   # succeeds but produces no file


@pytest.fixture(autouse=True)
def fresh_sidecar_module(set_env):
    """Reload the sidecar module after env vars are set to prevent state pollution between tests."""
    import importlib
    import app as sidecar_app_module
    importlib.reload(sidecar_app_module)
    yield


@pytest.fixture()
def client(set_env):
    import importlib
    import app as sidecar_app
    importlib.reload(sidecar_app)
    sidecar_app.app.config["TESTING"] = True
    with sidecar_app.app.test_client() as c:
        yield c


def auth_headers():
    return {"Authorization": f"Bearer {SECRET}"}


def no_auth_headers():
    return {}


def wrong_auth_headers():
    return {"Authorization": "Bearer wrong-secret"}


# ---------------------------------------------------------------------------
# /healthz — no auth required
# ---------------------------------------------------------------------------

def test_healthz_no_auth(client):
    r = client.get("/healthz")
    assert r.status_code == 200
    data = r.json
    # Always returns 200 with required fields; overall status is environment-dependent
    # (runtime probes may not complete in the test environment).
    assert data["status"] in ("ok", "degraded")
    for field in ("audiveris", "fluidsynth", "ghostscript", "sf2", "runtime_probes_ready"):
        assert field in data, f"missing field: {field}"


# ---------------------------------------------------------------------------
# Auth enforcement on every protected endpoint
# ---------------------------------------------------------------------------

@pytest.mark.parametrize("path,method", [
    ("/omr", "POST"),
    ("/list-parts", "POST"),
    ("/extract-midi", "POST"),
    ("/bar-timings", "POST"),
    ("/bar-coords", "POST"),
    ("/rasterise", "POST"),
    ("/synthesise", "POST"),
])
def test_missing_auth_returns_401(client, path, method):
    r = client.open(path, method=method, headers=no_auth_headers())
    assert r.status_code == 401
    assert r.json["code"] == "UNAUTHORIZED"


@pytest.mark.parametrize("path,method", [
    ("/omr", "POST"),
    ("/list-parts", "POST"),
])
def test_wrong_auth_returns_401(client, path, method):
    r = client.open(path, method=method, headers=wrong_auth_headers())
    assert r.status_code == 401


# ---------------------------------------------------------------------------
# /omr
# ---------------------------------------------------------------------------

def test_omr_bad_pdf_returns_omr_failed(client):
    data = {"pdf": (BytesIO(b"not a pdf"), "bad.pdf")}
    r = client.post("/omr", data=data, headers=auth_headers(),
                    content_type="multipart/form-data")
    # AUDIVERIS_CMD=false → non-zero exit → OMR_FAILED
    assert r.status_code == 422
    assert r.json["code"] == "OMR_FAILED"


def test_omr_missing_file_returns_422(client):
    r = client.post("/omr", data={}, headers=auth_headers(),
                    content_type="multipart/form-data")
    assert r.status_code == 422


# ---------------------------------------------------------------------------
# OMR concurrency cap (SIDECAR_OMR_CONCURRENCY)
# ---------------------------------------------------------------------------

def test_omr_returns_503_when_semaphore_exhausted(client):
    """A second /omr request arriving while the only slot is held must
    return 503/OMR_BUSY immediately rather than blocking the worker thread."""
    import app as sidecar_app
    assert sidecar_app._omr_semaphore.acquire(blocking=False)
    try:
        data = {"pdf": (BytesIO(b"%PDF-1.4 stub"), "x.pdf")}
        r = client.post("/omr", data=data, headers=auth_headers(),
                        content_type="multipart/form-data")
        assert r.status_code == 503
        assert r.json["code"] == "OMR_BUSY"
        # Message asks the user to wait (not retry) so the UX surfaces a
        # transient-state cue distinct from permanent unavailability.
        msg = r.json["error"].lower()
        assert "busy" in msg
        assert "wait" in msg
    finally:
        sidecar_app._omr_semaphore.release()


def test_bar_coords_returns_503_when_semaphore_exhausted(client):
    """/bar-coords shares the same semaphore as /omr because both run Audiveris."""
    import app as sidecar_app
    assert sidecar_app._omr_semaphore.acquire(blocking=False)
    try:
        data = {"pdf": (BytesIO(b"%PDF-1.4 stub"), "x.pdf")}
        r = client.post("/bar-coords", data=data, headers=auth_headers(),
                        content_type="multipart/form-data")
        assert r.status_code == 503
        assert r.json["code"] == "OMR_BUSY"
    finally:
        sidecar_app._omr_semaphore.release()


def test_omr_slot_released_even_when_handler_errors(client):
    """The handler hits the AUDIVERIS_CMD=false stub and returns 422 — the
    semaphore must release in the finally branch so subsequent requests
    don't see a permanent 503."""
    for _ in range(3):
        r = client.post(
            "/omr",
            data={"pdf": (BytesIO(b"not a pdf"), "bad.pdf")},
            headers=auth_headers(),
            content_type="multipart/form-data",
        )
        assert r.status_code == 422, "slot leaked — three sequential calls should all reach Audiveris"
        assert r.json["code"] == "OMR_FAILED"


def test_omr_concurrency_env_var_raises_ceiling(monkeypatch):
    """SIDECAR_OMR_CONCURRENCY=2 must allow two slots; the third acquisition
    is non-blocking and returns False."""
    monkeypatch.setenv("SIDECAR_OMR_CONCURRENCY", "2")
    monkeypatch.setenv("SIDECAR_SECRET", SECRET)
    monkeypatch.setenv("SIDECAR_ALLOW_NO_SECRET", "1")
    monkeypatch.setenv("AUDIVERIS_CMD", "false")
    import importlib
    import app as sidecar_app
    importlib.reload(sidecar_app)

    assert sidecar_app.OMR_CONCURRENCY == 2
    assert sidecar_app._omr_semaphore.acquire(blocking=False)
    assert sidecar_app._omr_semaphore.acquire(blocking=False)
    assert not sidecar_app._omr_semaphore.acquire(blocking=False)
    sidecar_app._omr_semaphore.release()
    sidecar_app._omr_semaphore.release()


def test_omr_concurrency_env_var_zero_aborts_startup(monkeypatch):
    """SIDECAR_OMR_CONCURRENCY=0 is rejected at import time (no slot would
    ever be available, so every request would 503 forever)."""
    monkeypatch.setenv("SIDECAR_OMR_CONCURRENCY", "0")
    monkeypatch.setenv("SIDECAR_SECRET", SECRET)
    monkeypatch.setenv("SIDECAR_ALLOW_NO_SECRET", "1")
    import importlib
    import app as sidecar_app
    with pytest.raises(SystemExit):
        importlib.reload(sidecar_app)


# ---------------------------------------------------------------------------
# /list-parts
# ---------------------------------------------------------------------------

def test_list_parts_valid_musicxml(client):
    xml_bytes = TWO_PART_XML.read_bytes()
    data = {"musicxml": (BytesIO(xml_bytes), "score.musicxml")}
    r = client.post("/list-parts", data=data, headers=auth_headers(),
                    content_type="multipart/form-data")
    assert r.status_code == 200
    parts = r.json
    assert isinstance(parts, list)
    assert len(parts) >= 1
    assert "index" in parts[0]
    assert "name" in parts[0]
    assert "has_notes" in parts[0]


def test_list_parts_malformed_returns_422(client):
    data = {"musicxml": (BytesIO(b"<not valid xml>"), "bad.xml")}
    r = client.post("/list-parts", data=data, headers=auth_headers(),
                    content_type="multipart/form-data")
    assert r.status_code == 422
    assert r.json["code"] == "INVALID_MUSICXML"


def test_list_parts_missing_file(client):
    r = client.post("/list-parts", data={}, headers=auth_headers(),
                    content_type="multipart/form-data")
    assert r.status_code == 422


# ---------------------------------------------------------------------------
# /extract-midi
# ---------------------------------------------------------------------------

def test_extract_midi_valid(client):
    xml_bytes = TWO_PART_XML.read_bytes()
    data = {
        "musicxml": (BytesIO(xml_bytes), "score.musicxml"),
        "part_indices": "[0]",
    }
    r = client.post("/extract-midi", data=data, headers=auth_headers(),
                    content_type="multipart/form-data")
    assert r.status_code == 200
    assert r.content_type == "audio/midi"
    assert len(r.data) > 0


def test_extract_midi_empty_indices_returns_422(client):
    xml_bytes = TWO_PART_XML.read_bytes()
    data = {
        "musicxml": (BytesIO(xml_bytes), "score.musicxml"),
        "part_indices": "[]",
    }
    r = client.post("/extract-midi", data=data, headers=auth_headers(),
                    content_type="multipart/form-data")
    assert r.status_code == 422
    assert r.json["code"] == "INVALID_PART_INDICES"


def test_extract_midi_out_of_range_index_returns_422(client):
    xml_bytes = TWO_PART_XML.read_bytes()
    data = {
        "musicxml": (BytesIO(xml_bytes), "score.musicxml"),
        "part_indices": "[999]",
    }
    r = client.post("/extract-midi", data=data, headers=auth_headers(),
                    content_type="multipart/form-data")
    assert r.status_code == 422
    assert r.json["code"] == "INVALID_PART_INDICES"


def test_extract_midi_malformed_xml_returns_422(client):
    data = {
        "musicxml": (BytesIO(b"<bad>"), "bad.xml"),
        "part_indices": "[0]",
    }
    r = client.post("/extract-midi", data=data, headers=auth_headers(),
                    content_type="multipart/form-data")
    assert r.status_code == 422
    assert r.json["code"] == "INVALID_MUSICXML"


# ---------------------------------------------------------------------------
# /bar-timings
# ---------------------------------------------------------------------------

def test_bar_timings_valid_midi(client):
    # First produce a real MIDI from the fixture
    xml_bytes = TWO_PART_XML.read_bytes()
    extract_r = client.post("/extract-midi", data={
        "musicxml": (BytesIO(xml_bytes), "score.musicxml"),
        "part_indices": "[0]",
    }, headers=auth_headers(), content_type="multipart/form-data")
    assert extract_r.status_code == 200

    r = client.post("/bar-timings", data={
        "midi": (BytesIO(extract_r.data), "piano.mid"),
    }, headers=auth_headers(), content_type="multipart/form-data")
    assert r.status_code == 200
    body = r.json
    assert "timings" in body
    assert isinstance(body["timings"], list)
    # May be empty for a degenerate MIDI, but no error
    for entry in body["timings"]:
        assert "bar" in entry
        assert "time_s" in entry


def test_bar_timings_malformed_midi_returns_422(client):
    data = {"midi": (BytesIO(b"not a midi"), "bad.mid")}
    r = client.post("/bar-timings", data=data, headers=auth_headers(),
                    content_type="multipart/form-data")
    assert r.status_code == 422
    assert r.json["code"] == "INVALID_MIDI"


def test_bar_timings_empty_midi_returns_empty_list(client):
    """A valid MIDI with no notes returns empty timings — not an error."""
    import mido
    mid = mido.MidiFile(type=0, ticks_per_beat=480)
    track = mido.MidiTrack()
    track.append(mido.MetaMessage("set_tempo", tempo=500000, time=0))
    track.append(mido.MetaMessage("end_of_track", time=0))
    mid.tracks.append(track)
    buf = BytesIO()
    mid.save(file=buf)
    buf.seek(0)

    r = client.post("/bar-timings", data={
        "midi": (buf, "empty.mid"),
    }, headers=auth_headers(), content_type="multipart/form-data")
    assert r.status_code == 200
    assert isinstance(r.json["timings"], list)


# ---------------------------------------------------------------------------
# /rasterise
# ---------------------------------------------------------------------------

def test_rasterise_dpi_exceeds_max(client, monkeypatch):
    data = {
        "pdf": (BytesIO(b"%PDF-1.4 test"), "test.pdf"),
        "dpi": "301",
    }
    r = client.post("/rasterise", data=data, headers=auth_headers(),
                    content_type="multipart/form-data")
    assert r.status_code == 422
    assert r.json["code"] == "DPI_EXCEEDED"


def test_rasterise_dpi_zero_returns_422(client):
    data = {
        "pdf": (BytesIO(b"%PDF-1.4 test"), "test.pdf"),
        "dpi": "0",
    }
    r = client.post("/rasterise", data=data, headers=auth_headers(),
                    content_type="multipart/form-data")
    assert r.status_code == 422
    assert r.json["code"] == "INVALID_PARAMS"


# ---------------------------------------------------------------------------
# /synthesise — parameter boundary tests
# ---------------------------------------------------------------------------

@pytest.mark.parametrize("tempo_pct,expect_code", [
    (0, "INVALID_PARAMS"),
    (24, "INVALID_PARAMS"),
    (301, "INVALID_PARAMS"),
])
def test_synthesise_invalid_tempo_pct(client, tempo_pct, expect_code):
    xml_bytes = TWO_PART_XML.read_bytes()
    # Get a real MIDI first
    midi_r = client.post("/extract-midi", data={
        "musicxml": (BytesIO(xml_bytes), "score.musicxml"),
        "part_indices": "[0]",
    }, headers=auth_headers(), content_type="multipart/form-data")
    assert midi_r.status_code == 200

    data = {
        "midi": (BytesIO(midi_r.data), "piano.mid"),
        "tempo_pct": str(tempo_pct),
        "transpose_semitones": "0",
        "respect_repeats": "0",
    }
    r = client.post("/synthesise", data=data, headers=auth_headers(),
                    content_type="multipart/form-data")
    assert r.status_code == 422
    assert r.json["code"] == expect_code


@pytest.mark.parametrize("transpose,expect_code", [
    (-13, "INVALID_PARAMS"),
    (13, "INVALID_PARAMS"),
])
def test_synthesise_invalid_transpose(client, transpose, expect_code):
    xml_bytes = TWO_PART_XML.read_bytes()
    midi_r = client.post("/extract-midi", data={
        "musicxml": (BytesIO(xml_bytes), "score.musicxml"),
        "part_indices": "[0]",
    }, headers=auth_headers(), content_type="multipart/form-data")
    assert midi_r.status_code == 200

    data = {
        "midi": (BytesIO(midi_r.data), "piano.mid"),
        "tempo_pct": "100",
        "transpose_semitones": str(transpose),
        "respect_repeats": "0",
    }
    r = client.post("/synthesise", data=data, headers=auth_headers(),
                    content_type="multipart/form-data")
    assert r.status_code == 422
    assert r.json["code"] == expect_code


@pytest.mark.parametrize("tempo_pct", [25, 100, 300])
def test_synthesise_valid_tempo_pct_calls_fluidsynth(client, monkeypatch, tempo_pct):
    """Valid tempo_pct should reach FluidSynth. FLUIDSYNTH_CMD=true succeeds
    but writes no file, so we expect FLUIDSYNTH_MISSING (no output) rather than
    INVALID_PARAMS. This proves validation passed."""
    xml_bytes = TWO_PART_XML.read_bytes()
    midi_r = client.post("/extract-midi", data={
        "musicxml": (BytesIO(xml_bytes), "score.musicxml"),
        "part_indices": "[0]",
    }, headers=auth_headers(), content_type="multipart/form-data")
    assert midi_r.status_code == 200

    data = {
        "midi": (BytesIO(midi_r.data), "piano.mid"),
        "tempo_pct": str(tempo_pct),
        "transpose_semitones": "0",
        "respect_repeats": "0",
    }
    r = client.post("/synthesise", data=data, headers=auth_headers(),
                    content_type="multipart/form-data")
    # Should NOT be INVALID_PARAMS — validation passed; FluidSynth stub fails at runtime
    assert r.json.get("code") != "INVALID_PARAMS"


@pytest.mark.parametrize("transpose", [-12, 0, 12])
def test_synthesise_valid_transpose_passes_validation(client, transpose):
    xml_bytes = TWO_PART_XML.read_bytes()
    midi_r = client.post("/extract-midi", data={
        "musicxml": (BytesIO(xml_bytes), "score.musicxml"),
        "part_indices": "[0]",
    }, headers=auth_headers(), content_type="multipart/form-data")
    assert midi_r.status_code == 200

    data = {
        "midi": (BytesIO(midi_r.data), "piano.mid"),
        "tempo_pct": "100",
        "transpose_semitones": str(transpose),
        "respect_repeats": "0",
    }
    r = client.post("/synthesise", data=data, headers=auth_headers(),
                    content_type="multipart/form-data")
    assert r.json.get("code") != "INVALID_PARAMS"


# ---------------------------------------------------------------------------
# SIDECAR_MAX_UPLOAD_BYTES env-var coverage (Sprint 27)
# ---------------------------------------------------------------------------

def test_max_upload_bytes_default_is_50mb(monkeypatch):
    """Without SIDECAR_MAX_UPLOAD_BYTES, MAX_UPLOAD_BYTES must be 50 MB."""
    import importlib
    import app as sidecar_app_module
    monkeypatch.delenv("SIDECAR_MAX_UPLOAD_BYTES", raising=False)
    importlib.reload(sidecar_app_module)
    assert sidecar_app_module.MAX_UPLOAD_BYTES == 50 * 1024 * 1024


def test_max_upload_bytes_from_env(monkeypatch):
    """SIDECAR_MAX_UPLOAD_BYTES overrides the default cap."""
    import importlib
    import app as sidecar_app_module
    monkeypatch.setenv("SIDECAR_MAX_UPLOAD_BYTES", "1048576")  # 1 MB
    importlib.reload(sidecar_app_module)
    assert sidecar_app_module.MAX_UPLOAD_BYTES == 1024 * 1024


def test_dynamic_error_message_matches_cap(monkeypatch):
    """413 error message reflects the configured cap, not a hardcoded '50 MB'."""
    import importlib
    import app as sidecar_app_module
    monkeypatch.setenv("SIDECAR_MAX_UPLOAD_BYTES", "1048576")  # 1 MB
    importlib.reload(sidecar_app_module)
    with sidecar_app_module.app.test_client() as c:
        # POST with a body exceeding 1 MB to trigger the Flask 413 handler
        oversized = b"x" * (1024 * 1024 + 1)
        r = c.post(
            "/rasterise",
            data={"pdf": (BytesIO(oversized), "big.pdf")},
            headers={"Authorization": f"Bearer {SECRET}"},
            content_type="multipart/form-data",
        )
        # Either Flask global 413 or _require_file check — either way must reject and say 1 MB
        assert r.status_code == 413
        assert "1 MB" in r.get_json()["error"]
