#!/usr/bin/env python3
"""File: sidecar/pipeline/audiveris.py

Purpose: Run Audiveris OMR on a PDF to produce MusicXML.

Role:
  Thin subprocess wrapper. Audiveris is a Java OMR engine that accepts
  PDFs natively and emits one .mxl (compressed MusicXML) per score.
  The spike uses it as a black box: pdf in, .musicxml out.
  On export failure (e.g. overly complex scores), retries per-page
  via _pdf_to_musicxml_chunked, merging partial results.

Exports:
  - pdf_to_musicxml(pdf_path, out_dir) -> Path
  - extract_bar_coords_for_output(out_dir) -> list[dict]
  - AudiverisMissing exception

Depends on:
  - external: `audiveris` on PATH (or AUDIVERIS_CMD env override)
  - external: `gs` (ghostscript) for page splitting and counting

Invariants & gotchas:
  - Audiveris writes <stem>.mxl; we unpack it to .musicxml for easy
    downstream parsing. If the PDF has multiple movements Audiveris
    emits <stem>.mvt1.mxl etc.; we return the first one found.
  - Long-running (tens of seconds per page). Caller should not block
    the request thread on this for production.
  - Chunked output lands in chunk_NNN/ subdirs. extract_bar_coords_for_output
    detects this layout and overrides page numbers to match the original PDF.

Last updated: Sprint 37 (2026-05-24) -- fix rest-fill measure missing attributes (verovio single-track bug); drop noise voice parts below 5% pitched threshold
"""
from __future__ import annotations

import os
import re
import shutil
import subprocess
import xml.etree.ElementTree as ET
import zipfile
from pathlib import Path


class AudiverisMissing(RuntimeError):
    """Raised when the `audiveris` binary cannot be located."""


def _find_audiveris() -> str:
    override = os.environ.get("AUDIVERIS_CMD")
    if override:
        return override
    found = shutil.which("audiveris")
    if not found:
        raise AudiverisMissing(
            "audiveris not found on PATH. Install from "
            "https://github.com/Audiveris/audiveris or set AUDIVERIS_CMD."
        )
    return found


def _page_dims_pts(pdf_path: Path) -> tuple[float, float]:
    """Return the largest (width, height) in points across all pages."""
    gs = shutil.which("gs") or shutil.which("ghostscript")
    if gs is None:
        return 595.0, 842.0  # A4 fallback
    result = subprocess.run(
        [gs, "-dNOPAUSE", "-dBATCH", "-sDEVICE=bbox", str(pdf_path)],
        capture_output=True, text=True,
    )
    max_w = max_h = 0.0
    for line in (result.stdout + result.stderr).splitlines():
        if line.startswith("%%BoundingBox:"):
            parts = line.split()
            if len(parts) == 5:
                w = float(parts[3]) - float(parts[1])
                h = float(parts[4]) - float(parts[2])
                max_w, max_h = max(max_w, w), max(max_h, h)
    return (max_w or 595.0, max_h or 842.0)


def _count_pdf_pages(pdf_path: Path) -> int:
    gs = shutil.which("gs") or shutil.which("ghostscript")
    if gs is None:
        return 1
    result = subprocess.run(
        [gs, "-dNOPAUSE", "-dBATCH", "-sDEVICE=bbox", str(pdf_path)],
        capture_output=True, text=True,
    )
    count = sum(
        1 for line in (result.stdout + result.stderr).splitlines()
        if line.startswith("%%BoundingBox:")
    )
    return count if count > 0 else 1


def _extract_pdf_page(pdf_path: Path, page_num: int, out_path: Path) -> None:
    """Extract a single 1-based page from a PDF using ghostscript."""
    _extract_pdf_pages(pdf_path, page_num, page_num, out_path)


def _extract_pdf_pages(pdf_path: Path, first_page: int, last_page: int, out_path: Path) -> None:
    """Extract a range of pages (1-based, inclusive) from a PDF using ghostscript."""
    gs = shutil.which("gs") or shutil.which("ghostscript")
    if gs is None:
        raise RuntimeError("ghostscript not found; cannot split PDF pages")
    subprocess.run(
        [gs, "-dNOPAUSE", "-dBATCH", "-sDEVICE=pdfwrite",
         f"-dFirstPage={first_page}", f"-dLastPage={last_page}",
         f"-sOutputFile={out_path}", str(pdf_path)],
        check=True, capture_output=True, text=True,
    )


