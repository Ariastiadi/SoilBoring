"""Export the declarative definitions of the Python server to JSON for the Rust server.

    python server/tools/export_defs.py        (from the repository root)

Writes
* ``server/data/entities.json``: ``entities.public_schema()`` (every record kind with its fields,
  roles, numbering, approval flow and owner settings), exactly what ``GET /api/schemas`` sends;
* ``server/data/sheets.json``: the worksheet catalogue in registration order. ``calc`` is the
  Python qualified name of the calculation (e.g. ``"calc_field.coordinates"``), which the Rust
  server dispatches through ``calc::registry()``; ``bounded`` marks laboratory calculations whose
  ``lab`` values are filtered by the result fields (``sheets_lab._bounded``). ``lab_results`` holds
  those result fields per test type;
* ``server/data/disposable_domains.txt``: a copy of the temporary-inbox list used by sign-up.

Kept until the cutover; afterwards the JSON files are the source.
"""
from __future__ import annotations

import dataclasses
import json
import os
import pathlib
import shutil
import sys

ROOT = pathlib.Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT))
os.environ.setdefault("DATA_DIR", str(ROOT / "server" / "target-export-data"))
os.environ.setdefault("AUTH_TOKEN_SECRET", "export-only-secret-" + "x" * 32)

from backend.app import entities, sheets, sheets_lab  # noqa: E402


def _calc_name(fn) -> tuple:
    """(qualified name, bounded) of a worksheet calculation."""
    if fn is None:
        return None, False
    bounded = False
    if fn.__name__ == "run" and fn.__closure__:
        # sheets_lab._bounded(key, fn): the wrapped calculation is in the closure.
        inner = [c.cell_contents for c in fn.__closure__ if callable(c.cell_contents)]
        if len(inner) == 1:
            fn, bounded = inner[0], True
    module = fn.__module__.rsplit(".", 1)[-1]
    return f"{module}.{fn.__qualname__}", bounded


def main() -> None:
    out_dir = ROOT / "server" / "data"
    out_dir.mkdir(parents=True, exist_ok=True)
    schema = entities.public_schema()
    (out_dir / "entities.json").write_text(json.dumps(schema, ensure_ascii=False, indent=1) + "\n", encoding="utf-8")

    items = []
    for s in sheets.all_sheets():
        name, bounded = _calc_name(s.calc)
        items.append({
            "key": s.key, "kind": s.kind, "group": s.group, "code": s.code, "label": s.label,
            "fields": [dataclasses.asdict(f) for f in s.fields],
            "calc": name, "bounded": bounded,
            "standards": [list(x) for x in s.standards], "example": s.example, "help": s.help, "link": s.link,
        })
    lab_results = {k: [dataclasses.asdict(f) for f in v] for k, v in sheets_lab.LAB_RESULTS.items()}
    payload = {"field_groups": [list(g) for g in sheets.FIELD_GROUPS], "sheets": items, "lab_results": lab_results}
    (out_dir / "sheets.json").write_text(json.dumps(payload, ensure_ascii=False, indent=1) + "\n", encoding="utf-8")
    shutil.copyfile(ROOT / "backend" / "app" / "disposable_domains.txt", out_dir / "disposable_domains.txt")
    print(f"{len(schema)} entities, {len(items)} worksheets")


if __name__ == "__main__":
    main()
