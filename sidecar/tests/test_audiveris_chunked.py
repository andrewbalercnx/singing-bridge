"""File: sidecar/tests/test_audiveris_chunked.py
Purpose: Unit tests for per-page chunked OMR fallback functions.
Last updated: Sprint 37 (2026-05-23) -- variable part-count merge; voice/piano classification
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
    pdf_to_musicxml,
    _extract_pdf_pages,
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
        <measure number="1"><attributes><clef><sign>G</sign></clef></attributes><note/></measure>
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
        <measure number="1"><attributes><clef><sign>G</sign></clef></attributes><note/></measure>
        <measure number="2"><note/></measure>
      </part>
    </score-partwise>
""")

# A page with two voice parts (soprano G-clef + alto C-clef) and two piano parts
_PAGE_SATB_XML = textwrap.dedent("""\
    <?xml version="1.0" encoding="UTF-8"?>
    <score-partwise version="4.0">
      <part-list>
        <score-part id="P1"><part-name>Soprano</part-name></score-part>
        <score-part id="P2"><part-name>Alto</part-name></score-part>
        <score-part id="P3"><part-name>Piano Right</part-name></score-part>
        <score-part id="P4"><part-name>Piano Left</part-name></score-part>
      </part-list>
      <part id="P1">
        <measure number="1"><attributes><clef><sign>G</sign></clef></attributes><note/></measure>
      </part>
      <part id="P2">
        <measure number="1"><attributes><clef><sign>C</sign></clef></attributes><note/></measure>
      </part>
      <part id="P3">
        <measure number="1"><attributes><clef><sign>G</sign></clef></attributes><note/></measure>
      </part>
      <part id="P4">
        <measure number="1"><attributes><clef><sign>F</sign></clef></attributes><note/></measure>
      </part>
    </score-partwise>
""")

