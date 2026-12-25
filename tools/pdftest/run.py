#!/usr/bin/env python3
"""run.py [--work DIR] [--dpi 96] [--fuzz SECONDS] [FILE.pdf ...]

Checks the kernel's PDF code (src/userland/pdf) on this machine:

  1. builds tools/pdftest, and makes the test PDFs (make_pdfs.py);
  2. draws every page with it and with poppler (pdftoppm), and says how far
     apart they are; DIR/compare/NAME-PAGE.png has them side by side: ours,
     poppler's, and where they differ;
  3. compares the text with pdftotext's;
  4. with --fuzz, runs damaged copies of them for that long on every CPU.

Given files, it compares those instead. Needs poppler-utils, Pillow and
numpy; make_pdfs.py uses reportlab, Ghostscript, qpdf, LibreOffice and
Chromium where they're there.
"""
import argparse
import glob
import os
import re
import subprocess
import sys
import tempfile
from concurrent.futures import ThreadPoolExecutor

import numpy as np
from PIL import Image

HERE = os.path.dirname(os.path.abspath(__file__))
TOOLCHAIN = os.environ.get("RUSTUP_TOOLCHAIN", "nightly-2026-05-11")
ap = argparse.ArgumentParser()
ap.add_argument("--work", default=os.path.join(tempfile.gettempdir(), "pdftest"))
ap.add_argument("--dpi", type=float, default=96)
ap.add_argument("--fuzz", type=int, default=0)
ap.add_argument("--seed", type=int, default=1)
ap.add_argument("files", nargs="*")
args = ap.parse_args()
work = os.path.abspath(args.work)
pdfs, pages, sheets = (os.path.join(work, d) for d in ("pdfs", "pages", "compare"))
for d in (pdfs, pages, sheets):
    os.makedirs(d, exist_ok=True)

target = os.path.join(work, "target")
subprocess.run(["cargo", f"+{TOOLCHAIN}", "build", "--quiet", "--manifest-path", os.path.join(HERE, "Cargo.toml"), "--target-dir", target], cwd=work, check=True)
TOOL = os.path.join(target, "debug", "pdftest")
if args.files:
    files = [os.path.abspath(f) for f in args.files]
else:
    if not glob.glob(os.path.join(pdfs, "*.pdf")):
        subprocess.run([sys.executable, os.path.join(HERE, "make_pdfs.py"), pdfs], check=True)
    files = sorted(glob.glob(os.path.join(pdfs, "*.pdf")))


def password(f):
    return "user" if "password" in f else None


def run(*cmd, errors=subprocess.STDOUT):
    r = subprocess.run(cmd, stdout=subprocess.PIPE, stderr=errors, timeout=300)
    return r.returncode, r.stdout.decode(errors="replace")


def words(s):
    return re.findall(r"\w+", s)


def compare(f):
    name = os.path.basename(f)[:-4]
    at = os.path.join(pages, name)
    for old in glob.glob(glob.escape(at) + "-*.ppm"):
        os.remove(old)
    pw = password(f)
    code, log = run(TOOL, "render", str(args.dpi), at + "-ours", f, *([pw] if pw else []))
    lines = [f"{name}: " + ("" if code == 0 else f"FAILED ({code}) ") + ("repaired " if "repaired" in log else "")]
    if code:
        lines.append("   " + log.strip()[-600:])
    if name == "hostile":
        # Only that it ends, and how: poppler takes many minutes over it.
        return code, "\n".join(lines + ["   " + l for l in log.splitlines()])
    extra = ["-upw", pw] if pw else []
    # The crop box, as a viewer shows.
    run("pdftoppm", "-cropbox", "-r", str(args.dpi), *extra, f, at + "-ref")
    ref = sorted(glob.glob(glob.escape(at) + "-ref-*.ppm"), key=lambda p: int(re.findall(r"\d+", p)[-1]))
    for i, r in enumerate(ref):
        ours = f"{at}-ours-{i + 1}.ppm"
        note = next((l for l in log.splitlines() if l.startswith(f"page {i + 1}:")), "")
        if not os.path.exists(ours):
            lines.append(f"   page {i + 1}: not drawn {note}")
            continue
        a, b = (np.asarray(Image.open(p).convert("RGB")).astype(int) for p in (ours, r))
        size = "" if a.shape == b.shape else f" size {a.shape[1]}x{a.shape[0]}, poppler {b.shape[1]}x{b.shape[0]}"
        h, w = min(a.shape[0], b.shape[0]), min(a.shape[1], b.shape[1])
        a, b = a[:h, :w], b[:h, :w]
        d = np.abs(a - b).max(axis=2)
        # Apart even from every neighbour of the same pixel: not just an
        # edge that fell half a pixel over.
        far = np.full((h, w), 255)
        pad = np.pad(b, ((1, 1), (1, 1), (0, 0)), mode="edge")
        for dy in range(3):
            for dx in range(3):
                far = np.minimum(far, np.abs(a - pad[dy:dy + h, dx:dx + w]).max(axis=2))
        left = re.sub(r"^page \d+: ", "", note)
        lines.append(f"   page {i + 1}: mean {d.mean():.2f}, {100 * (d > 64).mean():.2f}% differ, {100 * (far > 48).mean():.3f}% unlike anything near{size}   {left}")
        sheet = np.concatenate([a, b, np.repeat(255 - d[:, :, None], 3, axis=2)], axis=1).astype(np.uint8)
        Image.fromarray(sheet).save(os.path.join(sheets, f"{name}-{i + 1}.png"))
    if not ref:
        lines.append("   poppler drew nothing")
    _, ours = run(TOOL, "text", f, *([pw] if pw else []))
    _, theirs = run("pdftotext", "-raw", *(["-upw", pw] if pw else []), f, "-", errors=subprocess.DEVNULL)
    ours, theirs = words(ours), words(theirs)
    if ours or theirs:
        same = len(set(ours) & set(theirs))
        lines.append(f"   text: {len(ours)} words, poppler {len(theirs)}; {same} of {len(set(theirs))} different words found")
    return code, "\n".join(lines)


with ThreadPoolExecutor(os.cpu_count()) as pool:
    results = list(pool.map(compare, files))
for _, text in results:
    print(text)
bad = sum(code != 0 for code, _ in results)

if args.fuzz:
    # The streams uncompressed too, so damage reaches what's in them.
    plain = os.path.join(work, "plain")
    os.makedirs(plain, exist_ok=True)
    seeds = list(files)
    for f in files:
        if password(f) or os.path.basename(f).startswith("bad-"):
            continue
        o = os.path.join(plain, os.path.basename(f))
        run("qpdf", "--qdf", "--decrypt", "--object-streams=disable", f, o)
        if os.path.exists(o):
            seeds.append(o)
    with ThreadPoolExecutor(os.cpu_count()) as pool:
        jobs = [pool.submit(subprocess.run, [TOOL, "fuzz", str(args.seed + i), str(args.fuzz), *seeds], stdout=subprocess.PIPE, stderr=subprocess.STDOUT) for i in range(os.cpu_count())]
        for j in jobs:
            r = j.result()
            print(r.stdout.decode(errors="replace").strip()[-1500:])
            bad += r.returncode != 0
print("compared side by side in", sheets)
sys.exit(bad != 0)
