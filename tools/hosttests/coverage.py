"""Print each target's line and function coverage from llvm-cov's summary."""
import json
import os
import sys

files = {}
for f in json.load(open(sys.argv[1]))["data"][0]["files"]:
    path = os.path.normpath(f["filename"])
    files[path] = f["summary"]
print(f"{'parser':<10} {'file':<36} {'lines':>16} {'functions':>10}")
for row in open(sys.argv[2]):
    name, *paths = row.split()
    for p in paths:
        s = next((s for q, s in files.items() if q.endswith("/" + p)), None)
        if s is None:
            sys.exit(f"no coverage for {p}")
        l, f = s["lines"], s["functions"]
        print(f"{name:<10} {p:<36} {l['covered']:>5}/{l['count']:<5} {l['percent']:>3.0f}% {f['covered']:>4}/{f['count']}")
