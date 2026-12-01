"""Differential test of the Rust calculation ports against the Python modules.

Runs every worksheet example of the field and QC sheets (raw and as the API cleans it), the
inputs of the Python unit tests, and edge variants of all of them (empty, zeros, negatives,
numbers as text with a decimal comma, missing and extra rows, missing keys, ...) through the
Python functions of calc_field.py, calc_qc.py, cpt_calc.py, geo.py and seismic.py, and writes
the inputs with the Python results to server/tests/fixtures/calc_cases.json. The Rust test
server/tests/calc_fixtures.rs runs the same inputs through the Rust functions and compares the
JSON exactly (numbers to 1e-9 relative, ints and floats kept apart).

    python3 server/tools/diff_calc.py                    # write the fixture and run the Rust test
    python3 server/tools/diff_calc.py --no-run           # only write the fixture
    python3 server/tools/diff_calc.py --full /tmp/all.json   # also check every edge variant

The committed fixture holds the examples, the unit-test inputs and every edge variant that
ends in an error message (about 1 MB); `--full` writes all variants, results included, to the
given file and runs the Rust test on it too (CALC_FIXTURES).

Python errors are kept as {"error": text} (what sheets.calculate shows the user). Exceptions
that Python does not turn into a message (they gave a 500) are kept as {"crash": type}; the
Rust port must refuse those inputs with an error too.
"""
from __future__ import annotations

import argparse
import copy
import json
import math
import os
import subprocess
import sys
from typing import Any, Callable, Dict, Iterator, List, Tuple

ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))
sys.path.insert(0, ROOT)

from backend.app import calc_field as cf  # noqa: E402
from backend.app import calc_qc as cq  # noqa: E402
from backend.app import cpt_calc, geo, records, seismic, sheets  # noqa: E402
from backend.app.calcbase import CalcError  # noqa: E402
from backend.app.entities import ENTITIES  # noqa: E402

FIXTURE = os.path.join(ROOT, "server", "tests", "fixtures", "calc_cases.json")


def json_safe(value: Any) -> Any:
    """main._json_safe: non-finite floats as text, tuples as lists."""
    if isinstance(value, float) and not math.isfinite(value):
        return str(value)
    if isinstance(value, dict):
        return {k: json_safe(v) for k, v in value.items()}
    if isinstance(value, (list, tuple)):
        return [json_safe(v) for v in value]
    return value


def run(fn: Callable[[Any], Any], inp: Any) -> Dict[str, Any]:
    try:
        out = fn(inp)
    except CalcError as exc:
        return {"error": str(exc)}
    except (ValueError, ZeroDivisionError) as exc:
        return {"error": str(exc) or "The data cannot be calculated"}
    except Exception as exc:  # noqa: BLE001 - a 500 in the Python server
        return {"crash": type(exc).__name__}
    return {"ok": json_safe(out)}


# --------------------------------------------------------------------------- functions

def _sheet_calcs() -> Dict[str, Callable[[Dict[str, Any]], Any]]:
    out = {}
    for s in sheets.all_sheets("field"):
        if s.calc is not None and s.calc.__module__.split(".")[-1] in ("calc_field", "calc_qc"):
            out[f"{s.calc.__module__.split('.')[-1]}.{s.calc.__name__}"] = s.calc
    return out


SHEET_CALCS = _sheet_calcs()


def _design(inp: Dict[str, Any]) -> Any:
    return seismic.design(inp["site"], inp["pga"], inp["ss"], inp["s1"], inp.get("tl", 20.0))


def _kml(inp: Dict[str, Any]) -> Any:
    return {"value": geo.kml(inp["name"], [tuple(p) for p in inp["points"]])}


FUNCS: Dict[str, Callable[[Any], Any]] = {
    **SHEET_CALCS,
    "cpt_calc.interpret": cpt_calc.interpret,
    "calc_field.spt_correction": lambda i: cf.spt_correction(i["header"], i["rows"]),
    "calc_field.parse_angle": lambda i: {"value": cf.parse_angle(i.get("text"), i["positive"], i["negative"])},
    "calc_field.shape_factor": lambda i: {"value": cf.shape_factor(i["condition"], i.get("length"), i["diameter"])},
    "calc_field.cb_factor": lambda i: {"value": cf._cb(i.get("diameter"))},
    "calc_field.cr_factor": lambda i: {"value": cf._cr(i["rod"])},
    "calc_qc.cbr_from_dpi": lambda i: {"value": cq.cbr_from_dpi(i["dpi"], i["method"])},
    "calc_qc.speedy_to_dry_basis": lambda i: {"value": cq.speedy_to_dry_basis(i["reading"])},
    "geo.utm_zone": lambda i: {"value": geo.utm_zone(i["lat"], i["lon"])},
    "geo.to_utm": lambda i: geo.to_utm(i["lat"], i["lon"], i.get("zone")),
    "geo.from_utm": lambda i: geo.from_utm(i["easting"], i["northing"], i["zone"], i.get("hemisphere", "S")),
    "geo.dms": lambda i: {"value": geo.dms(i["value"], i["positive"], i["negative"])},
    "geo.describe": lambda i: {"value": geo.describe(i.get("lat"), i.get("lon"))},
    "geo.kml": _kml,
    "seismic.classify": lambda i: {"value": seismic.classify(i.get("vs"), i.get("n"), i.get("su"))},
    "seismic.design": _design,
    # the callers pass floats (the Rust functions take f64)
    "seismic.average_over_30m": lambda i: {"value": list(seismic.average_over_30m([tuple(map(float, x)) for x in i["layers"]]))},
    "seismic.spt_layers": lambda i: {"value": seismic.spt_layers([tuple(map(float, x)) for x in i["spt"]])},
    "seismic.site_class_analysis": lambda i: seismic.site_class_analysis(i["inputs"], [tuple(map(float, p)) for p in i.get("spt", [])]),
}


# --------------------------------------------------------------------------- inputs

def clean(key: str, data: Dict[str, Any]) -> Dict[str, Any]:
    field = ENTITIES["field_activities"].field("data")
    return records._clean_value(field, data, "Worksheet", {"method": key}, lambda *_: True)