# A page with only one voice part and no piano
_PAGE_SOLO_XML = textwrap.dedent("""\
    <?xml version="1.0" encoding="UTF-8"?>
    <score-partwise version="4.0">
      <part-list>
        <score-part id="P1"><part-name>Soprano</part-name></score-part>
      </part-list>
      <part id="P1">
        <measure number="1"><attributes><clef><sign>G</sign></clef></attributes><note/></measure>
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
    # Both pages have one voice part → canonical ID is Pv1
    measures = root.find("part[@id='Pv1']").findall("measure")
    assert len(measures) == 4
    numbers = [m.get("number") for m in measures]
    assert numbers == ["1", "2", "3", "4"]


def test_merge_musicxml_pages_single_file_copies(tmp_path):
    p1 = tmp_path / "only.musicxml"
    p1.write_text(_PAGE1_XML)
    out = tmp_path / "merged.musicxml"

    result = _merge_musicxml_pages([p1], out)

    # Single-file path just copies, preserving original IDs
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
    # Only the parseable page contributes — but since it's effectively one page,
    # it went through the multi-page path: canonical ID Pv1
    measures = root.find("part[@id='Pv1']").findall("measure")
    assert len(measures) == 2


def test_merge_musicxml_pages_variable_voice_count_fills_rests(tmp_path):
    """Page with 2 voices merges with page that has only 1: second voice gets rest measures."""
    satb = tmp_path / "satb.musicxml"
    solo = tmp_path / "solo.musicxml"
    satb.write_text(_PAGE_SATB_XML)  # 1 measure per part
    solo.write_text(_PAGE_SOLO_XML)  # 2 measures, 1 voice, no piano
    out = tmp_path / "merged.musicxml"

    result = _merge_musicxml_pages([satb, solo], out)

    root = ET.parse(result).getroot()
    parts = {p.get("id"): p for p in root.findall("part")}

    # Should have Pv1, Pv2 (max 2 voices) and Pp1, Pp2 (max 2 piano parts)
    assert "Pv1" in parts and "Pv2" in parts
    assert "Pp1" in parts and "Pp2" in parts

    # Pv1: 1 measure from satb + 2 from solo = 3 total
    assert len(parts["Pv1"].findall("measure")) == 3
    # Pv2: 1 measure from satb + 2 rest measures for solo = 3 total
    assert len(parts["Pv2"].findall("measure")) == 3
    # Piano parts: 1 measure from satb + 2 rest measures for solo = 3 total
    assert len(parts["Pp1"].findall("measure")) == 3
    assert len(parts["Pp2"].findall("measure")) == 3


def test_merge_musicxml_pages_piano_classified_separately(tmp_path):
    """Piano parts land in Pp* slots, not Pv* slots."""
    satb = tmp_path / "satb.musicxml"
    satb.write_text(_PAGE_SATB_XML)
    solo = tmp_path / "solo.musicxml"
    solo.write_text(_PAGE_SOLO_XML)
    out = tmp_path / "merged.musicxml"

    result = _merge_musicxml_pages([satb, solo], out)

    root = ET.parse(result).getroot()
    part_list = root.find("part-list")
    ids = [sp.get("id") for sp in part_list.findall("score-part")]
    # Voice slots come first, then piano slots
    assert ids == ["Pv1", "Pv2", "Pp1", "Pp2"]

    # Piano part names preserved from source
    names = {sp.get("id"): sp.findtext("part-name") for sp in part_list.findall("score-part")}
    assert "Piano" in names["Pp1"]


def test_merge_musicxml_pages_clef_orders_voices_high_to_low(tmp_path):
    """Voice parts are ordered so G-clef (treble) comes before F-clef (bass)."""
    # Page where bass clef part appears before treble clef in the XML
    reversed_xml = textwrap.dedent("""\
        <?xml version="1.0" encoding="UTF-8"?>
        <score-partwise version="4.0">
          <part-list>
            <score-part id="P1"><part-name>Bass Voice</part-name></score-part>
            <score-part id="P2"><part-name>Soprano Voice</part-name></score-part>
          </part-list>
          <part id="P1">
            <measure number="1"><attributes><clef><sign>F</sign></clef></attributes><note/></measure>
          </part>
          <part id="P2">
            <measure number="1"><attributes><clef><sign>G</sign></clef></attributes><note/></measure>
          </part>
        </score-partwise>
    """)
    p1 = tmp_path / "reversed.musicxml"
    p1.write_text(reversed_xml)
    p2 = tmp_path / "p2.musicxml"
    p2.write_text(reversed_xml)  # same content, two pages so merge runs
    out = tmp_path / "merged.musicxml"

    result = _merge_musicxml_pages([p1, p2], out)

    root = ET.parse(result).getroot()
    part_list = root.find("part-list")
    names = [sp.findtext("part-name") for sp in part_list.findall("score-part")]
    # Pv1 should be the G-clef (Soprano) part, not the F-clef (Bass) part
    assert "Soprano" in names[0]
    assert "Bass" in names[1]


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
    """Two single-page chunks succeed; third fails; output merges the two."""
    pdf = tmp_path / "input.pdf"
    pdf.write_bytes(b"%PDF-1.4 fake")
    out_dir = tmp_path / "omr_out"
    out_dir.mkdir()

    call_count = [0]

    def fake_run_audiveris(cmd, pdf_path, out_dir_inner, timeout=None):
        call_count[0] += 1
        if call_count[0] == 2:
            # Chunk starting at page 2 fails
            import subprocess
            raise subprocess.CalledProcessError(1, cmd, output="", stderr="failed page")
        _make_mxl(_PAGE1_XML, out_dir_inner / "page.mxl")

    with (
        patch("pipeline.audiveris._count_pdf_pages", return_value=3),
        patch("pipeline.audiveris._extract_pdf_pages", lambda src, f, l, dst: dst.write_bytes(b"")),
        patch("pipeline.audiveris._run_audiveris", side_effect=fake_run_audiveris),
    ):
        result = _pdf_to_musicxml_chunked("audiveris", pdf, out_dir, chunk_pages=1)

    assert result.exists()
    root = ET.parse(result).getroot()
    measures = root.find("part[@id='Pv1']").findall("measure")
    # chunks 1 and 3 succeed × 2 measures each = 4 measures, numbered 1–4
    assert len(measures) == 4
    assert measures[-1].get("number") == "4"


def test_pdf_to_musicxml_chunked_multi_page_chunks(tmp_path):
    """4-page chunks produce multi-stave output from complex scores."""
    pdf = tmp_path / "input.pdf"
    pdf.write_bytes(b"%PDF-1.4 fake")
    out_dir = tmp_path / "omr_out"
    out_dir.mkdir()

    extracted_ranges = []

    def fake_extract_pages(src, first, last, dst):
        extracted_ranges.append((first, last))
        dst.write_bytes(b"")

    def fake_run_audiveris(cmd, pdf_path, out_dir_inner, timeout=None):
        _make_mxl(_PAGE_SATB_XML, out_dir_inner / "chunk.mxl")

    with (
        patch("pipeline.audiveris._count_pdf_pages", return_value=8),
        patch("pipeline.audiveris._extract_pdf_pages", side_effect=fake_extract_pages),
        patch("pipeline.audiveris._run_audiveris", side_effect=fake_run_audiveris),
    ):
        result = _pdf_to_musicxml_chunked("audiveris", pdf, out_dir, chunk_pages=4)

    # Should have extracted pages 1-4 and 5-8
    assert extracted_ranges == [(1, 4), (5, 8)]
    assert result.exists()
    root = ET.parse(result).getroot()
    # Each chunk has 4 parts (2 voice + 2 piano); 2 chunks → same structure preserved
    parts = {p.get("id") for p in root.findall("part")}
    assert "Pv1" in parts and "Pv2" in parts
    assert "Pp1" in parts and "Pp2" in parts


def test_pdf_to_musicxml_chunked_raises_when_all_pages_fail(tmp_path):
    """If every page fails, raise RuntimeError."""
    pdf = tmp_path / "input.pdf"
    pdf.write_bytes(b"%PDF-1.4 fake")
    out_dir = tmp_path / "omr_out"
    out_dir.mkdir()

    import subprocess as _subprocess

    with (
        patch("pipeline.audiveris._count_pdf_pages", return_value=2),
        patch("pipeline.audiveris._extract_pdf_pages"),
        patch("pipeline.audiveris._run_audiveris",
              side_effect=_subprocess.CalledProcessError(1, "audiveris", stderr="crash")),
    ):
        with pytest.raises(RuntimeError, match="no MusicXML"):
            _pdf_to_musicxml_chunked("audiveris", pdf, out_dir)


def test_pdf_to_musicxml_chunked_budget_stops_early(tmp_path):
    """With a tight budget, chunked processing stops before processing all pages."""
    import time as _time_mod

    pdf = tmp_path / "input.pdf"
    pdf.write_bytes(b"%PDF-1.4 fake")
    out_dir = tmp_path / "omr_out"
    out_dir.mkdir()

    pages_processed = []

    def fake_run_audiveris(cmd, pdf_path, chunk_dir, timeout=None):
        pages_processed.append(chunk_dir.name)
        _make_mxl(_PAGE1_XML, chunk_dir / "page.mxl")

    # _AUDIVERIS_CHUNK_TIMEOUT defaults to 240.  budget=300.
    # monotonic call sequence: start(0), page-1-check(0→0+240<300 proceed), page-2-check(120→120+240>=300 stop).
    with (
        patch("pipeline.audiveris._count_pdf_pages", return_value=5),
        patch("pipeline.audiveris._extract_pdf_pages", lambda src, f, l, dst: dst.write_bytes(b"")),
        patch("pipeline.audiveris._run_audiveris", side_effect=fake_run_audiveris),
        patch.object(_time_mod, "monotonic", side_effect=[0.0, 0.0, 120.0]),
    ):
        result = _pdf_to_musicxml_chunked("audiveris", pdf, out_dir, budget_secs=300)

    # Only 1 page processed (budget check fires before page 2)
    assert len(pages_processed) == 1
    assert result.exists()


# ---------------------------------------------------------------------------
# pdf_to_musicxml timeout → chunked fallback
# ---------------------------------------------------------------------------

def test_pdf_to_musicxml_falls_back_to_chunked_on_timeout(tmp_path):
    """When the whole-file run times out, pdf_to_musicxml retries page-by-page."""
    pdf = tmp_path / "input.pdf"
    pdf.write_bytes(b"%PDF-1.4 fake")
    out_dir = tmp_path / "omr_out"
    out_dir.mkdir()

    def fake_run_audiveris(cmd, pdf_path, out_dir_inner, timeout=None):
        if out_dir_inner == out_dir:
            # Whole-file attempt: simulate timeout
            raise RuntimeError("Audiveris timed out after 900s — score may be too long or complex")
        # Per-page chunks succeed
        _make_mxl(_PAGE1_XML, out_dir_inner / "page.mxl")

    with (
        patch("pipeline.audiveris._find_audiveris", return_value="audiveris"),
        patch("pipeline.audiveris._count_pdf_pages", return_value=5),
        patch("pipeline.audiveris._extract_pdf_pages", lambda src, f, l, dst: dst.write_bytes(b"")),
        patch("pipeline.audiveris._run_audiveris", side_effect=fake_run_audiveris),
    ):
        result = pdf_to_musicxml(pdf, out_dir)

    assert result.exists()
    root = ET.parse(result).getroot()
    # 5 pages with chunk_pages=4 → 2 chunks (1-4, 5-5), each yields _PAGE1_XML (2 measures) = 4 total
    measures = root.find("part[@id='Pv1']").findall("measure")
    assert len(measures) == 4
