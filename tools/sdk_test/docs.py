#!/usr/bin/env python3
"""Checks sdk/README.md and sdk/docs: every C, C++ and Rust example compiles
against the SDK, every link leads somewhere, every veil_/va_ function named
exists. (The VSH examples: `cargo test` in tools/veilpack.) A block marked
`no-check` needs something from outside the SDK.

    python3 tools/sdk_test/docs.py     needs clang, cargo and a built veilpack
"""
import os, re, subprocess, sys, tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SDK = ROOT / "sdk"
DOCS = [SDK / "README.md", SDK / "templates/AGENTS.md", *sorted((SDK / "docs").glob("*.md"))]
problems = []


def slug(heading):
    h = re.sub(r"[^\w\- ]", "", re.sub(r"\[([^\]]*)\]\([^)]*\)", r"\1", heading).lower())
    return h.replace(" ", "-")


def anchors(path):
    text = re.sub(r"^```.*?^```", "", path.read_text(encoding="utf-8"), flags=re.M | re.S)
    return {slug(h.strip()) for h in re.findall(r"^#+ (.*)$", text, re.M)}


def links():
    for doc in DOCS:
        text = re.sub(r"^```.*?^```", "", doc.read_text(encoding="utf-8"), flags=re.M | re.S)
        for target in re.findall(r"\]\(([^)\s]+)\)", text):
            if target.startswith("http"):
                continue
            file, _, anchor = target.partition("#")
            to = (doc.parent / file).resolve() if file else doc
            if not to.exists():
                problems.append(f"{doc.relative_to(ROOT)}: {target}: no such file")
            elif anchor and anchor not in anchors(to):
                problems.append(f"{doc.relative_to(ROOT)}: {target}: no such heading")


def names():
    known = "".join(p.read_text(encoding="utf-8") for p in [SDK / "include/veil.h", SDK / "include/veil_app.h"])
    known = set(re.findall(r"\b(?:veil|va|VEIL|VA)_\w+", known))
    known |= {"veil_app", "veil_start", "veil_libc", "veil_text", "veil_abi", "VEIL_SDK", "VEIL_KEY"}
    for doc in DOCS:
        for name in re.findall(r"\b(?:veil|va|VEIL|VA)_\w+", doc.read_text(encoding="utf-8")):
            if name not in known and not name.endswith("_"):
                problems.append(f"{doc.relative_to(ROOT)}: {name} isn't in veil.h or veil_app.h")


def blocks(lang):
    for doc in DOCS:
        if doc.name == "calls.md":  # declarations, made from veil_abi
            continue
        for i, code in enumerate(re.findall(rf"^```{lang}\n(.*?)^```", doc.read_text(encoding="utf-8"), re.M | re.S)):
            yield f"{doc.stem.replace('-', '_')}_{lang}_{i}".lower(), code


def run(cmd, **kw):
    r = subprocess.run(cmd, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, **kw)
    if r.returncode:
        problems.append(f"{' '.join(map(str, cmd[:3]))} ...:\n{r.stdout[-6000:]}")
    return r


def main():
    links()
    names()
    done = 0
    with tempfile.TemporaryDirectory() as tmp:
        tmp = Path(tmp)
        for lang, ext, std in [("c", "c", "c17"), ("cpp", "cpp", "c++20")]:
            for name, code in blocks(lang):
                src = tmp / f"{name}.{ext}"
                src.write_text(code, encoding="utf-8")
                more = ["-fno-exceptions", "-fno-rtti"] if ext == "cpp" else []
                run(["clang", src.name, f"-std={std}", *more, "--target=x86_64-pc-windows-msvc", "-ffreestanding", "-nostdlibinc",
                     "-fsyntax-only", "-Wall", "-Werror", "-Wno-unused-function", "-Wno-unused-variable", "-Wno-empty-body",
                     f"-I{SDK}/include", f"-I{SDK}/include/libc"], cwd=tmp)
                done += 1
        exe = ROOT / "tools/veilpack/target/release" / ("veilpack.exe" if os.name == "nt" else "veilpack")
        app = tmp / "app"
        run([str(exe), "new", "rust", str(app), "org.example.docs"], env={**os.environ, "VEIL_SDK": str(SDK)})
        mods = []
        for name, code in blocks("rust"):
            code = re.sub(r"^(#!\[.*|extern crate alloc;|veil::main!.*)$", "", code, flags=re.M)
            (app / "src" / f"{name}.rs").write_text("#![allow(dead_code, unused_imports)]\n" + code, encoding="utf-8")
            mods.append(f"mod {name};\n")
            done += 1
        rs = app / "src/main.rs"
        rs.write_text(rs.read_text(encoding="utf-8").replace("extern crate alloc;\n", "extern crate alloc;\n" + "".join(mods), 1), encoding="utf-8")
        run(["cargo", "check", "--release"], cwd=app)
    for p in problems:
        print(p)
    print(f"{len(DOCS)} documents, {done} programs compiled, {len(problems)} problem(s)")
    sys.exit(bool(problems))


main()