SQUARE = [{"station": "B", "angle_d": 270, "distance": 100}, {"station": "P1", "angle_d": 270, "distance": 100},
          {"station": "P2", "angle_d": 270, "distance": 100}, {"station": "P3", "angle_d": 270, "distance": 100},
          {"station": "B", "angle_d": 0}]
LOOP = {"traverse_type": "closed", "start_ref_e": 1000, "start_ref_n": 800, "start_e": 1000, "start_n": 1000}
LEVELS = [{"point": "BM1", "bs": 1.5}, {"point": "CP1", "fs": 1.2, "bs": 1.8, "distance": 100},
          {"point": "A", "is_reading": 2.0, "distance": 50}, {"point": "CP2", "fs": 1.6, "bs": 1.3, "distance": 50},
          {"point": "BM1", "fs": 1.805, "distance": 200}]


def _downhole_rows(x: float = 2.0) -> List[Dict[str, Any]]:
    rows, t, prev = [], 0.0, 0.0
    for z in range(1, 11):
        slant = math.hypot(z, x)
        t += (slant - prev) / (150 if z <= 5 else 300)
        prev = slant
        rows.append({"depth": z, "ts": t * 1000, "tp": t * 1000 / 2.5})
    return rows


def _thermal_rows() -> List[Dict[str, Any]]:
    q, lam = 10.0, 1.5
    s = q / (4 * math.pi * lam)
    rows = [{"time": t, "temperature": 25 + s * math.log(t)} for t in range(1, 61)]
    rows += [{"time": t, "temperature": 25 + s * math.log(t / (t - 60)), "phase": "cooling"} for t in range(61, 121)]
    return rows


def _head_rows(rising: bool) -> List[Dict[str, Any]]:
    f = 2 * math.pi * 1.0 / math.asinh(1.0 / 0.1)
    area = math.pi * 0.05 ** 2 / 4
    eq = 0.5 + 3.0
    sign = 1 if rising else -1
    return [{"time_min": t, "depth_to_water": eq + sign * 2.0 * math.exp(-1e-5 * f / area * t * 60)} for t in (0, 1, 2, 5, 10, 20)]


PERM_GEO = {"test_top": 5, "test_length": 1, "hole_diameter": 100, "casing_diameter": 50, "stick_up": 0.5, "gwl": 3}


def _lugeon(flows: List[float]) -> Dict[str, Any]:
    stages = [{"stage": s, "pressure": p, "flow_lpm": q} for s, p, q in zip("ABCBA", (2, 4, 6, 4, 2), flows)]
    return {"test_top": 10, "test_bottom": 15, "gauge_height": 1, "gwl": 5, "stages": stages}


FVST_PROC = {"vane_size": "2.5", "torque_arm": "12", "calib_a": 1.64259166666667, "calib_b": 3.44622222222222,
             "readings": [{"rotation": 5 * (i + 1), "dial_uc": u, "dial_rc": r} for i, (u, r) in enumerate(zip(
                 [26, 28, 34, 29, 27.5, 25, 24, 23, 23, 23, 23.5, 22, 22, 21.5, 21],
                 [12, 14, 16, 20, 17, 17, 16.5, 16.5, 15, 14, 13, 11, 10.5, 10.5, 10]))]}


def _all_yes() -> Dict[str, Any]:
    return {key: "yes" for key, _, _, _ in cq.CHECK_ITEMS}


JSA = [{"step": "Drilling", "hazard": "Rotating rods", "risk": "high", "control": "Guards"}]
SAND = {"calibration": [{"mass": 3962, "volume": 2830}], "cone_mass": 1600, "mdd": 1.85, "omc": 14, "spec_min": 95,
        "moisture_tolerance": 2,
        "points": [{"point": "A", "mass_before": 6000, "mass_after": 2400, "wet_soil": 2850, "w_tin": 20, "w_wet": 132, "w_dry": 120},
                   {"point": "B", "mass_before": 6000, "mass_after": 2400, "wet_soil": 2850, "w": 17},
                   {"point": "C", "mass_before": 6000, "mass_after": 2400, "wet_soil": 2850, "speedy": 20}]}
DCP_READINGS = [{"blows": 0, "reading": 100}, {"blows": 5, "reading": 150}, {"blows": 5, "reading": 190}, {"blows": 10, "reading": 240}]


def _cpt(**extra: Any) -> Dict[str, Any]:
    readings = [{"depth": round(0.2 * i, 2), "qc": 5 + i * 0.5 if i < 40 else 120, "fs": 0.3 if i < 40 else 1.0} for i in range(1, 60)]
    return {"readings": readings, "gw_depth": 1.0, "qc_unit": "kgcm2", **extra}


def _cptu() -> Dict[str, Any]:
    readings = [{"depth": round(0.25 * i, 2), "qc": 0.4 + 0.05 * i if i < 30 else 8.0 + 0.1 * i, "fs": 15 + i if i < 30 else 40,
                 "u2": 30 + 10 * i if i < 30 else 50} for i in range(1, 50)]
    return {"readings": readings, "gw_depth": 2.0, "qc_unit": "mpa_kpa", "area_ratio": 0.75, "unit_weight": 17.5, "nkt": 14}


DISSIPATION = [{"time": t, "u2": 70 + 300 * math.exp(-t / 120)} for t in (1, 5, 10, 30, 60, 120, 300, 600, 1200)]


