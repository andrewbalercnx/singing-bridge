"""File: sidecar/tests/test_audiveris_chunked.py
Purpose: Unit tests for per-page chunked OMR fallback functions.
Last updated: Sprint 37 (2026-05-23) -- initial: _is_export_failure, _merge_musicxml_pages, extract_bar_coords_for_output, _pdf_to_musicxml_chunked
"""
import sys
import textwrap
import xml.etree.ElementTree as ET
import zipfile
from pathlib import Path
from unittest.mock import patch

import pytest

sys.path.insert(0, str(Path(__file__).parent.parent))

from pipeline.audiveris import (
    _is_export_failure,
    _merge_musicxml_pages,
    _pdf_to_musicxml_chunked,
    extract_bar_coords_for_output,
)

FIXTURE_DIR = Path(__file__).parent / "fixtures"


# ---------------------------------------------------------------------------
# _is_export_failure
# ---------------------------------------------------------------------------

def test_is_export_failure_detects_export_error():
    assert _is_export_failure("java.lang.Exception: Error in export\n  at ...")

def test_is_export_failure_detects_exception_on_input():
    assert _is_export_failure("Exception on input processing")

def test_is_export_failure_returns_false_for_unrelated_error():
    assert not _is_export_failure("Too large image: width=12000 height=18000")

def test_is_export_failure_returns_false_for_empty():
    assert not _is_export_failure("")


# ---------------------------------------------------------------------------
# _merge_musicxml_pages
# ---------------------------------------------------------------------------

_PAGE1_XML = textwrap.dedent("""\
    <?xml version="1.0" encoding="UTF-8"?>
    <score-partwise version="4.0">
      <part-list>
        <score-part id="P1"><part-name>Voice</part-name></score-part>
      </part-list>
      <part id="P1">
        <measure number="1"><note/></measure>
        <measure number="2"><note/></measure>
      </part>
    </score-partwise>
""")

_PAGE2_XML = textwrap.dedent("""\
    <?xml version="1.0" encoding="UTF-8"?>
    <score-partwise version="4.0">
      <part-list>
        <score-part id="P1"><part-name>Voice</part-name></score-part>
      </part-list>
      <part id="P1">
        <measure number="1"><note/></measure>
        <measure number="2"><note/></measure>
      </part>
    </score-partwise>
""")


def test_merge_musicxml_pages_renumbers_sequentially(tmp_path):
    p1 = tmp_path / "page1.musicxml"
    p2 = tmp_path / "page2.musicxml"
    p1.write_text(_PAGE1_XML)
    p2.write_text(_PAGE2_XML)

    out = tmp_path / "merged.musicxml"
    result = _merge_musicxml_pages([p1, p2], out)

    root = ET.parse(result).getroot()
    measures = root.find("part[@id='P1']").findall("measure")
    assert len(measures) == 4
    numbers = [m.get("number") for m in measures]
    assert numbers == ["1", "2", "3", "4"]


def test_merge_musicxml_pages_single_file_copies(tmp_path):
    p1 = tmp_path / "only.musicxml"
    p1.write_text(_PAGE1_XML)
    out = tmp_path / "merged.musicxml"

    result = _merge_musicxml_pages([p1], out)

    assert result == out
    root = ET.parse(result).getroot()
    measures = root.find("part[@id='P1']").findall("measure")
    assert len(measures) == 2


def test_merge_musicxml_pages_skips_unparseable(tmp_path):
    p1 = tmp_path / "good.musicxml"
    p1.write_text(_PAGE1_XML)
    bad = tmp_path / "bad.musicxml"
    bad.write_text("<broken <<xml")
    out = tmp_path / "merged.musicxml"

    result = _merge_musicxml_pages([p1, bad], out)

    root = ET.parse(result).getroot()
    measures = root.find("part[@id='P1']").findall("measure")
    assert len(measures) == 2


# ---------------------------------------------------------------------------
# extract_bar_coords_for_output
# ---------------------------------------------------------------------------

def test_extract_bar_coords_for_output_empty_dir_returns_empty(tmp_path):
    assert extract_bar_coords_for_output(tmp_path) == []


