"""Differential fixture for the laboratory calculations (calc_lab.py, calc_lab_ext.py).

Runs every lab worksheet example plus generated edge inputs (empty data, zeros, negatives,
comma decimals, partial rows, extreme values, every select option) through the Python
calculations and writes the inputs with their results to
``server/tests/fixtures/calc_lab_diff.json`` (and the worksheet examples, which the ported unit
tests use, to ``server/tests/fixtures/lab_examples.json``). The Rust test
``server/tests/calc_lab_diff.rs`` runs the same inputs through the Rust port and compares the
results (numbers to 1e-9 relative, error texts exactly).

Two kinds of case:
- ``clean``: the input is first cleaned by the lab test field rules (as the API does) and the
  cleaned data is what both sides calculate; inputs the field rules refuse are skipped.
- ``raw``: the input goes to the calculation unchanged (as the Python unit tests call it).

Run from the repository root:  python3 server/tools/diff_calc_lab.py
"""
from __future__ import annotations

import copy
import json
import math
import os
import random
import sys
import tempfile

ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))
sys.path.insert(0, ROOT)
os.environ["DATA_DIR"] = tempfile.mkdtemp(prefix="soilboring-diff-")
os.environ.setdefault("AUTH_TOKEN_SECRET", "diff-secret-" + "x" * 32)
os.environ["SOILBORING_TESTING"] = "1"
for _name in ("DATABASE_URL", "POSTGRES_URL"):
    os.environ.pop(_name, None)

from backend.app import records, sheets, sheets_lab, sheets_lab_ext  # noqa: E402
from backend.app.calcbase import CalcError  # noqa: E402
from backend.app.entities import ENTITIES  # noqa: E402

OUT = os.path.join(ROOT, "server", "tests", "fixtures", "calc_lab_diff.json")
EXAMPLES_OUT = os.path.join(ROOT, "server", "tests", "fixtures", "lab_examples.json")
RANDOM_CASES = 25  # random mutations per worksheet
NOT_CALCULABLE = "The data cannot be calculated"


def json_safe(value):
    if isinstance(value, float) and not math.isfinite(value):
        return str(value)
    if isinstance(value, dict):
        return {k: json_safe(v) for k, v in value.items()}
    if isinstance(value, (list, tuple)):
        return [json_safe(v) for v in value]
    return value


def qualified(fn) -> str:
    return f"{fn.__module__.split('.')[-1]}.{fn.__name__}"


def run(fn, data):
    """The outcome of one calculation, as sheets.calculate reports it."""
    try:
        return {"ok": json_safe(fn(copy.deepcopy(data)))}
    except CalcError as exc:
        return {"error": str(exc)}
    except (ValueError, ZeroDivisionError) as exc:
        return {"error": str(exc) or NOT_CALCULABLE}
    except Exception as exc:  # an internal error in Python (HTTP 500); Rust must refuse too
        return {"crash": type(exc).__name__}


def field_spec(f):
    out = {"name": f.name, "type": f.type}
    if f.min is not None:
        out["min"] = f.min
    if f.max is not None:
        out["max"] = f.max
    if f.options:
        out["options"] = [list(o) for o in f.options]
    return out


RAW_FIELD = ENTITIES["lab_tests"].field("raw")


def clean(key, data):
    try:
        return records._clean_value(RAW_FIELD, data, "Test data", {"test_type": key}, lambda *_: True)
    except records.RecordError:
        return None


# --------------------------------------------------------------------------- mutations

def number_variants(f, value, short=False):
    if short:  # a column of an item table: fewer variants keep the fixture small
        out = [None, 0.0, -1.0]
        if f.max is not None:
            out.append(float(f.max))
        if isinstance(value, (int, float)) and not isinstance(value, bool):
            out.append(value * 10)
        return out
    out = [None, 0.0, -1.0, 1e-6, 1e6]
    if f.min is not None:
        out.append(float(f.min))
    if f.max is not None:
        out.append(float(f.max))
    if isinstance(value, (int, float)) and not isinstance(value, bool):
        out += [value * 10, value / 10, -value, value + 0.001]
    return out