def worksheet_bases() -> List[Tuple[str, str, Dict[str, Any]]]:
    """(name, function, input) of the worksheet calculations: examples and unit-test inputs."""
    out: List[Tuple[str, str, Dict[str, Any]]] = []
    for s in sheets.all_sheets("field"):
        name = f"{s.calc.__module__.split('.')[-1]}.{s.calc.__name__}" if s.calc else ""
        if name in SHEET_CALCS and s.example:
            out.append((f"example {s.key}", name, copy.deepcopy(s.example)))
            out.append((f"example {s.key} cleaned", name, clean(s.key, copy.deepcopy(s.example))))
    F, Q = "calc_field.", "calc_qc."
    add = lambda n, f, i: out.append((n, f, i))  # noqa: E731
    add("coordinates converter", F + "coordinates", {"zone": 48, "hemisphere": "S", "points": [
        {"point": "BH-01", "easting": 716358.179, "northing": 9322876.989},
        {"point": "LL", "latitude": -6.122348019, "longitude": 106.9550619}]})
    add("coordinates seven-digit easting", F + "coordinates", {"zone": 48, "points": [{"point": "X", "easting": 7162417.326, "northing": 9322876.0}]})
    add("coordinates no zone", F + "coordinates", {"points": [{"point": "X", "easting": 716358.0, "northing": 9322876.0}]})
    add("coordinates two zones", F + "coordinates", {"points": [{"point": "A", "latitude": -6.2, "longitude": 106.8, "planned_depth": 30},
                                                               {"point": "B", "latitude": -7.25, "longitude": 112.75, "planned_depth": 20.5},
                                                               {"point": "C", "latitude": 3.5, "longitude": 98.6, "elevation": 12.3456}]})
    add("daily report progress", F + "daily_report", {"drilling": [
        {"borehole": "DB-1", "plan_depth": 50, "prev_depth": 43, "today_depth": 7.45, "prev_spt": 21, "today_spt": 4},
        {"borehole": "DB-2", "plan_depth": 50, "prev_depth": 44.45, "today_depth": 5.67, "prev_spt": 22, "today_spt": 3}]})
    add("daily report old record", F + "daily_report", {"report_no": 3, "weather_morning": "clear", "weather_day": "drizzle",
                                                         "weather_afternoon": "heavy_rain",
                                                         "drilling": [{"borehole": "BH-1", "plan_depth": 30, "prev_depth": 10, "today_depth": 5}]})
    add("daily report delays", F + "daily_report", {
        "weather_morning": "storm", "ground": "muddy", "access": "difficult", "rainfall": 35, "fit_for_work": "no",
        "manpower": [{"role": "Driller", "qty": 2}, {"role": "Helper", "qty": 4}], "crew_count": 7,
        "delays": [{"cause": "weather", "hours": 3}, {"cause": "breakdown", "hours": 1.5}, {"cause": "weather", "hours": 0.5}],
        "materials": [{"material": "Bentonite", "qty": 2, "unit": "sack"}]})
    add("daily report partly fit", F + "daily_report", {"fit_for_work": "partly", "delays": [{"cause": "moving", "hours": 30}]})
    hse = {"manhours": [{"position": "Driller", "nw_manpower": 4, "nw_hours": 10, "ot_manpower": 2, "ot_hours": 2}],
           "previous_manhours": 99956,
           "lagging": [{"item": "lwdc", "today": 0, "previous": 1}, {"item": "mtc", "today": 1, "previous": 0},
                       {"item": "near_miss", "today": 3, "previous": 4}]}
    add("hse rates", F + "hse_report", hse)
    add("hse template basis", F + "hse_report", dict(hse, trir_basis="template"))
    add("hse rate base", F + "hse_report", dict(hse, rate_base="1000000"))
    add("hse zero hours", F + "hse_report", {"lagging": [{"item": "fatality", "today": 1}], "manhours": [{"position": "x", "nw_manpower": 0, "nw_hours": 8}]})
    add("hse monthly", F + "hse_report", {"monthly": [{"month": "2026-09", "manhours": 1200.5}, {"month": "2026-10", "manhours": 840}],
                                          "leading": [{"item": "Toolbox talks", "today": 1, "previous": 20}]})
    add("gps point dms text", F + "gps_point", {"latitude": "6 8 2.74947 LS", "longitude": "106 53 36.9736 BT"})
    add("gps point only height", F + "gps_point", {"ellipsoid_height": 12.5})
    add("gps point latitude and height", F + "gps_point", {"latitude": "6 8 2.7 LS", "ellipsoid_height": 22.9})
    add("gps point longitude and height", F + "gps_point", {"longitude": 106.8, "ellipsoid_height": 22.9})
    add("gps logsheet bad time", F + "gps_logsheet", {"start_date": "2025-10-20", "start_time": "25:00"})
    add("gps logsheet week date", F + "gps_logsheet", {"start_date": "2025-W43-1", "start_time": "08.30.15", "end_time": "17:45",
                                                         "utc_offset": 5.5, "antenna_height_before": 1.5, "antenna_height_after": 1.504})
    add("gps logsheet over midnight", F + "gps_logsheet", {"start_date": "2025-01-01", "start_time": "03:00", "end_date": "2025-01-02",
                                                             "end_time": "02:00", "utc_offset": 7})
    add("gps logsheet bad date", F + "gps_logsheet", {"start_date": "2025-02-30", "start_time": "03:00"})
    add("gps logsheet bad second", F + "gps_logsheet", {"start_date": "2025-02-03", "start_time": "03:00:75"})
    add("topographic", F + "topographic", {"points": [{"point": "1", "easting": 100, "northing": 200, "elevation": 10.5, "code": "TREE"},
                                                      {"point": "2", "easting": 150, "northing": 260, "elevation": 12.25, "code": "ROAD"},
                                                      {"point": "3", "easting": 120, "northing": 230, "elevation": 9.75, "code": "ROAD"}]})
    add("topographic many codes", F + "topographic", {"points": [
        {"point": str(i % 13), "easting": 500 + i * 3.5, "northing": 900 - i * 1.25, "code": "C" + str(i % 9)} for i in range(40)]})
    add("traverse square", F + "traverse", dict(LOOP, stations=SQUARE))
    st = [dict(s) for s in SQUARE]
    st[1]["angle_s"] = 10
    add("traverse angle error", F + "traverse", dict(LOOP, stations=st))
    st = [dict(s) for s in SQUARE]
    st[2]["distance"] = 100.02
    add("traverse long leg", F + "traverse", dict(LOOP, stations=st))
    add("traverse left", F + "traverse", dict(LOOP, angle_direction="left",
                                               stations=[dict(s, angle_d=90 if s["angle_d"] == 270 else 0) for s in SQUARE]))
    add("traverse link", F + "traverse", {"start_ref_e": 0, "start_ref_n": -100, "start_e": 0, "start_n": 0, "end_e": 0, "end_n": 200,
                                          "end_ref_e": 0, "end_ref_n": 300,
                                          "stations": [{"station": "B", "angle_d": 180, "distance": 100},
                                                       {"station": "P", "angle_d": 180, "distance": 100.01},
                                                       {"station": "C", "angle_d": 179, "angle_m": 59, "angle_s": 50}]})
    add("traverse missing start", F + "traverse", {"start_e": 0, "start_n": 0, "stations": SQUARE})
    add("traverse one angle", F + "traverse", dict(LOOP, stations=[{"station": "A", "angle_d": 90}]))
    add("levelling loop", F + "levelling", {"start_elevation": 100.0, "closure": "loop", "readings": LEVELS})
    add("levelling no distances", F + "levelling", {"start_elevation": 100.0,
                                                    "readings": [{k: v for k, v in r.items() if k != "distance"} for r in LEVELS]})
    add("levelling link", F + "levelling", {"start_elevation": 100.0, "end_elevation": 100.010, "closure": "link", "readings": LEVELS,
                                            "allowable_factor": 12})
    add("levelling open", F + "levelling", {"start_elevation": 100.0, "closure": "open", "readings": LEVELS})
    add("levelling no backsight", F + "levelling", {"start_elevation": 100.0, "readings": [{"point": "A", "fs": 1.0}, {"point": "B", "fs": 1.2}]})
    add("levelling preview", F + "levelling", {"start_elevation": 10, "readings": [{"point": "BM", "bs": 1.0}, {"point": "BM", "fs": 1.002, "distance": 100}]})
    add("levelling falls only", F + "levelling", {"start_elevation": 5, "readings": [{"point": "BM", "bs": 1.0}, {"point": "X", "fs": 1.4}]})
    add("benchmark ids missing", F + "benchmark", {"benchmarks": [{"easting": 100, "northing": 200, "elevation": 5},
                                                                  {"bm_id": "B", "easting": 100, "northing": 200},
                                                                  {"easting": 350.5, "northing": 120.25, "elevation": 7.125}]})
    spt = sheets.get("field", "spt_corrected").example
    add("spt template options", F + "spt_corrected", dict(copy.deepcopy(spt), gamma_w=10, cn_method="template"))
    add("spt borehole rows", F + "spt_correction", {"header": {"energy_ratio": 60, "stick_up": 0},
                                                    "rows": [{"depth": 2, "n": 10, "uscs": "SM"},
                                                             {"depth": 4, "n": 50, "penetration_mm": 150, "uscs": "CL"}]})
    add("spt no stick-up", F + "spt_correction", {"header": {"energy_ratio": 60}, "rows": [{"depth": 2, "n": 10, "uscs": "SM"}]})
    add("spt empty", F + "spt_correction", {"header": {}, "rows": []})
    add("spt analysis rows", F + "spt_correction", {
        "header": {"energy_ratio": 72.0, "borehole_diameter": 100.0, "sampler": "no_liner", "stick_up": 1.5, "groundwater": 2.5},
        "rows": [{"depth": 3.0, "n": 7, "penetration_mm": None, "uscs": "CH", "unit_weight": 16.5},
                 {"depth": 10.0, "n": 22, "penetration_mm": None, "uscs": "SP", "unit_weight": None},
                 {"depth": 27.0, "n": 50, "penetration_mm": 100, "uscs": "GW", "unit_weight": 19.0},
                 {"depth": 33.0, "n": 60, "penetration_mm": "120", "soil": "sand"}]})
    add("spt high stress", F + "spt_correction", {"header": {"energy_ratio": 55, "borehole_diameter": 60, "groundwater": 40},
                                                  "rows": [{"depth": d, "n": 30 + d, "soil": "sand", "unit_weight": 20} for d in (5, 12, 18, 25, 31)]})
    fv = sheets.get("field", "fvst").example
    for shift in (2, 3, 4):
        rows = [dict(r, dial_uc=r["dial_uc"] - shift, dial_rc=r["dial_rc"] - shift) for r in fv["readings"]]
        add(f"fvst shifted {shift}", F + "fvst", dict(copy.deepcopy(fv), readings=rows, plasticity_index=40))
    add("fvst process sheet", F + "fvst", FVST_PROC)
    add("fvst custom vane", F + "fvst", dict(FVST_PROC, vane_size="custom", vane_diameter_mm=63.5, vane_height_mm=127))
    add("fvst sensitive", F + "fvst", {"calib_a": 2, "vane_size": "2", "plasticity_index": 25,
                                       "readings": [{"dial_uc": 40, "dial_rc": 3, "dial_shaft": 1}, {"dial_uc": 52, "dial_rc": 4}]})
    pc = copy.deepcopy(sheets.get("field", "perm_constant").example)
    pc.pop("head", None)
    add("perm constant computed head", F + "perm_constant", pc)
    add("perm falling", F + "perm_falling", dict(PERM_GEO, readings=_head_rows(False)))
    add("perm rising", F + "perm_rising", dict(PERM_GEO, readings=_head_rows(True)))
    add("perm falling one reading", F + "perm_falling", dict(PERM_GEO, readings=[{"time_min": 0, "depth_to_water": 1}]))
    add("perm rising casing end", F + "perm_rising", dict(PERM_GEO, condition="casing_end_boundary", gwl=None, readings=_head_rows(True)))
    add("perm falling boundary", F + "perm_falling", dict(PERM_GEO, condition="section_boundary", readings=_head_rows(False)))
    for label, flows in (("laminar", [10.6, 20.9, 31.2, 20.9, 10.6]), ("dilation", [10, 20, 60, 20, 10]),
                         ("turbulent", [30, 40, 45, 40, 30]), ("wash-out", [5, 15, 30, 30, 25]),
                         ("void filling", [25, 30, 30, 15, 5]), ("not clear", [10, 30, 12, 31, 11]), ("zero", [0, 0, 0, 0, 0])):
        add(f"lugeon {label}", F + "lugeon", _lugeon(flows))
    add("lugeon volume kgcm2", F + "lugeon", {"test_top": 0, "test_bottom": 5, "pressure_unit": "kgcm2", "stages": [
        {"pressure": 1, "volume_l": 100, "duration_min": 10}, {"pressure": 2, "volume_l": 200}, {"pressure": 1, "volume_l": 100}]})
    add("lugeon no stages", F + "lugeon", {"test_top": 5, "test_bottom": 5, "stages": []})
    add("lugeon friction loss", F + "lugeon", {"test_top": 20, "test_bottom": 25, "pressure_unit": "mpa", "stages": [
        {"pressure": 0.1, "flow_lpm": 5, "friction_loss": 0.01}, {"pressure": 0.2, "flow_lpm": 9}, {"pressure": 0.1, "flow_lpm": 4.5}]})
    cbr = sheets.get("field", "cbr_field").example
    add("cbr average rule", F + "cbr_field", dict(copy.deepcopy(cbr), report_rule="average"))
    add("cbr zero correction", F + "cbr_field", dict(copy.deepcopy(cbr), zero_a=0.025))
    add("cbr no dials", F + "cbr_field", {"ring_factor": 9.4, "readings": [{"penetration": 0.1}, {"penetration": 0.2}, {"penetration": 0.3}]})
    plt = sheets.get("field", "plt").example
    add("plt auto yield", F + "plt", {k: v for k, v in copy.deepcopy(plt).items() if k != "yield_pressure"})
    add("plt square sand", F + "plt", dict({k: v for k, v in copy.deepcopy(plt).items() if k != "yield_pressure"}, plate_shape="square", soil="sand"))
    add("resistivity 1d wenner", F + "resistivity_1d", {"array": "wenner", "readings": [{"a": 10, "v1": 100, "i1": 200}]})
    add("resistivity 1d schlumberger", F + "resistivity_1d", {"readings": [{"ab2": 10, "mn2": 1, "v1": 100, "i1": 100, "v2": 110, "i2": 100}]})
    add("resistivity 1d repeat", F + "resistivity_1d", {"repeat_limit": 5, "readings": [
        {"ab2": 10, "mn2": 1, "v1": 100, "i1": 100, "v2": 110, "i2": 100},
        {"ab2": 3, "mn2": 1, "v1": 300, "i1": 100}, {"ab2": 20, "mn2": 2, "v2": 50, "i2": 90}, {"ab2": 30, "mn2": 2, "v1": 5}]})
    add("resistivity 1d bad spacing", F + "resistivity_1d", {"readings": [{"ab2": 1, "mn2": 2, "v1": 1, "i1": 1}]})
    add("resistivity 1d wenner from ab2", F + "resistivity_1d", {"array": "wenner", "readings": [{"ab2": 15, "v1": 12, "i1": 30},
                                                                                                {"ab2": 30, "v1": 5, "i1": 31, "v2": 5.5, "i2": 31}]})
    for array in ("wenner", "dipole_dipole", "wenner_schlumberger", "pole_dipole"):
        add(f"resistivity 2d {array}", F + "resistivity_2d", {"array": array, "spacing": 5, "readings": [
            {"n": 2, "v": 10, "i": 100}, {"n": 2, "v": 12, "i": 100}, {"n": 1, "v": 30, "i": 100}, {"n": 9, "v": 2, "i": 100},
            {"n": 10, "v": 1.5, "i": 100, "x": 20}, {"n": 3, "v": -1, "i": 50}]})
    add("resistivity 2d single", F + "resistivity_2d", {"array": "wenner", "spacing": 5, "line_start": 0, "readings": [{"n": 1, "v": 10, "i": 100}]})
    add("resistivity 2d bad array", F + "resistivity_2d", {"array": "gradient", "spacing": 5, "readings": [{"n": 1, "v": 10, "i": 100}]})
    add("resistivity 2d level zero", F + "resistivity_2d", {"spacing": 5, "readings": [{"n": 0.5, "v": 10, "i": 100}]})
    add("downhole", F + "downhole", {"source_offset": 2.0, "unit_weight": 18, "readings": _downhole_rows()})
    add("downhole no offset", F + "downhole", {"readings": _downhole_rows()})
    add("downhole default gamma", F + "downhole", {"source_offset": 1.0, "source_elevation": 0.5, "readings": _downhole_rows(1.0)[:6]
                                                   + [{"depth": 7, "ts": 1.0}, {"depth": 8, "tp": 30}]})
    xrows = [{"depth": d, "tp1": 2.0, "ts1": 10.0, "tp2": 4.0, "ts2": 20.0} for d in (2, 4, 6)]
    add("crosshole", F + "crosshole", {"spacing_r1": 3, "spacing_r2": 6, "unit_weight": 19, "readings": xrows})
    add("crosshole direct only", F + "crosshole", {"spacing_r1": 3, "readings": [{"depth": d, "tp1": 2.0 + d / 10, "ts1": 9.0 + d / 5, "l1": 3.1} for d in (1.5, 3, 4.5, 40)]})
    add("crosshole nothing", F + "crosshole", {"readings": [{"depth": 1}]})
    rows = _thermal_rows()
    add("thermal", F + "thermal_resistivity", {"heat_input": 10.0, "readings": rows})
    add("thermal from power", F + "thermal_resistivity", {"current": 0.5, "voltage": 4, "probe_length": 100, "readings": rows[:60]})
    add("thermal no heat", F + "thermal_resistivity", {"readings": rows})
    add("thermal window", F + "thermal_resistivity", {"heat_input": 12, "fit_start": 5, "fit_end": 50, "heating_time": 60, "readings": rows})
    add("sand cone hand", Q + "sand_cone", SAND)
    add("sand cone cone too big", Q + "sand_cone", dict(SAND, cone_mass=3700))
    add("sand cone bad point", Q + "sand_cone", dict(SAND, points=SAND["points"] + [
        {"point": "D", "mass_before": 6000, "mass_after": 4500, "wet_soil": 100, "w": 9}]))
    add("sand cone oven invalid", Q + "sand_cone", dict(SAND, points=[
        {"point": "E", "mass_before": 6000, "mass_after": 2400, "wet_soil": 2850, "w_tin": 20, "w_wet": 100, "w_dry": 120}]))
    add("sand cone no calibration", Q + "sand_cone", dict(SAND, calibration=[], cone_mass=1600))
    add("sand cone trials small hole", Q + "sand_cone", {"sand_density": 1.4, "cone_trials": [{"before": 6500, "after": 4905}, {"before": 6480, "after": 4875}],
                                                         "max_particle": "25", "points": [{"point": "P", "mass_before": 6000, "mass_after": 2400, "wet_soil": 2850, "w": 10}]})
    add("sand cone zav", Q + "sand_cone", dict(SAND, gs=2.7, proctor_ref="Modified"))
    add("sand cone w minus 100", Q + "sand_cone", dict(SAND, points=[{"point": "Z", "mass_before": 6000, "mass_after": 2400, "wet_soil": 2850, "w": -100}]))
    add("dcp layers", Q + "dcp", {"readings": DCP_READINGS, "layers": [{"top": 0, "bottom": 90, "description": "L1"}, {"top": 90, "bottom": 140}]})
    add("dcp heavy hammer", Q + "dcp", {"readings": DCP_READINGS, "hammer": "4.6"})
    add("dcp cumulative", Q + "dcp", {"blows_mode": "cumulative", "zero_reading": 100, "start_depth": 50,
                                      "readings": [{"blows": 5, "reading": 150}, {"blows": 10, "reading": 190}]})
    add("dcp decreasing", Q + "dcp", {"readings": [{"blows": 0, "reading": 100}, {"blows": 5, "reading": 90}]})
    for method in ("cl", "ch", "binamarga"):
        add(f"dcp {method}", Q + "dcp", {"readings": DCP_READINGS, "correlation": method,
                                         "layers": [{"top": 0, "bottom": 50}, {"top": 50, "bottom": 400}, {"top": 30, "bottom": 30.5}]})
    add("dcp refusal", Q + "dcp", {"readings": [{"blows": 0, "reading": 10}, {"blows": 10, "reading": 15}, {"blows": 20, "reading": 15},
                                                {"blows": 5, "reading": 60}]})
    add("checklist fit", Q + "predrill_checklist", {**_all_yes(), "jsa": JSA})
    add("checklist actions", Q + "predrill_checklist", {**_all_yes(), "housekeeping": "no", "jsa": JSA})
    add("checklist stop", Q + "predrill_checklist", {**_all_yes(), "utility_scan": "no", "jsa": JSA})
    unanswered = _all_yes()
    unanswered.pop("ppe")
    add("checklist unanswered", Q + "predrill_checklist", {**unanswered, "jsa": JSA})
    add("checklist high risk open", Q + "predrill_checklist", {**_all_yes(), "jsa": [{"step": "Drilling", "risk": "high"}]})
    add("checklist other critical", Q + "predrill_checklist", {**_all_yes(), "jsa": JSA,
                                                               "other_checks": [{"item": "Gas test in the pit", "answer": "no", "critical": True},
                                                                                {"item": "Light", "answer": "", "critical": "yes"},
                                                                                {"item": "Fence", "answer": "maybe"}]})
    for soil in ("B", "C", "rock", "A", ""):
        add(f"checklist excavation {soil or 'no soil'}", Q + "predrill_checklist", {**_all_yes(), "jsa": JSA, "excavation_depth": 2.0, "soil_type": soil})
    add("checklist deep excavation", Q + "predrill_checklist", {**_all_yes(), "excavation_depth": 7.5, "soil_type": "C"})
    add("checklist shallow excavation", Q + "predrill_checklist", {"ppe": "na", "excavation_depth": 1.0})
    add("checklist empty", Q + "predrill_checklist", {})
    add("cpt soft to sand", "cpt_calc.interpret", _cpt())
    add("cpt dissipation", "cpt_calc.interpret", _cpt(dissipation_depth=8.0, dissipation=DISSIPATION))
    add("cpt dissipation no depth", "cpt_calc.interpret", _cpt(dissipation=DISSIPATION))
    add("cpt dissipation not reached", "cpt_calc.interpret", _cpt(dissipation_depth=8.0, dissipation=DISSIPATION[:4]))
    add("cpt one reading", "cpt_calc.interpret", {"readings": [{"depth": 1, "qc": 2}]})
    add("cpt mpa", "cpt_calc.interpret", dict(_cpt(), qc_unit="mpa"))
    add("cptu", "cpt_calc.interpret", _cptu())
    add("cptu dissipation", "cpt_calc.interpret", dict(_cptu(), dissipation_depth=5, rigidity_index=50,
                                                        dissipation=[{"time": t, "u2": 40 + 400 / (1 + t / 30)} for t in (0, 2, 5, 15, 40, 90, 200, 500)]))
    return out


