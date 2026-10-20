"""Harvest model-name string literals from provider const tables -> JSON.

Only `const NAME: &[...]` / `= [...]` blocks are scanned; bare `const NAME: &str`
assignments are reported separately. Used to build src/catalog.rs.
"""
import json
import re
from pathlib import Path

SRC = Path(__file__).resolve().parent.parent / "src"

TABLE = re.compile(r"const\s+(\w+)[^=]*=\s*&?\[((?:.|\n)*?)\];", re.M)
STR = re.compile(r'"([^"]+)"')

SKIP = {"0000110b-", "0000111e-", "00001108-", "00001131-"}

out = {}
for f in sorted(SRC.glob("*.rs")):
    text = f.read_text(encoding="utf-8")
    names = []
    for m in TABLE.finditer(text):
        block = m.group(2)
        if "&str" not in block and '"' not in block:
            continue
        for s in STR.findall(block):
            if s in SKIP or len(s) < 3:
                continue
            if re.fullmatch(r"[0-9a-fA-F\-]+", s):
                continue
            names.append(s)
    # bare consts like const NAME: &str = "...";
    for m in re.finditer(r'const\s+\w+:\s*&str\s*=\s*"([^"]+)"', text):
        s = m.group(1)
        if len(s) >= 4 and not re.fullmatch(r"[0-9a-fA-F\-]+", s):
            names.append(s)
    names = sorted(set(names))
    if names:
        out[f.name] = names

print(json.dumps(out, ensure_ascii=False, indent=1))