def _downsample_pdf(pdf_path: Path, out_dir: Path) -> Path:
    """Render PDF pages at reduced resolution so Audiveris stays under its 20MP limit.

    Audiveris renders PDFs at ~300 DPI based on page dimensions in points
    (not the embedded image pixels).  Downsampling the image alone does not
    help; we must also reduce the page dimensions in the output PDF.

    Strategy:
      1. Render pages as PNG at RENDER_DPI (good enough for OMR).
      2. Save the PDF with save_dpi = RENDER_DPI / scale, where scale shrinks
         the page dimensions so Audiveris's 300-DPI render stays under 18 MP.
    """
    import math
    from PIL import Image

    gs = shutil.which("gs") or shutil.which("ghostscript")
    if gs is None:
        raise RuntimeError("ghostscript not found; cannot downsample oversized PDF")

    AUDIVERIS_DPI   = 300     # Audiveris renders PDFs at this DPI
    AUDIVERIS_MAX   = 18_000_000
    RENDER_DPI      = 150     # quality we render pages at

    page_w, page_h = _page_dims_pts(pdf_path)
    # Current pixel count Audiveris would see:
    audiveris_px = (page_w * AUDIVERIS_DPI / 72) * (page_h * AUDIVERIS_DPI / 72)
    scale = math.sqrt(AUDIVERIS_MAX / audiveris_px)  # < 1 when oversized

    # save_dpi: tells Pillow how many pixels = 1 inch, shrinking page dims by scale
    save_dpi = int(math.ceil(RENDER_DPI / scale))

    png_pattern = str(out_dir / "page_%04d.png")
    subprocess.run(
        [gs, "-dNOPAUSE", "-dBATCH", "-sDEVICE=pnggray",
         f"-r{RENDER_DPI}", f"-sOutputFile={png_pattern}", str(pdf_path)],
        check=True, capture_output=True, text=True,
    )

    pages = sorted(out_dir.glob("page_*.png"))
    if not pages:
        raise RuntimeError("ghostscript produced no PNG pages")

    Image.MAX_IMAGE_PIXELS = None  # safe: we generated these images ourselves
    imgs = [Image.open(p).convert("L") for p in pages]
    out_path = out_dir / "input_resampled.pdf"
    imgs[0].save(
        str(out_path), "PDF", resolution=save_dpi,
        save_all=True, append_images=imgs[1:],
    )
    for p in pages:
        p.unlink()
    return out_path


_AUDIVERIS_TIMEOUT = int(os.environ.get("AUDIVERIS_TIMEOUT_SECS", "900"))
# Per-chunk subprocess timeout.  With 4-page chunks a single page gets ~60 s on average.
_AUDIVERIS_CHUNK_TIMEOUT = int(os.environ.get("AUDIVERIS_CHUNK_TIMEOUT_SECS", "240"))
# Number of consecutive PDF pages per chunk.  Multi-page chunks give Audiveris enough
# system-context to recognise all staves; single-page processing only finds the top staff.
_AUDIVERIS_CHUNK_PAGES = int(os.environ.get("AUDIVERIS_CHUNK_PAGES", "4"))
# Budget for the entire chunked pass (seconds); avoids blowing past gunicorn's worker
# timeout when a file has many pages.  Set to 0 to disable the budget.
_AUDIVERIS_CHUNKED_TOTAL_SECS = int(os.environ.get("AUDIVERIS_CHUNKED_TOTAL_SECS", "3000"))


def _is_export_failure(stderr: str) -> bool:
    return "Error in export" in stderr or "Exception on input" in stderr