# --------------------------------------------------------------------------- edge variants

def _map_numbers(value: Any, fn: Callable[[Any], Any]) -> Any:
    if isinstance(value, bool):
        return value
    if isinstance(value, (int, float)):
        return fn(value)
    if isinstance(value, dict):
        return {k: _map_numbers(v, fn) for k, v in value.items()}
    if isinstance(value, list):
        return [_map_numbers(v, fn) for v in value]
    return value


def _map_lists(value: Any, fn: Callable[[List[Any]], List[Any]]) -> Any:
    if isinstance(value, dict):
        return {k: _map_lists(v, fn) for k, v in value.items()}
    if isinstance(value, list):
        return fn([_map_lists(v, fn) for v in value])
    return value


def _comma(x: Any) -> Any:
    if isinstance(x, float) and x != int(x):
        return repr(x).replace(".", ",")
    return str(x)


def variants(inp: Dict[str, Any], full: bool) -> Iterator[Tuple[str, Dict[str, Any]]]:
    yield "empty", {}
    yield "zeros", _map_numbers(inp, lambda x: 0)
    yield "zeros float", _map_numbers(inp, lambda x: 0.0)
    yield "negative", _map_numbers(inp, lambda x: -x)
    yield "numbers as text", _map_numbers(inp, str)
    yield "decimal comma", _map_numbers(inp, _comma)
    yield "no rows", _map_lists(inp, lambda xs: [])
    yield "first row", _map_lists(inp, lambda xs: xs[:1])
    yield "missing last row", _map_lists(inp, lambda xs: xs[:-1])
    yield "rows reversed", _map_lists(inp, lambda xs: xs[::-1])
    yield "blank and odd rows", _map_lists(inp, lambda xs: [{}] + xs + ["x", None, 3])
    yield "large", _map_numbers(inp, lambda x: x * 1e6)
    yield "small", _map_numbers(inp, lambda x: x * 1e-6)
    yield "huge", _map_numbers(inp, lambda x: x * 1e200)
    yield "negative zero", _map_numbers(inp, lambda x: -0.0 if x == 0 else x)
    if full:
        # keys that can change the calculation (descriptive text is left alone)
        keys = [k for k, v in inp.items() if not (isinstance(v, str) and len(v) > 12)][:16]
        for key in keys:
            yield f"without {key}", {k: v for k, v in inp.items() if k != key}
            yield f"{key} null", dict(inp, **{key: None})