def field_mutations(f, value, short=False):
    """(label, new value) pairs for one field."""
    if f.type in ("number", "int", "money", "percent"):
        return [(f"{f.name}={v!r}", v) for v in number_variants(f, value, short)]
    if f.type == "select":
        return [(f"{f.name}={o[0]!r}", o[0]) for o in f.options or []] + [(f"{f.name}=''", "")]
    if f.type == "bool":
        return [(f"{f.name}=True", True), (f"{f.name}=False", False)]
    if f.type == "text":
        return [(f"{f.name}=''", ""), (f"{f.name}='X 1'", "X 1")]
    if f.type == "items":
        rows = value if isinstance(value, list) else []
        out = [(f"{f.name}=[]", []), (f"{f.name}=None", None)]
        if rows:
            out.append((f"{f.name}[:1]", rows[:1]))
            out.append((f"{f.name}[:2]", rows[:2]))
            out.append((f"{f.name}[:3]", rows[:3]))
            out.append((f"{f.name} reversed", list(reversed(rows))))
            out.append((f"{f.name}+[{{}}]", rows + [{}]))
            out.append((f"{f.name} doubled", (rows + rows)[: f.max_items]))
            for sub in f.fields or []:
                # The column removed from every row, then one row changed.
                out.append((f"{f.name} without {sub.name}", [{k: v for k, v in r.items() if k != sub.name} for r in rows]))
                for label, v in field_mutations(sub, rows[0].get(sub.name), short=True):
                    if sub.type == "items":
                        continue
                    changed = [dict(r) for r in rows]
                    changed[0][sub.name] = v
                    out.append((f"{f.name}[0].{label}", changed))
                    if len(rows) > 1 and v is None:
                        last = [dict(r) for r in rows]
                        last[-1][sub.name] = v
                        out.append((f"{f.name}[-1].{label}", last))
        return out
    return []


def raw_variants(data):
    """Comma decimals, ints and number strings: only meaningful without cleaning."""
    def walk(value, mode):
        if isinstance(value, dict):
            return {k: walk(v, mode) for k, v in value.items()}
        if isinstance(value, list):
            return [walk(v, mode) for v in value]
        if isinstance(value, float):
            if mode == "comma":
                return repr(value).replace(".", ",")
            if mode == "string":
                return f" {value!r} "
            if mode == "int" and value == int(value):
                return int(value)
        return value
    return [("comma decimals", walk(data, "comma")), ("number strings", walk(data, "string")),
            ("ints", walk(data, "int"))]


# Inputs of the Python unit tests that call the calculations directly (tests/test_calc_lab.py,
# tests/test_lab_ext.py), as raw cases.
CONCAVE = [{"pen": p, "load_1": d} for p, d in [(0.0, 0.0), (0.025, 2.0), (0.05, 10.0), (0.075, 22.0), (0.1, 32.0),
                                                 (0.15, 48.0), (0.2, 60.0), (0.3, 75.0)]]