def _run_audiveris(cmd: str, pdf_path: Path, out_dir: Path, timeout: int | None = None) -> None:
    effective_timeout = timeout if timeout is not None else _AUDIVERIS_TIMEOUT
    try:
        proc = subprocess.Popen(
            [cmd, "-batch", "-export", "-output", str(out_dir), str(pdf_path)],
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )
    except FileNotFoundError:
        raise AudiverisMissing(f"audiveris binary not executable: {cmd!r}")

    try:
        stdout, stderr = proc.communicate(timeout=effective_timeout)
    except subprocess.TimeoutExpired:
        proc.kill()
        # Drain remaining output with a short timeout so we don't block
        # waiting for the JVM to flush its buffers after SIGKILL.
        try:
            proc.communicate(timeout=10)
        except subprocess.TimeoutExpired:
            pass
        raise RuntimeError(
            f"Audiveris timed out after {effective_timeout}s — "
            "score may be too long or complex"
        )

    if proc.returncode != 0:
        combined = stdout + stderr
        raise subprocess.CalledProcessError(
            proc.returncode,
            cmd,
            output=stdout,
            stderr=combined,
        )


def extract_measure_coords(omr_path: Path) -> list[dict]:
    """Parse an Audiveris .omr file and return normalised bounding boxes for every
    measure (MeasureStack) in page order.

    Returns [{page, bar_seq, x_frac, y_frac, w_frac, h_frac}, ...] where all
    coords are fractions of the OMR image dimensions (0–1).  Multiply by the
    display PNG pixel dimensions in the browser to get screen coordinates.

    Because the fractions are relative to the physical page, they remain valid
    whether the .omr came from the original PDF or from a downsampled copy.
    """
    results: list[dict] = []
    bar_seq = 0

    with zipfile.ZipFile(omr_path) as zf:
        sheet_names = sorted(
            n for n in zf.namelist()
            if re.match(r"sheet#\d+/sheet#\d+\.xml$", n)
        )
        for sheet_name in sheet_names:
            page_num = int(re.search(r"sheet#(\d+)", sheet_name).group(1))
            root = ET.fromstring(zf.read(sheet_name).decode())

            pic = root.find("picture")
            if pic is None:
                continue
            omr_w = int(pic.get("width", "1"))
            omr_h = int(pic.get("height", "1"))

            for page_el in root.iter("page"):
                for system_el in page_el.findall("system"):
                    stacks = system_el.findall("stack")
                    if not stacks:
                        continue

                    # Barlines live inside this system's <sig>, not at the root.
                    barlines: list[tuple[int, int]] = []  # (top_y, bot_y)
                    sig = system_el.find("sig")
                    if sig is not None:
                        inters = sig.find("inters")
                        if inters is not None:
                            for el in inters:
                                if el.tag == "barline":
                                    b = el.find("bounds")
                                    if b is not None:
                                        by = int(b.get("y", 0))
                                        bh = int(b.get("h", 0))
                                        barlines.append((by, by + bh))

                    if barlines:
                        raw_top = min(by for by, _ in barlines)
                        raw_bot = max(bt for _, bt in barlines)
                    else:
                        raw_top, raw_bot = 0, omr_h

                    # 25% padding covers stems, dynamics and ledger lines.
                    pad = int((raw_bot - raw_top) * 0.25)
                    sys_top = max(0, raw_top - pad)
                    sys_bot = min(omr_h, raw_bot + pad)

                    for stack_el in stacks:
                        sx0 = int(stack_el.get("left", 0))
                        sx1 = int(stack_el.get("right", omr_w))
                        # Skip the tiny "final barline" stub that Audiveris emits
                        # as a near-zero-width trailing stack.
                        if (sx1 - sx0) / omr_w < 0.04:
                            continue
                        bar_seq += 1
                        results.append({
                            "page": page_num,
                            "bar_seq": bar_seq,
                            "x_frac": sx0 / omr_w,
                            "y_frac": sys_top / omr_h,
                            "w_frac": (sx1 - sx0) / omr_w,
                            "h_frac": (sys_bot - sys_top) / omr_h,
                        })

    return results


# Keywords that identify keyboard/accompaniment parts as distinct from vocal parts.
_PIANO_KEYWORDS = frozenset(
    ["piano", "keyboard", "harpsichord", "organ", "pianoforte", "accomp", "klavier"]
)


def _part_category(score_part_el: ET.Element) -> str:
    """Return 'piano' for keyboard/accompaniment parts, 'voice' for everything else."""
    name_el = score_part_el.find("part-name")
    name = (name_el.text or "").lower() if name_el is not None else ""
    return "piano" if any(kw in name for kw in _PIANO_KEYWORDS) else "voice"