def scalar_cases() -> List[Tuple[str, str, Dict[str, Any]]]:
    out: List[Tuple[str, str, Dict[str, Any]]] = []
    add = lambda n, f, i: out.append((n, f, i))  # noqa: E731
    for text in ("6°08'02.75\"S", "6 8 2.74947 LS", "-6.134", "106°53'37\" E", "6,5", "6 70 1 S", "S 6 8 2", "1 2 3 4", "abc",
                 "-0 30 0", "6°08′02.75″ LS", "", None, 7, True, "  12 30 BB "):
        add(f"parse_angle {text!r} lat", "calc_field.parse_angle", {"text": text, "positive": "N", "negative": "S"})
        add(f"parse_angle {text!r} lon", "calc_field.parse_angle", {"text": text, "positive": "E", "negative": "W"})
    for cond, length, d in (("casing_end", None, 0.1), ("casing_end_boundary", None, 0.1), ("section_boundary", 1.0, 0.1),
                            ("section", 0.5, 0.115), ("section", 0, 0.1), ("section", -1, 0.1), ("other", 2.0, 0.076), ("section", 1.0, 0.0)):
        add(f"shape_factor {cond} {length} {d}", "calc_field.shape_factor", {"condition": cond, "length": length, "diameter": d})
    for d in (None, 60, 115, 132.5, 150, 175, 199.9, 200, 250):
        add(f"cb {d}", "calc_field.cb_factor", {"diameter": d})
    for rod in (0.5, 3, 3.5, 4, 5, 6, 8, 10, 35):
        add(f"cr {rod}", "calc_field.cr_factor", {"rod": rod})
    for dpi in (10, 30, 0.5, 0, -1, 1e-300, 250):
        for method in ("astm", "cl", "ch", "binamarga", "other"):
            add(f"cbr_from_dpi {dpi} {method}", "calc_qc.cbr_from_dpi", {"dpi": dpi, "method": method})
    for reading in (20, 0, 99.9, 100, -5):
        add(f"speedy {reading}", "calc_qc.speedy_to_dry_basis", {"reading": reading})
    points = [(-6.2, 106.8), (-7.25, 112.75), (3.5, 98.6), (60.0, 5.0), (0.0, 0.0), (-80, -180), (84, 180), (-85, 100), (10, 181),
              (-0.000001, 119.999999), (45.5, -73.6), (-33.9, 151.2), (5.55, 95.3)]
    for lat, lon in points:
        add(f"utm_zone {lat} {lon}", "geo.utm_zone", {"lat": lat, "lon": lon})
        add(f"to_utm {lat} {lon}", "geo.to_utm", {"lat": lat, "lon": lon})
        add(f"to_utm {lat} {lon} zone 48", "geo.to_utm", {"lat": lat, "lon": lon, "zone": 48})
        add(f"describe {lat} {lon}", "geo.describe", {"lat": lat, "lon": lon})
        for value, pos, neg in ((lat, "N", "S"), (lon, "E", "W")):
            add(f"dms {value} {pos}", "geo.dms", {"value": value, "positive": pos, "negative": neg})
    for e, n, z, h in ((699163.4, 9314349.0, 48, "S"), (716358.179, 9322876.989, 48, "s"), (500000, 0, 31, "N"), (166021.44, 0, 1, "N"),
                       (833978.56, 9999999, 60, "south"), (500000, 5000000, 0, "N"), (500000, 5000000, 61, "N"), (400000, 1000000, 50, "")):
        add(f"from_utm {e} {n} {z} {h}", "geo.from_utm", {"easting": e, "northing": n, "zone": z, "hemisphere": h})
    for value in (59.99999, -6.9999999, 0.5, -0.0, 1 / 3, 106.99999999, 12.345678):
        add(f"dms {value}", "geo.dms", {"value": value, "positive": "N", "negative": "S"})
    for lat, lon in (("-6.2", "106.8"), ("1,5", 100), (None, 100), (True, 100), ("abc", 1), ("nan", 1)):
        add(f"describe {lat!r} {lon!r}", "geo.describe", {"lat": lat, "lon": lon})
    add("kml", "geo.kml", {"name": "P & Q", "points": [["BH-<1>", -6.2, 106.8, 12.0, "Boreholes", "a & b"],
                                                       ["CPT-1", -6.21, 106.81, None, "CPT / sondir", ""],
                                                       ["S-1", -6.3, 106.9, 1234567.0, "Survey", "x"],
                                                       ["BH-2", -6.25, 106.85, 0.5, "Boreholes", ""]]})
    add("kml empty", "geo.kml", {"name": "", "points": []})
    for kw in ({"n": 10}, {"n": 30}, {"n": 51}, {"vs": 400}, {"vs": 1600}, {"vs": 800}, {"vs": 175}, {"vs": 174.9}, {"su": 120}, {"su": 60},
               {"su": 10}, {}):
        add(f"classify {kw}", "seismic.classify", kw)
    for site in ("SA", "SB", "SC", "SD", "SE", "SF"):
        for pga, ss, s1 in ((0.4, 0.8, 0.4), (0.05, 0.2, 0.05), (0.7, 1.8, 0.9)):
            add(f"design {site} {pga} {ss} {s1}", "seismic.design", {"site": site, "pga": pga, "ss": ss, "s1": s1})
    add("design long spectrum", "seismic.design", {"site": "SD", "pga": 0.3, "ss": 0.05, "s1": 0.3})
    add("design long period", "seismic.design", {"site": "SD", "pga": 0.4, "ss": 0.8, "s1": 0.4, "tl": 2.0})
    add("design negative s1", "seismic.design", {"site": "SD", "pga": 0.4, "ss": 0.8, "s1": -0.4})
    for layers in ([[0, 10, 100], [10, 30, 300]], [[0, 5, 150], [5, 12, 0], [12, 8, 200]], [[2, 40, 250]], [[35, 40, 250]], []):
        add(f"average {layers}", "seismic.average_over_30m", {"layers": layers})
    for spt in ([[1.5, 4], [3, 6], [6, 8]], [[3, 0], [1, 120], [2, 15]], [[5, 10]], []):
        add(f"spt_layers {spt}", "seismic.spt_layers", {"spt": spt})
    site = "seismic.site_class_analysis"
    add("site class spt", site, {"inputs": {"pga": 0.3, "ss": 0.7, "s1": 0.3}, "spt": [[1.5, 4], [3, 6], [6, 8]]})
    add("site class missing", site, {"inputs": {"pga": 0.3}, "spt": []})
    add("site class vs", site, {"inputs": {"pga": 0.4, "ss": 0.9, "s1": 0.4, "vs_layers": [{"top": 0, "base": 30, "vs": 250}]}})
    add("site class vs and spt", site, {"inputs": {"pga": "0.4", "ss": 0.9, "s1": 0.4, "tl": 0, "vs_layers": [
        {"top": 0, "base": 10, "vs": 180}, {"top": 10, "base": 25, "vs": "420"}, {"top": "", "base": 30, "vs": 500}]},
        "spt": [[2, 12], [4, 18], [8, 33], [16, 60]]})
    add("site class forced", site, {"inputs": {"pga": 0.4, "ss": 0.9, "s1": 0.4, "site": "sc"}})
    add("site class forced SF", site, {"inputs": {"pga": 0.4, "ss": 0.9, "s1": 0.4, "site": "SF"}})
    add("site class no data", site, {"inputs": {"pga": 0.4, "ss": 0.9, "s1": 0.4}})
    add("site class bad number", site, {"inputs": {"pga": "x", "ss": 0.9, "s1": 0.4}})
    add("site class comma", site, {"inputs": {"pga": "0,4", "ss": 0.9, "s1": 0.4}})
    add("site class bad layer", site, {"inputs": {"pga": 0.4, "ss": 0.9, "s1": 0.4, "vs_layers": [{"top": "a", "base": 3, "vs": 200}]}})
    add("site class layer list", site, {"inputs": {"pga": 0.4, "ss": 0.9, "s1": 0.4, "vs_layers": [{"top": [1], "base": 3, "vs": 200}]}})
    add("site class layers text", site, {"inputs": {"pga": 0.4, "ss": 0.9, "s1": 0.4, "vs_layers": "abc"}})
    add("site class layers number", site, {"inputs": {"pga": 0.4, "ss": 0.9, "s1": 0.4, "vs_layers": 5}})
    add("site class bool", site, {"inputs": {"pga": True, "ss": 0.9, "s1": 0.4, "site": "SE"}})
    add("site class short", site, {"inputs": {"pga": 0.05, "ss": 0.01, "s1": 0.6}, "spt": [[1, 3]]})
    return out