UNIT_TEST_INPUTS = [
    ("moisture", {"specimens": [{"m_wet": 87.16, "m_dry": 65.09, "m_tare": 32.64, "volume": 35.41}], "gs": 2.65}),
    ("moisture", {"specimens": [{"m_wet": 100.27, "m_dry": 82.18, "m_tare": 34.15}, {}]}),
    ("moisture", {"specimens": [{"m_wet": 10.0}]}),
    ("moisture", {"specimens": [{"m_wet": 10.0, "m_dry": 5.0, "m_tare": 6.0}]}),
    ("moisture", {"specimens": []}),
    ("specific_gravity", {"determinations": [
        {"temp": 26.0, "m_ps": 52.854, "m_p": 42.612, "m_pw": 98.119, "m_pws": 104.465},
        {"temp": 26.0, "m_ps": 55.328, "m_p": 45.291, "m_pw": 102.692, "m_pws": 108.906}]}),
    ("specific_gravity", {"determinations": [{"pycnometer_no": "1", "temp": 25.0, "m_ps": 55.68, "m_p": 45.68, "m_pws": 109.3}],
                          "calibration": [{"pycnometer_no": "1", "temp": 25.0, "m_p": 45.68, "m_pw": 103.0}]}),
    ("specific_gravity", {"determinations": [{"m_ps": 60.0, "m_p": 40.0, "m_pw": 90.0, "m_pws": 102.0}]}),
    ("specific_gravity", {"determinations": [{"temp": 50.0, "m_ps": 60.0, "m_p": 40.0, "m_pw": 90.0, "m_pws": 102.0}]}),
    ("grain_size", {"m_dry_total": 1000.0, "sieves": [
        {"opening": 4.75, "retained": 20.0}, {"opening": 2.0, "retained": 180.0}, {"opening": 0.85, "retained": 300.0},
        {"opening": 0.425, "retained": 250.0}, {"opening": 0.25, "retained": 150.0}, {"opening": 0.15, "retained": 60.0},
        {"opening": 0.075, "retained": 30.0}]}),
    ("grain_size", {}),
    ("grain_size", {"m_dry_total": 10.0, "sieves": [{"opening": 4.75, "retained": 20.0}]}),
    ("atterberg", {"ll_trials": [{"blows": 25.0, "m_wet": 30.0, "m_dry": 25.0, "m_tare": 5.0}]}),
    ("atterberg", {"ll_trials": []}),
    ("cbr_lab", {"penetration": CONCAVE, "ring_factor": 3.38}),
    ("cbr_lab", {"penetration": CONCAVE, "ring_factor": 3.38, "specimens": [{"zero_corr": 0.0}]}),
    ("cbr_lab", {"ring_factor": 3.38}),
    ("cbr_lab", {"penetration": CONCAVE[:3], "ring_factor": 3.38}),
    ("cbr_lab", {"penetration": CONCAVE, "ring_factor": 0.0}),
    ("soundness", {"aggregate": "coarse", "fractions": [{"grading": g, "mass_before": b, "mass_after": a} for g, b, a in [
        (36.39, 1046.0, 1027.13), (18.12, 521.0, 481.09), (23.36, 671.5, 514.85), (11.58, 333.0, 193.96), (10.54, 303.0, 214.9)]]}),
    ("soundness", {"fractions": [{"grading": 50.0, "mass_before": 100.0, "mass_after": 90.0}, {"grading": 4.0},
                                 {"grading": 46.0, "mass_before": 100.0, "mass_after": 70.0}]}),
    ("soundness", {"fractions": [{"grading": 50.0, "mass_before": 100.0, "mass_after": 120.0}]}),
    ("chemistry", {"soil": [{"so4_pct": 0.05, "ph": 7.2}, {"so4_pct": 2.5, "ph": 5.0}], "water": [{"cl": 600, "so4": 100}]}),
    ("chemistry", {"water": [{"so4": 50, "ph": 7.8}], "seawater": True}),
    ("chemistry", {"soil": [{"ph": 7, "so4_pct": 0.02, "cl": 50, "resistivity": 5000}]}),
    ("chemistry", {}),
    ("chemistry", {"soil": [{"ph": 15}]}),
    ("chemistry", {"soil": [{"baso4": 0.1}]}),
    ("chemistry", {"loi": [{"m_dish": 20, "m_dry": 30, "m_ash": 31}]}),
    ("permeability_lab", {"method": "constant", "diameter": 10, "length": 15,
                          "constant_trials": [{"head": 60, "volume": 250, "time": 120, "temp": 25}]}),
    ("permeability_lab", {"method": "falling", "diameter": 10, "length": 12, "standpipe": 1.0,
                          "falling_trials": [{"h1": 100, "h2": 80, "time": 600, "temp": 20}] * 3}),
    ("permeability_lab", {"method": "falling", "diameter": 10, "length": 12, "standpipe": 1,
                          "falling_trials": [{"h1": 50, "h2": 80, "time": 60}]}),
    ("permeability_lab", {"method": "constant", "diameter": 10, "length": 12,
                          "constant_trials": [{"head": 10, "volume": 5, "time": 6, "temp": 50}]}),
    ("permeability_lab", {"method": "other", "diameter": 10, "length": 12}),
    ("point_load", {"specimens": [{"type": "diametral", "d": 50, "load": 5}]}),
    ("point_load", {"k_factor": 24, "specimens": [{"type": "axial", "d": 40, "w": 50, "load": 6}]}),
    ("point_load", {"specimens": [{"d": 50, "load": 5}, {"d": 50, "load": 50, "valid": "invalid"}]}),
    ("point_load", {"specimens": [{"type": "axial", "d": 40, "load": 6}]}),
    ("point_load", {"specimens": [{"d": 50, "load": 5, "valid": "invalid"}]}),
    ("point_load", {"specimens": [{"d": 10 + i, "load": 1 + i * 0.37} for i in range(12)]}),
    ("relative_density", {"rho_min_manual": 1.40, "rho_max_manual": 1.75, "gs": 2.65, "field": [{"rho_d": 1.60}]}),
    ("relative_density", {"rho_min_manual": 1.40, "rho_max_manual": 1.75, "field": [{"gamma_d": 1.60 * 9.81}]}),
    ("relative_density", {"rho_min_manual": 1.7, "rho_max_manual": 1.5}),
    ("relative_density", {"rho_min_manual": 1.4, "rho_max_manual": 1.75, "field": [{"rho_d": 1.35}]}),
    ("dispersivity", {"crumbs": [{"g_2min": 1, "g_1h": 1, "g_6h": 1}], "pinhole_class": "D1"}),
    ("dispersivity", {"finer_without": 20, "finer_with": 30}),
    ("dispersivity", {}),
    ("dispersivity", {"crumbs": [{"g_2min": 5}]}),
    ("dispersivity", {"pinhole_class": "X9"}),
]