def _clef_rank(part_el: ET.Element) -> int:
    """Pitch ordering heuristic from the first clef found: G=0 (high), C=1, F=2 (low)."""
    for measure in part_el.findall("measure"):
        for attrs_el in measure.findall("attributes"):
            clef_el = attrs_el.find("clef")
            if clef_el is not None:
                sign_el = clef_el.find("sign")
                sign = (sign_el.text or "").upper() if sign_el is not None else ""
                return {"G": 0, "C": 1, "F": 2}.get(sign, 1)
    return 1


def _make_rest_measure(number: int) -> ET.Element:
    """Whole-bar rest measure — used when a part is absent from a page."""
    m = ET.Element("measure")
    m.set("number", str(number))
    note = ET.SubElement(m, "note")
    rest = ET.SubElement(note, "rest")
    rest.set("measure", "yes")
    dur = ET.SubElement(note, "duration")
    dur.text = "4"
    return m


def _merge_musicxml_pages(xml_paths: list[Path], out_path: Path) -> Path:
    """Merge per-page MusicXML files into one score-partwise document.

    Handles pages with varying part counts:
    - Classifies each part as 'voice' or 'piano' by name.
    - Within each category, orders parts high→low by clef (G < C < F).
    - Takes the maximum voice count and maximum piano count across all pages.
    - Pages with fewer parts than the maximum have their missing slots filled
      with whole-bar rest measures so every output part has the same measure count.
    - Output parts use canonical IDs: Pv1, Pv2, … (voices) then Pp1, Pp2, … (piano).
    """
    if len(xml_paths) == 1:
        shutil.copy(xml_paths[0], out_path)
        return out_path

    # --- Parse and classify parts per page ---
    # page_data: list of (voice_slots, piano_slots)
    # each slot is (score_part_el | None, part_el)
    page_data: list[tuple[list, list]] = []
    first_root: ET.Element | None = None

    for p in xml_paths:
        try:
            root = ET.parse(p).getroot()
        except ET.ParseError:
            continue
        if first_root is None:
            first_root = root

        part_list_el = root.find("part-list")
        id_to_sp: dict[str, ET.Element] = {}
        if part_list_el is not None:
            for sp in part_list_el.findall("score-part"):
                id_to_sp[sp.get("id", "")] = sp

        voice_slots: list[tuple] = []
        piano_slots: list[tuple] = []
        for part_el in root.findall("part"):
            sp = id_to_sp.get(part_el.get("id", ""))
            if sp is not None and _part_category(sp) == "piano":
                piano_slots.append((sp, part_el))
            else:
                voice_slots.append((sp, part_el))

        voice_slots.sort(key=lambda x: _clef_rank(x[1]))
        piano_slots.sort(key=lambda x: _clef_rank(x[1]))
        page_data.append((voice_slots, piano_slots))

    if not page_data or first_root is None:
        raise RuntimeError("No valid MusicXML pages to merge")

    max_v = max(len(p[0]) for p in page_data)
    max_p = max(len(p[1]) for p in page_data)

    # --- Build output XML ---
    out_root = ET.Element("score-partwise")
    out_root.set("version", first_root.get("version") or "4.0")

    # Copy non-structural top-level elements (work, identification, defaults…) from first page.
    for child in first_root:
        if child.tag not in ("part-list", "part"):
            out_root.append(ET.fromstring(ET.tostring(child)))

    # Build canonical part-list: voice parts Pv1…PvN, then piano parts Pp1…PpN.
    # For the score-part metadata use the first page that has each slot.
    out_part_list = ET.SubElement(out_root, "part-list")

    def _find_slot_sp(slot_index: int, category: str) -> ET.Element:
        """Return the score-part template for the i-th voice or piano slot."""
        for vslots, pslots in page_data:
            slots = vslots if category == "voice" else pslots
            if len(slots) > slot_index and slots[slot_index][0] is not None:
                return slots[slot_index][0]
        sp = ET.Element("score-part")
        label = "Voice" if category == "voice" else "Piano"
        name_el = ET.SubElement(sp, "part-name")
        name_el.text = f"{label} {slot_index + 1}"
        return sp

    for i in range(max_v):
        cid = f"Pv{i + 1}"
        sp_out = ET.fromstring(ET.tostring(_find_slot_sp(i, "voice")))
        sp_out.set("id", cid)
        out_part_list.append(sp_out)

    for i in range(max_p):
        cid = f"Pp{i + 1}"
        sp_out = ET.fromstring(ET.tostring(_find_slot_sp(i, "piano")))
        sp_out.set("id", cid)
        out_part_list.append(sp_out)

    # Create output part container elements.
    voice_out_parts = []
    piano_out_parts = []
    for i in range(max_v):
        pe = ET.SubElement(out_root, "part")
        pe.set("id", f"Pv{i + 1}")
        voice_out_parts.append(pe)
    for i in range(max_p):
        pe = ET.SubElement(out_root, "part")
        pe.set("id", f"Pp{i + 1}")
        piano_out_parts.append(pe)

    # --- Append measures page by page ---
    # _first_attrs tracks the first <attributes> element seen for each slot so we can
    # inject it into measure-1 of parts that begin with rest-fill (verovio requires
    # <attributes> in the first measure of every part to render it).
    next_num = 1
    _first_attrs: dict[tuple, ET.Element] = {}

    for page_voices, page_piano in page_data:
        _vs = page_voices[0][1] if page_voices else None
        _ps = page_piano[0][1] if page_piano else None
        first_src = _vs if _vs is not None else _ps
        page_measure_count = len(first_src.findall("measure")) if first_src is not None else 1

        for i, out_part in enumerate(voice_out_parts):
            if i < len(page_voices):
                for j, m in enumerate(page_voices[i][1].findall("measure")):
                    mc = ET.fromstring(ET.tostring(m))
                    mc.set("number", str(next_num + j))
                    out_part.append(mc)
                key = ("v", i)
                if key not in _first_attrs:
                    for m in page_voices[i][1].findall("measure"):
                        a = m.find("attributes")
                        if a is not None:
                            _first_attrs[key] = ET.fromstring(ET.tostring(a))
                            break
            else:
                for j in range(page_measure_count):
                    out_part.append(_make_rest_measure(next_num + j))

        for i, out_part in enumerate(piano_out_parts):
            if i < len(page_piano):
                for j, m in enumerate(page_piano[i][1].findall("measure")):
                    mc = ET.fromstring(ET.tostring(m))
                    mc.set("number", str(next_num + j))
                    out_part.append(mc)
                key = ("p", i)
                if key not in _first_attrs:
                    for m in page_piano[i][1].findall("measure"):
                        a = m.find("attributes")
                        if a is not None:
                            _first_attrs[key] = ET.fromstring(ET.tostring(a))
                            break
            else:
                for j in range(page_measure_count):
                    out_part.append(_make_rest_measure(next_num + j))

        next_num += page_measure_count

    # Fix 1: Inject <attributes> into the first measure of any part that begins with a
    # rest-fill measure.  Verovio silently skips parts whose first measure lacks <attributes>.
    for key, out_part in (
        [(("v", i), p) for i, p in enumerate(voice_out_parts)]
        + [(("p", i), p) for i, p in enumerate(piano_out_parts)]
    ):
        measures = out_part.findall("measure")
        if measures and measures[0].find("attributes") is None:
            saved = _first_attrs.get(key)
            if saved is not None:
                measures[0].insert(0, ET.fromstring(ET.tostring(saved)))

    # Fix 2: Drop voice parts whose pitched-note measure count is below 5% of total
    # (minimum 2).  Parts with almost no pitched content are OMR noise from pages that
    # misidentified extra staves; they pollute the synthesised track list and the score.
    # Guard: only apply when total_m >= 10 so small test fixtures are unaffected and
    # short scores don't trigger false-positive drops.
    total_m = next_num - 1
    noise_indices: set[int] = set()
    if total_m >= 10:
        min_pitched = max(2, round(total_m * 0.05))
        for i, out_part in enumerate(voice_out_parts):
            pitched = sum(1 for m in out_part.findall("measure") if m.find(".//pitch") is not None)
            if pitched < min_pitched:
                noise_indices.add(i)

    if noise_indices:
        drop_ids = {f"Pv{i + 1}" for i in noise_indices}
        keep_ids = [f"Pv{i + 1}" for i in range(max_v) if i not in noise_indices]
        rename = {old: f"Pv{new_i + 1}" for new_i, old in enumerate(keep_ids)}
        for sp in list(out_part_list.findall("score-part")):
            pid = sp.get("id", "")
            if pid in drop_ids:
                out_part_list.remove(sp)
            elif pid in rename:
                sp.set("id", rename[pid])
        for pe in list(out_root.findall("part")):
            pid = pe.get("id", "")
            if pid in drop_ids:
                out_root.remove(pe)
            elif pid in rename:
                pe.set("id", rename[pid])

    ET.ElementTree(out_root).write(str(out_path), xml_declaration=True, encoding="UTF-8")
    return out_path