def test_extract_bar_coords_for_output_chunked_overrides_page_numbers(tmp_path):
    """Chunked layout: chunk_002/ coords come back with page=2, not page=1."""
    chunk1 = tmp_path / "chunk_001"
    chunk2 = tmp_path / "chunk_002"
    chunk1.mkdir()
    chunk2.mkdir()
    # Create dummy .omr stub files (zip) so rglob finds them
    (chunk1 / "score.omr").write_bytes(b"PK\x03\x04")  # minimal zip header stub
    (chunk2 / "score.omr").write_bytes(b"PK\x03\x04")

    fake_coords_p1 = [{"page": 1, "bar_seq": 1, "x_frac": 0.1, "y_frac": 0.1, "w_frac": 0.4, "h_frac": 0.2}]
    fake_coords_p2 = [{"page": 1, "bar_seq": 1, "x_frac": 0.1, "y_frac": 0.1, "w_frac": 0.4, "h_frac": 0.2}]

    call_count = [0]

    def fake_extract(omr_path):
        call_count[0] += 1
        if call_count[0] == 1:
            return fake_coords_p1
        return fake_coords_p2

    with patch("pipeline.audiveris.extract_measure_coords", side_effect=fake_extract):
        coords = extract_bar_coords_for_output(tmp_path)

    assert len(coords) == 2
    assert coords[0]["page"] == 1   # chunk_001 → page 1
    assert coords[1]["page"] == 2   # chunk_002 → page 2
    assert coords[0]["bar_seq"] == 1
    assert coords[1]["bar_seq"] == 2  # global bar_seq incremented


def test_extract_bar_coords_for_output_chunked_skips_missing_omr(tmp_path):
    """A chunk dir with no .omr file is silently skipped."""
    (tmp_path / "chunk_001").mkdir()  # no .omr inside

    fake_coords = [{"page": 1, "bar_seq": 1, "x_frac": 0.1, "y_frac": 0.1, "w_frac": 0.4, "h_frac": 0.2}]
    chunk2 = tmp_path / "chunk_002"
    chunk2.mkdir()
    (chunk2 / "score.omr").write_bytes(b"PK\x03\x04")

    with patch("pipeline.audiveris.extract_measure_coords", return_value=fake_coords):
        coords = extract_bar_coords_for_output(tmp_path)

    assert len(coords) == 1
    assert coords[0]["page"] == 2


# ---------------------------------------------------------------------------
# _pdf_to_musicxml_chunked
# ---------------------------------------------------------------------------

def _make_mxl(xml_content: str, out_path: Path) -> None:
    """Write a minimal .mxl file (zip containing score.xml)."""
    with zipfile.ZipFile(out_path, "w") as zf:
        zf.writestr("score.xml", xml_content)


def test_pdf_to_musicxml_chunked_merges_successful_pages(tmp_path):
    """Two pages succeed; third fails; output merges the two."""
    pdf = tmp_path / "input.pdf"
    pdf.write_bytes(b"%PDF-1.4 fake")
    out_dir = tmp_path / "omr_out"
    out_dir.mkdir()

    def fake_count(path):
        return 3

    def fake_extract(source, page_num, dest):
        dest.write_bytes(b"%PDF-1.4 page")

    call_count = [0]

    def fake_run_audiveris(cmd, pdf_path, out_dir_inner, timeout=None):
        call_count[0] += 1
        if call_count[0] == 2:
            # Page 2 fails
            import subprocess
            raise subprocess.CalledProcessError(1, cmd, output="", stderr="failed page")
        # Pages 1 and 3 succeed: write an .mxl file
        _make_mxl(_PAGE1_XML, out_dir_inner / "page.mxl")

    with (
        patch("pipeline.audiveris._count_pdf_pages", side_effect=fake_count),
        patch("pipeline.audiveris._extract_pdf_page", side_effect=fake_extract),
        patch("pipeline.audiveris._run_audiveris", side_effect=fake_run_audiveris),
    ):
        result = _pdf_to_musicxml_chunked("audiveris", pdf, out_dir)

    assert result.exists()
    root = ET.parse(result).getroot()
    measures = root.find("part[@id='P1']").findall("measure")
    # 2 pages × 2 measures = 4 measures, numbered 1–4
    assert len(measures) == 4
    assert measures[-1].get("number") == "4"


def test_pdf_to_musicxml_chunked_raises_when_all_pages_fail(tmp_path):
    """If every page fails, raise RuntimeError."""
    pdf = tmp_path / "input.pdf"
    pdf.write_bytes(b"%PDF-1.4 fake")
    out_dir = tmp_path / "omr_out"
    out_dir.mkdir()

    import subprocess as _subprocess

    with (
        patch("pipeline.audiveris._count_pdf_pages", return_value=2),
        patch("pipeline.audiveris._extract_pdf_page"),
        patch("pipeline.audiveris._run_audiveris",
              side_effect=_subprocess.CalledProcessError(1, "audiveris", stderr="crash")),
    ):
        with pytest.raises(RuntimeError, match="no MusicXML"):
            _pdf_to_musicxml_chunked("audiveris", pdf, out_dir)