def edge_inputs(examples):
    """Inputs aimed at the paths where Python raises its own errors (division by zero, math
    domain, float() of text, empty min()) or fails internally (overflow)."""
    def ex(key, **changes):
        data = copy.deepcopy(examples[key])
        data.update(changes)
        return data

    out = []
    # CU triaxial: consolidation volume change beyond 1.5 V0 makes the consolidated area negative.
    cu = ex("triaxial_cu", ring_factor=0.35)
    for dv_ in (60.0, 300.0, -50.0):
        data = copy.deepcopy(cu)
        data["specimens"][0]["dv_consolidation"] = dv_
        out.append(("triaxial_cu", f"dv_consolidation={dv_}", data))
    out.append(("triaxial_cu", "membrane", ex("triaxial_cu", ring_factor=0.35, membrane_e=1400.0, membrane_t=0.3)))
    out.append(("triaxial_cu", "max ratio, membrane", ex("triaxial_cu", ring_factor=0.35, failure="max_ratio",
                                                         membrane_e=1400.0, membrane_t=0.3)))
    out.append(("triaxial_cu", "kPa", ex("triaxial_cu", ring_factor=0.35, stress_unit="kpa")))
    # Consolidation: preconsolidation entered but no loading point above zero (min() of nothing).
    out.append(("consolidation", "no loading, manual pc", ex("consolidation", pc_manual=0.5, increments=[
        {"pressure": 0.0, "dial": 0.1}, {"pressure": -0.1, "dial": 0.2}])))
    # A step that squeezes the specimen to zero height (e = −1), then another load step.
    inc = ex("consolidation")["increments"]
    squeezed = [dict(r) for r in inc]
    squeezed[2]["dial"] = 19.81
    out.append(("consolidation", "zero height step", ex("consolidation", increments=squeezed)))
    # Time readings with repeated times (log-time slopes divide by zero) and without cv.
    no_cv = [dict(r, cv=None) for r in inc]
    out.append(("consolidation", "time readings, no cv", ex("consolidation", increments=no_cv)))
    out.append(("consolidation", "casagrande", ex("consolidation", increments=no_cv, cv_method="casagrande")))
    out.append(("consolidation", "last3", ex("consolidation", cc_points="last3", sigma_v0=0.3)))
    repeated = [{"pressure": 0.8, "t_min": t, "dial": 1.2 + 0.01 * i} for i, t in enumerate([0.1, 0.25, 0.25, 0.5, 1, 1, 2, 4, 8, 16])]
    out.append(("consolidation", "repeated times", ex("consolidation", increments=no_cv, time_readings=repeated,
                                                       cv_method="casagrande")))
    flat = [{"pressure": 0.8, "t_min": t, "dial": 1.2} for t in [0.1, 0.25, 0.5, 1, 2, 4, 8, 16]]
    out.append(("consolidation", "flat time curve", ex("consolidation", increments=no_cv, time_readings=flat)))
    with_t90 = [dict(r, cv=None, t90=12.5) for r in inc]
    out.append(("consolidation", "t90 entered", ex("consolidation", increments=with_t90, time_readings=[])))
    # Swell: the step before wetting at zero height.
    steps = [dict(r) for r in ex("swelling")["steps"]]
    steps[2]["dial"] = 20.1 + 5.0
    out.append(("swelling", "zero height before wetting", ex("swelling", steps=steps)))
    final = [dict(r) for r in ex("swelling")["steps"]]
    final[-1]["dial"] = 25.1
    out.append(("swelling", "zero final height", ex("swelling", steps=final)))
    # Grain size: a zero opening (log of zero) and text in the split sieve or design density.
    sieves = [dict(r) for r in ex("grain_size")["sieves"]] + [{"sieve": "pan", "opening": 0.0, "retained": 0.1}]
    out.append(("grain_size", "zero opening", ex("grain_size", sieves=sieves)))
    out.append(("grain_size", "split sieve as number", ex("grain_size", split_sieve=0.425)))
    out.append(("grain_size", "split sieve as text", ex("grain_size", split_sieve="two")))
    out.append(("grain_size", "152H template", ex("grain_size", hydrometer_type="152H", hydro_method="template", meniscus=None)))
    out.append(("cbr_lab", "design density as text", ex("cbr_lab", design_pct="most")))
    out.append(("cbr_lab", "design density as int", ex("cbr_lab", design_pct=90)))
    out.append(("cbr_lab", "unsoaked mm", ex("cbr_lab", soaked="unsoaked", pen_unit="mm")))
    out.append(("cbr_lab", "unknown ring unit", ex("cbr_lab", ring_unit="N")))
    # Overflow in Python (an internal error there): Rust must refuse the input as well.
    big = [dict(r) for r in ex("compaction")["points"]]
    big[0]["m_wet"] = 1e200
    out.append(("compaction", "huge water content", ex("compaction", points=big)))
    # Numbers given as other JSON types.
    out.append(("specific_gravity", "pycnometer numbers", ex("specific_gravity", determinations=[
        dict(r, pycnometer_no=1) for r in ex("specific_gravity")["determinations"]], calibration=[
        dict(r, pycnometer_no=1.0) for r in ex("specific_gravity")["calibration"]])))
    out.append(("moisture", "ring numbers", ex("moisture", specimens=[
        dict(r, ring_no=1.23456 + i) for i, r in enumerate(ex("moisture")["specimens"])])))
    out.append(("atterberg", "non-plastic as text", ex("atterberg", non_plastic="yes")))
    out.append(("atterberg", "non-plastic as zero", ex("atterberg", non_plastic=0)))
    out.append(("chemistry", "seawater as 1", ex("chemistry", seawater=1)))
    out.append(("chemistry", "specimen numbers", ex("chemistry", soil=[
        dict(r, specimen=7) for r in ex("chemistry").get("soil", [])], loi=[
        dict(r, dish=3.5) for r in ex("chemistry").get("loi", [])])))
    out.append(("point_load", "types", {"specimens": [{"type": "block", "d": 30, "w": 20, "load": 4, "specimen": 9},
                                                       {"type": "lump", "d": 120, "w": 100, "load": 9},
                                                       {"type": 3, "d": 50, "w": 50, "load": 2}]}))
    out.append(("dispersivity", "float grades", {"crumbs": [{"g_2min": 1.9, "g_1h": 2.5, "g_6h": 3.99, "specimen": 4}],
                                                 "pinhole_class": "ND1", "finer_without": 1e-9, "finer_with": 3.0}))
    out.append(("dispersivity", "pinhole rows only", {"pinhole": [{"head": 50, "volume": 0, "time": 0},
                                                                  {"head": 100, "volume": 3, "time": 60, "cloudiness": "dark"}]}))
    out.append(("slake_durability", "repeated cycles", ex("slake_durability", cycles=[
        {"cycle": 2.7, "m_after": 2700.0}, {"cycle": 1.0, "m_after": 2740.0}, {"cycle": 2.0, "m_after": 2690.0}])))
    out.append(("la_abrasion", "large grading", ex("la_abrasion", grading="1", revolutions=None)))
    out.append(("la_abrasion", "unknown grading", ex("la_abrasion", grading="Z")))
    out.append(("ucs", "repeated strains", ex("ucs", readings=[
        {"deformation": 0.5, "dial_undisturbed": 3.0, "dial_remolded": 1.0},
        {"deformation": 0.5, "dial_remolded": 2.0}, {"deformation": 1.0, "dial_undisturbed": 5.0},
        {"deformation": 1.5, "dial_remolded": 2.5}])))
    out.append(("direct_shear", "template kPa", ex("direct_shear", conversion="template", stress_unit="kpa")))
    out.append(("relative_density", "settlement without area", ex("relative_density", mold_area=None)))
    out.append(("permeability_lab", "falling, no standpipe", ex("permeability_lab", method="falling", standpipe=None)))
    return out