def _pdf_to_musicxml_chunked(
    cmd: str,
    pdf_path: Path,
    out_dir: Path,
    budget_secs: int | None = None,
    chunk_pages: int = 1,
) -> Path:
    """Split PDF into chunks, OMR each chunk, merge MusicXML.

    chunk_pages — how many consecutive PDF pages per Audiveris run.  Multi-page
    chunks (default 1 for backward compat, but 4+ recommended via _AUDIVERIS_CHUNK_PAGES)
    give Audiveris enough system-context to recognise all staves on dense scores.

    budget_secs — if set, stop starting new chunks once elapsed + _AUDIVERIS_CHUNK_TIMEOUT
    would exceed the budget.
    """
    import time

    start = time.monotonic()
    n_pages = _count_pdf_pages(pdf_path)
    xml_paths: list[Path] = []

    first_page = 1
    while first_page <= n_pages:
        if budget_secs:
            elapsed = time.monotonic() - start
            if elapsed + _AUDIVERIS_CHUNK_TIMEOUT >= budget_secs:
                break

        last_page = min(first_page + chunk_pages - 1, n_pages)
        chunk_dir = out_dir / f"chunk_{first_page:03d}"
        chunk_dir.mkdir(parents=True, exist_ok=True)
        chunk_pdf = chunk_dir / "chunk.pdf"

        try:
            _extract_pdf_pages(pdf_path, first_page, last_page, chunk_pdf)
        except Exception:
            first_page += chunk_pages
            continue

        try:
            _run_audiveris(cmd, chunk_pdf, chunk_dir, timeout=_AUDIVERIS_CHUNK_TIMEOUT)
        except (subprocess.CalledProcessError, RuntimeError):
            first_page += chunk_pages
            continue

        mxl_files = sorted(chunk_dir.rglob("*.mxl"))
        if mxl_files:
            mxl = mxl_files[0]
            xml_out = chunk_dir / (mxl.stem + ".musicxml")
            try:
                with zipfile.ZipFile(mxl) as zf:
                    inner = next(
                        (n for n in zf.namelist() if n.endswith(".xml") and not n.startswith("META-INF")),
                        None,
                    )
                    if inner:
                        xml_out.write_bytes(zf.read(inner))
                        xml_paths.append(xml_out)
            except Exception:
                pass
        else:
            xml_files = sorted(chunk_dir.rglob("*.musicxml")) + sorted(chunk_dir.rglob("*.xml"))
            if xml_files:
                xml_paths.append(xml_files[0])

        first_page += chunk_pages

    if not xml_paths:
        raise RuntimeError("Audiveris page-by-page fallback produced no MusicXML output")

    return _merge_musicxml_pages(xml_paths, out_dir / "merged.musicxml")