def apply_fixes(fn: str, expect: Dict[str, Any]) -> Dict[str, Any]:
    """Python bugs fixed in the Rust port (same shape, corrected values)."""
    ok = expect.get("ok")
    if fn == "calc_field.gps_point" and ok and ok["values"] and ok["values"][0]["label"] != "Latitude" and ok["summary"]:
        # only one coordinate and an ellipsoid height: Python showed the height as the latitude
        return {"ok": dict(ok, summary=""), "fixed": "ellipsoid height shown as the latitude"}
    return expect


def build_cases() -> List[Dict[str, Any]]:
    cases: List[Dict[str, Any]] = []
    seen = set()

    def add(name: str, fn: str, inp: Any) -> None:
        key = (fn, json.dumps(inp, sort_keys=True))
        if key in seen:
            return
        seen.add(key)
        expect = apply_fixes(fn, run(FUNCS[fn], copy.deepcopy(inp)))
        cases.append({"name": name, "fn": fn, "input": inp, "expect": expect})

    for name, fn, inp in worksheet_bases():
        add(name, fn, inp)
        if fn == "calc_field.spt_correction":
            for vname, header in variants(inp["header"], True):
                add(f"{name} / header {vname}", fn, {"header": header, "rows": inp["rows"]})
            for vname, rows in variants({"rows": inp["rows"]}, False):
                add(f"{name} / rows {vname}", fn, {"header": inp["header"], "rows": rows.get("rows", [])})
            continue
        full = name.startswith("example") and not name.endswith("cleaned")
        for vname, var in variants(inp, full):
            add(f"{name} / {vname}", fn, var)
    for name, fn, inp in scalar_cases():
        add(name, fn, inp)
    return cases