def main() -> None:
    rng = random.Random(20261202)
    fns = {key: fn for key, _code, _fields, fn, _std, _help in sheets_lab._SHEETS + sheets_lab_ext._SHEETS}
    lab_sheets = [s for s in sheets.all_sheets("lab") if s.key in fns]
    cases = []
    skipped = 0
    seen = set()

    def add(key, name, data, mode):
        nonlocal skipped
        fn = fns[key]
        if mode == "clean":
            cleaned = clean(key, data)
            if cleaned is None:
                skipped += 1
                return
            data = cleaned
        fingerprint = (key, mode, json.dumps(json_safe(data), sort_keys=True))
        if fingerprint in seen:
            return
        seen.add(fingerprint)
        case = {"name": f"{key}: {name} ({mode})", "fn": qualified(fn), "key": key, "data": copy.deepcopy(data),
                "expect": run(fn, data)}
        if "ok" in case["expect"]:
            # The registered calculation keeps only the lab values the result fields accept.
            case["bounded_lab"] = json_safe(sheets.get("lab", key).calc(copy.deepcopy(data)).get("lab"))
        cases.append(case)

    for sheet in lab_sheets:
        key = sheet.key
        base = copy.deepcopy(sheet.example)
        if key == "triaxial_cu":
            add(key, "example", base, "raw")
            base["ring_factor"] = 0.35  # the template gives no calibration for this ring
        add(key, "example", base, "raw")
        add(key, "example", base, "clean")
        add(key, "empty", {}, "raw")
        add(key, "empty", {}, "clean")
        for label, raw in raw_variants(base):
            add(key, label, raw, "raw")
            add(key, label, raw, "clean")
        mutations = []
        for f in sheet.fields:
            for label, value in field_mutations(f, base.get(f.name)):
                mutations.append((f.name, label, value))
        for name, label, value in mutations:
            data = copy.deepcopy(base)
            data[name] = value
            add(key, label, data, "clean")
        for i in range(RANDOM_CASES):
            data = copy.deepcopy(base)
            picked = rng.sample(mutations, k=min(len(mutations), rng.randint(2, 4)))
            for name, _label, value in picked:
                data[name] = copy.deepcopy(value)
            add(key, f"random {i}: " + ", ".join(p[1] for p in picked), data, "clean")
            if i % 4 == 0:
                add(key, f"random {i}", data, "raw")
    for key, data in UNIT_TEST_INPUTS:
        add(key, "unit test input", data, "raw")
    for key, name, data in edge_inputs({s.key: s.example for s in lab_sheets}):
        add(key, name, data, "raw")
        add(key, name, data, "clean")

    with open(EXAMPLES_OUT, "w", encoding="utf-8") as fh:
        json.dump({s.key: s.example for s in lab_sheets}, fh, ensure_ascii=False, indent=1)
        fh.write("\n")
    fixture = {
        "lab_results": {k: [field_spec(f) for f in v] for k, v in sheets_lab.LAB_RESULTS.items()},
        "cases": cases,
    }
    os.makedirs(os.path.dirname(OUT), exist_ok=True)
    with open(OUT, "w", encoding="utf-8") as fh:
        json.dump(fixture, fh, ensure_ascii=False, separators=(",", ":"), allow_nan=False)
        fh.write("\n")
    kinds = {k: sum(1 for c in cases if k in c["expect"]) for k in ("ok", "error", "crash")}
    print(f"{len(cases)} cases ({kinds}); {skipped} refused by the field rules; written to {os.path.relpath(OUT, ROOT)}")


if __name__ == "__main__":
    main()
