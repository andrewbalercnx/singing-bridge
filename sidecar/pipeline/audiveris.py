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

Last updated: Sprint 37 (2026-05-23) -- chunked fallback on timeout; Popen drain fix; budget_secs guard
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
    gs = shutil.which("gs") or shutil.which("ghostscript")
    if gs is None:
        raise RuntimeError("ghostscript not found; cannot split PDF pages")
    subprocess.run(
        [gs, "-dNOPAUSE", "-dBATCH", "-sDEVICE=pdfwrite",
         f"-dFirstPage={page_num}", f"-dLastPage={page_num}",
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
_AUDIVERIS_CHUNK_TIMEOUT = int(os.environ.get("AUDIVERIS_CHUNK_TIMEOUT_SECS", "120"))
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


def _merge_musicxml_pages(xml_paths: list[Path], out_path: Path) -> Path:
    """Merge per-page MusicXML files into one score-partwise document.

    Renumbers measures sequentially across pages and appends each page's
    measures to the matching part in the first (base) document.
    """
    if len(xml_paths) == 1:
        shutil.copy(xml_paths[0], out_path)
        return out_path

    trees = []
    for p in xml_paths:
        try:
            trees.append(ET.parse(p))
        except ET.ParseError:
            continue
    if not trees:
        raise RuntimeError("No valid MusicXML pages to merge")

    base_root = trees[0].getroot()
    next_num = 1

    # Renumber measures in the base page
    for part_el in base_root.findall("part"):
        for i, measure in enumerate(part_el.findall("measure")):
            measure.set("number", str(next_num + i))
    first_parts = base_root.findall("part")
    if first_parts:
        next_num += len(first_parts[0].findall("measure"))

    for tree in trees[1:]:
        root = tree.getroot()
        page_parts = root.findall("part")
        if not page_parts:
            continue
        page_measure_count = len(page_parts[0].findall("measure"))
        for part_el in page_parts:
            part_id = part_el.get("id")
            base_part = next(
                (p for p in base_root.findall("part") if p.get("id") == part_id),
                None,
            )
            if base_part is None:
                continue
            for i, measure in enumerate(part_el.findall("measure")):
                measure.set("number", str(next_num + i))
                base_part.append(measure)
        next_num += page_measure_count

    trees[0].write(str(out_path), xml_declaration=True, encoding="UTF-8")
    return out_path


def _pdf_to_musicxml_chunked(
    cmd: str,
    pdf_path: Path,
    out_dir: Path,
    budget_secs: int | None = None,
) -> Path:
    """Per-page Audiveris fallback: split PDF, OMR each page, merge MusicXML.

    budget_secs — if set, stop starting new pages once elapsed + _AUDIVERIS_CHUNK_TIMEOUT
    would exceed the budget.  Pages already in-flight are not interrupted.
    """
    import time

    start = time.monotonic()
    n_pages = _count_pdf_pages(pdf_path)
    xml_paths: list[Path] = []

    for page_num in range(1, n_pages + 1):
        if budget_secs:
            elapsed = time.monotonic() - start
            if elapsed + _AUDIVERIS_CHUNK_TIMEOUT >= budget_secs:
                break
        chunk_dir = out_dir / f"chunk_{page_num:03d}"
        chunk_dir.mkdir(parents=True, exist_ok=True)
        page_pdf = chunk_dir / "page.pdf"

        try:
            _extract_pdf_page(pdf_path, page_num, page_pdf)
        except Exception:
            continue

        try:
            _run_audiveris(cmd, page_pdf, chunk_dir, timeout=_AUDIVERIS_CHUNK_TIMEOUT)
        except (subprocess.CalledProcessError, RuntimeError):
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
                page_num = int(chunk_dir.name.split("_")[1])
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
                results.append({
                    "page": page_num,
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
            # Whole-file attempt timed out; retry page-by-page with a time budget
            # so the gunicorn worker timeout is not exceeded.
            budget = _AUDIVERIS_CHUNKED_TOTAL_SECS if _AUDIVERIS_CHUNKED_TOTAL_SECS > 0 else None
            return _pdf_to_musicxml_chunked(cmd, pdf_path, out_dir, budget_secs=budget)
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