def write(path: str, cases: List[Dict[str, Any]]) -> None:
    os.makedirs(os.path.dirname(os.path.abspath(path)), exist_ok=True)
    with open(path, "w", encoding="utf-8") as fh:
        json.dump({"cases": cases}, fh, ensure_ascii=False, separators=(",", ":"), allow_nan=False)
        fh.write("\n")
    kinds = {"ok": 0, "error": 0, "crash": 0}
    for c in cases:
        kinds[next(iter(c["expect"]))] += 1
    print(f"{len(cases)} cases written to {path} "
          f"({kinds['ok']} results, {kinds['error']} errors, {kinds['crash']} Python crashes)")


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("--no-run", action="store_true", help="only write the fixture")
    parser.add_argument("--full", metavar="PATH", help="also write every edge variant to PATH and check it")
    args = parser.parse_args()
    cases = build_cases()
    committed = [c for c in cases if " / " not in c["name"] or "ok" not in c["expect"]]
    write(FIXTURE, committed)
    env = dict(os.environ)
    if args.full:
        write(args.full, cases)
        env["CALC_FIXTURES"] = os.path.abspath(args.full)
    if args.no_run:
        return
    cmd = ["cargo", "test", "--test", "calc_fixtures", "--", "--nocapture"]
    sys.exit(subprocess.call(cmd, cwd=os.path.join(ROOT, "server"), env=env))


if __name__ == "__main__":
    main()