def extract_bar_coords_for_output(out_dir: Path) -> list[dict]:
    """Extract normalised bar coords from an OMR output directory.

    Handles both single-run layout (one .omr at the top level) and chunked
    layout (chunk_NNN/ subdirs). In the chunked case, page numbers are
    overridden to the original PDF page number rather than the per-chunk
    internal sheet number (which always starts at 1).
    """
    out_dir = Path(out_dir)
    chunk_dirs = sorted(out_dir.glob("chunk_*"))
    if chunk_dirs:
        results: list[dict] = []
        bar_seq = 0
        for chunk_dir in chunk_dirs:
            try:
                # chunk dir name encodes the first (1-based) PDF page of the chunk
                chunk_start_page = int(chunk_dir.name.split("_")[1])
            except (IndexError, ValueError):
                continue
            omr_files = sorted(chunk_dir.rglob("*.omr"))
            if not omr_files:
                continue
            try:
                coords = extract_measure_coords(omr_files[0])
            except Exception:
                continue
            for c in coords:
                bar_seq += 1
                # c["page"] is the internal 1-based sheet number within this chunk.
                # Map it to the absolute PDF page: sheet 1 → chunk_start_page, etc.
                abs_page = c["page"] - 1 + chunk_start_page
                results.append({
                    "page": abs_page,
                    "bar_seq": bar_seq,
                    "x_frac": c["x_frac"],
                    "y_frac": c["y_frac"],
                    "w_frac": c["w_frac"],
                    "h_frac": c["h_frac"],
                })
        return results

    omr_files = sorted(out_dir.rglob("*.omr"))
    if not omr_files:
        return []
    return extract_measure_coords(omr_files[0])


def rasterize_pdf_for_display(pdf_path: Path, out_dir: Path) -> list[Path]:
    """Rasterize every page of a PDF to a colour PNG for browser display.

    Uses ghostscript.  DPI is chosen so the output is ~1400 px wide —
    enough for readable notation without serving oversized images.
    Idempotent: returns existing pages without re-rendering.
    """
    out_dir.mkdir(parents=True, exist_ok=True)
    existing = sorted(out_dir.glob("page_*.png"))
    if existing:
        return existing

    gs = shutil.which("gs") or shutil.which("ghostscript")
    if gs is None:
        raise RuntimeError("ghostscript not found; cannot rasterise PDF for display")

    page_w, _ = _page_dims_pts(pdf_path)
    dpi = max(36, min(150, int(1400 * 72 / max(page_w, 1))))

    pattern = str(out_dir / "page_%04d.png")
    subprocess.run(
        [gs, "-dNOPAUSE", "-dBATCH", "-sDEVICE=png16m",
         f"-r{dpi}", f"-sOutputFile={pattern}", str(pdf_path)],
        check=True, capture_output=True, text=True,
    )
    return sorted(out_dir.glob("page_*.png"))


def pdf_to_musicxml(pdf_path: Path, out_dir: Path) -> Path:
    pdf_path = Path(pdf_path)
    out_dir = Path(out_dir)
    out_dir.mkdir(parents=True, exist_ok=True)
    cmd = _find_audiveris()

    try:
        _run_audiveris(cmd, pdf_path, out_dir)
    except subprocess.CalledProcessError as exc:
        if "Too large image" in (exc.stderr or ""):
            pdf_path = _downsample_pdf(pdf_path, out_dir)
            _run_audiveris(cmd, pdf_path, out_dir)
        elif _is_export_failure(exc.stderr or ""):
            return _pdf_to_musicxml_chunked(cmd, pdf_path, out_dir)
        else:
            raise
    except RuntimeError as exc:
        if "timed out" in str(exc).lower():
            # Whole-file timed out; retry in multi-page chunks so Audiveris has
            # enough system-context to recognise all staves on dense scores.
            budget = _AUDIVERIS_CHUNKED_TOTAL_SECS if _AUDIVERIS_CHUNKED_TOTAL_SECS > 0 else None
            return _pdf_to_musicxml_chunked(
                cmd, pdf_path, out_dir,
                budget_secs=budget,
                chunk_pages=_AUDIVERIS_CHUNK_PAGES,
            )
        raise

    mxl_files = sorted(out_dir.rglob("*.mxl"))
    if not mxl_files:
        xml_files = sorted(out_dir.rglob("*.xml")) + sorted(out_dir.rglob("*.musicxml"))
        if not xml_files:
            raise RuntimeError(f"Audiveris produced no MusicXML in {out_dir}")
        return xml_files[0]

    mxl = mxl_files[0]
    extracted = out_dir / (mxl.stem + ".musicxml")
    with zipfile.ZipFile(mxl) as zf:
        inner = next(
            (n for n in zf.namelist() if n.endswith(".xml") and not n.startswith("META-INF")),
            None,
        )
        if inner is None:
            raise RuntimeError(f"No score XML inside {mxl}")
        extracted.write_bytes(zf.read(inner))
    return extracted
