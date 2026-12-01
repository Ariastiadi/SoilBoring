"""Differential fixtures for the Rust port of the operations ERP calculations.

Runs the Python functions of backend/app/erp_ops.py and erp_lab.py on hand-picked edge inputs and
seeded random inputs: depreciation schedules (PMK 72/2023, PSAK 216), the depreciation figures and
schedule of fixed asset cards, the equipment board, the maintenance due list and the maintenance
performance metrics (availability, MTBF, MTTR, preventive share, PM compliance), performance
cards, vendor scores, purchase order progress and procurement stages, and calibration on a date.
Every input is written with the Python result (or the error message) to
server/tests/fixtures/erp_ops_diff.json; the Rust test server/tests/diff_erp_ops.rs runs the same
inputs through the Rust functions and compares the results.

Run from the repository root:  python3 server/tools/diff_erp_ops.py

Functions that read other records get them from the case (``_list`` and ``settings`` are
replaced while the case runs), so the fixture does not depend on a data folder or on today.
"""
from __future__ import annotations

import json
import random
import sys
from datetime import date, timedelta
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT))

from backend.app import erp_lab, erp_ops  # noqa: E402

OUT = ROOT / "server" / "tests" / "fixtures" / "erp_ops_diff.json"
CASES: list = []
R = random.Random(20261202)


def run(kind: str, args: dict, fn) -> None:
    try:
        result = {"ok": fn()}
    except Exception as exc:  # noqa: BLE001 - the message is the expected output
        result = {"error": str(exc)}
    CASES.append({"kind": kind, "args": args, **result})


def with_records(data: dict, cfg: dict, fn):
    old_list, old_settings = erp_ops._list, erp_ops.settings
    erp_ops._list = lambda entity: [dict(r) for r in data.get(entity, [])]
    erp_ops.settings = lambda: dict(cfg)
    erp_lab._list = erp_ops._list
    try:
        return fn()
    finally:
        erp_ops._list, erp_ops.settings = old_list, old_settings
        erp_lab._list = old_list


def settings_of(saved: dict) -> dict:
    out = dict(erp_ops.DEFAULT_SETTINGS)
    for key in out:
        value = erp_ops._opt(saved.get(key))
        if value is not None:
            out[key] = value
    return out


def rdate(lo: date = date(2018, 1, 1), hi: date = date(2028, 12, 31)) -> date:
    return lo + timedelta(days=R.randint(0, (hi - lo).days))


def maybe(value, p: float = 0.7):
    return value if R.random() < p else R.choice([None, ""])


def number(lo: float, hi: float, ints: float = 0.5):
    """A number as the store keeps it: int, float, or now and then a numeric string."""
    x = R.uniform(lo, hi)
    roll = R.random()
    if roll < ints:
        return int(round(x))
    if roll < 0.9:
        return round(x, R.choice([0, 1, 2, 3]))
    return str(round(x, 2))


# --------------------------------------------------------------------------- dates

for text in ["2026-10-01", "20261001", "2026010199", "2026-W40", "2026-W40-3", "2026W40", "2026W403", "2026-W403",
             "2026-1001", "0000-01-01", "2020-W53", "2021-W53", "9999-12-31", "2026-02-30", "x", "", "2026-10-01T10:00:00",
             "2026-13-01", "1-01-01", "2026-10-0x", "9999-W52-6", "0001-W01-1"]:
    run("date", {"text": text}, lambda t=text: erp_ops._d(t).isoformat() if erp_ops._d(t) else None)

for d, m in [("2026-01-31", 1), ("2025-09-01", 12), ("2026-11-15", 3), ("2024-02-29", 12), ("2024-03-31", -1),
             ("0001-03-01", -3), ("9999-11-30", 1), ("9999-11-30", 2), ("2026-05-31", -15), ("2026-05-31", 0)]:
    run("add_months", {"date": d, "months": m}, lambda d=d, m=m: erp_ops.add_months(date.fromisoformat(d), m).isoformat())

# --------------------------------------------------------------------------- depreciation

DEP_EDGE = [
    (400_000_000.0, "2024-10-15", 8, "straight_line", 12.5, 0.0, None),
    (100_000_000.0, "2025-07-01", 4, "declining", 50.0, 0.0, None),
    (400_000_000.0, "2025-01-01", 5.0, "declining", 40.0, 40_000_000.0, None),
    (400_000_000.0, "2024-10-15", 8, "straight_line", 12.5, 0.0, "2026-03-10"),
    (1.0, "2026-12-31", 0.04, "straight_line", 2500.0, 0.0, None),
    (999.0, "2026-06-30", 2.5, "declining", 80.0, 1500.0, "2026-05-01"),
    (0.0, "2026-01-01", 4, "straight_line", 25.0, 0.0, None),
    (100.0, "2026-01-01", 0, "straight_line", 25.0, 0.0, None),
    (100.0, "2026-01-01", 4, "none", 25.0, 0.0, None),
    (12_345_678.9, "2020-02-29", 20, "straight_line", 5.0, -5.0, "2031-12-31"),
    (5_000_000.0, "2021-03-01", 16, "declining", 12.5, 0.0, "2021-03-01"),
    (7.0, "2022-11-01", 1.0416, "straight_line", 96.0, 3.0, None),
]


def dep_case(cost, start, life, method, rate, residual, stop, when_list):
    args = {"cost": cost, "start": start, "life": life, "method": method, "rate": rate, "residual": residual, "stop": stop,
            "when": when_list}

    def fn():
        s = date.fromisoformat(start)
        rows = erp_ops.depreciation_rows(cost, s, life, method, rate, residual, date.fromisoformat(stop) if stop else None)
        return {"rows": rows, "accumulated": [erp_ops.accumulated_at(rows, s, date.fromisoformat(w)) for w in when_list]}
    run("depreciation", args, fn)


for c in DEP_EDGE:
    dep_case(*c, [c[1], "2026-10-26", "2019-01-01", "2040-06-30"])

for _ in range(250):
    group = R.choice(list(erp_ops.TAX_TABLE))
    life_tax, sl, db = erp_ops.TAX_TABLE[group]
    if R.random() < 0.5:
        life, method = life_tax, R.choice(["straight_line", "declining"])
        rate = db if (method == "declining" and db) else sl
    else:
        life = round(R.uniform(0.3, 40), R.choice([0, 1, 2, 3]))
        method = R.choice(["straight_line", "declining", "none"])
        rate = (200.0 if method == "declining" else 100.0) / life if life else 0.0
    cost = R.choice([float(R.randint(1, 2_000) * 500_000), round(R.uniform(1, 5e9), 2), float(R.randint(1, 1000))])
    residual = R.choice([0.0, 0.0, round(cost * R.uniform(0, 0.4), 2), cost * 1.5, -100.0])
    start = rdate()
    stop = None if R.random() < 0.6 else rdate(start - timedelta(days=60), start + timedelta(days=365 * 25)).isoformat()
    whens = [rdate(start - timedelta(days=400), start + timedelta(days=365 * 30)).isoformat() for _ in range(4)]
    dep_case(cost, start.isoformat(), life, method, rate, residual, stop, whens)

# --------------------------------------------------------------------------- fixed asset cards


def asset_case(record: dict, as_of: str):
    def fn():
        when = date.fromisoformat(as_of)
        return {"figures": erp_ops.asset_figures(record, when), "schedule": erp_ops.asset_schedule_result(record, when),
                "impairment": erp_ops.impairment_indicated(record, erp_ops.asset_figures(record, when)["book_value"],
                                                           erp_ops.asset_figures(record, when)["disposed"])}
    run("asset", {"record": record, "as_of": as_of}, fn)


asset_case({"code": "FA-001", "acquisition_date": "2024-10-15", "cost": 400_000_000, "tax_group": "g2", "tax_method": "straight_line",
            "book_method": "same_as_tax", "disposal_date": "2026-03-10", "disposal_type": "sale", "disposal_proceeds": 350_000_000},
           "2026-10-26")
asset_case({"code": "FA-001", "acquisition_date": "2024-10-15", "cost": 400_000_000, "tax_group": "g2", "tax_method": "straight_line",
            "book_method": "same_as_tax", "disposal_date": "2026-03-10", "disposal_type": "sale", "disposal_proceeds": 350_000_000},
           "2025-01-01")
asset_case({"code": "FA-003", "acquisition_date": "2020-05-01", "cost": 900_000_000, "tax_group": "none", "tax_method": "straight_line",
            "book_method": "same_as_tax", "recoverable_amount": 700_000_000}, "2026-10-26")
asset_case({"code": "FA-010", "acquisition_date": "2025-01-01", "cost": 24_000_000, "tax_group": "g1", "tax_method": "straight_line",
            "book_method": "same_as_tax"}, "2026-12-02")
asset_case({"cost": 10, "tax_group": "nope", "tax_method": "declining"}, "2026-01-01")
asset_case({"acquisition_date": "2026-01-01", "cost": "1e6", "tax_group": "building_permanent", "tax_method": "declining",
            "book_method": "other"}, "2027-01-01")

for _ in range(200):
    record = {
        "acquisition_date": maybe(rdate().isoformat(), 0.95),
        "cost": number(0, 3e9, 0.4) if R.random() < 0.95 else R.choice([None, "", 0, -5]),
        "tax_group": R.choice(list(erp_ops.TAX_TABLE) + [None, "", "g9"]),
        "tax_method": R.choice(["straight_line", "declining", None, ""]),
        "book_method": R.choice(["same_as_tax", "declining", "straight_line", "none", None]),
        "book_life_years": maybe(number(0.5, 60, 0.6), 0.6),
        "residual_value": maybe(number(0, 4e8, 0.5), 0.5),
        "recoverable_amount": maybe(number(0, 2e9, 0.5), 0.3),
        "disposal_proceeds": maybe(number(0, 2e9, 0.5), 0.7),
    }
    if record["acquisition_date"] and R.random() < 0.35:
        start = date.fromisoformat(record["acquisition_date"])
        record["disposal_date"] = rdate(start, start + timedelta(days=365 * 20)).isoformat()
    asset_case(record, rdate().isoformat())

# --------------------------------------------------------------------------- equipment, maintenance

EQ_TYPES = ["preventive", "corrective", "calibration", "inspection", "other"]
WO_STATUS = ["open", "scheduled", "in_progress", "waiting_parts", "completed", "cancelled", None]


def random_fleet(n_eq: int, n_wo: int, n_mob: int):
    equipment = []
    for i in range(n_eq):
        eq = {"id": f"{i:016x}", "code": R.choice([f"EQ-{i:02d}", f"EQ-{R.randint(0, 5):02d}", None]),
              "name": f"Alat {i}", "category": R.choice(["drill_rig", "pump", "lab"]),
              "status": R.choice(["available", "available", "broken", "maintenance", "disposed", "mobilised", None]),
              "calibration_months": maybe(R.choice([6, 12, 24, 12.5, "3"]), 0.6),
              "last_calibration": maybe(rdate(date(2024, 1, 1), date(2026, 12, 1)).isoformat(), 0.6),
              "service_days": maybe(R.choice([30, 90, 180, 45.7]), 0.6),
              "service_hours": maybe(R.choice([250, 500, 100.5]), 0.5),
              "last_service_date": maybe(rdate(date(2025, 1, 1), date(2026, 12, 1)).isoformat(), 0.5),
              "last_service_hours": maybe(number(0, 3000), 0.5),
              "hour_meter": maybe(number(0, 3500), 0.6),
              "in_service_date": maybe(rdate(date(2023, 1, 1), date(2026, 11, 1)).isoformat(), 0.6),
              "location": maybe("Gudang", 0.5), "project_id": maybe("p1", 0.3)}
        equipment.append(eq)
    orders = []
    for j in range(n_wo):
        eq = R.choice(equipment) if equipment else {"id": "x"}
        reported = rdate(date(2025, 6, 1), date(2026, 12, 1))
        start = reported + timedelta(days=R.randint(0, 5))
        done = start + timedelta(days=R.randint(0, 12))
        status = R.choice(WO_STATUS)
        wo = {"id": f"w{j:015x}", "equipment_id": eq["id"], "type": R.choice(EQ_TYPES), "status": status,
              "date": maybe(reported.isoformat(), 0.9), "start_date": maybe(start.isoformat(), 0.6),
              "planned_date": maybe((reported + timedelta(days=R.randint(-5, 20))).isoformat(), 0.5),
              "completed_date": done.isoformat() if status == "completed" or R.random() < 0.2 else None,
              "hour_meter": maybe(number(0, 3600), 0.4),
              "downtime": maybe(R.choice([0.0, 0.5, 1.0, 3.0, float(R.randint(0, 30)), 2.25]), 0.7),
              "calibration_result": R.choice(["pass", "fail", "adjusted", None]), "priority": R.choice(["urgent", "normal"]),
              "total_cost": number(0, 3e7)}
        orders.append(wo)
    mobs = []
    for k in range(n_mob):
        start = rdate(date(2026, 1, 1), date(2026, 12, 1))
        picked = R.sample(equipment, min(len(equipment), R.randint(0, 3)))
        mobs.append({"id": f"m{k:015x}", "number": f"MOB-2026-{k + 1:03d}",
                     "status": R.choice(["planned", "in_transit", "on_site", "demobilising", "returned", "cancelled"]),
                     "planned_mob_date": maybe(start.isoformat(), 0.8),
                     "actual_mob_date": maybe((start + timedelta(days=1)).isoformat(), 0.5),
                     "planned_demob_date": maybe((start + timedelta(days=R.randint(5, 60))).isoformat(), 0.6),
                     "to_location": maybe("Site A", 0.8), "project_id": maybe("p2", 0.8),
                     "equipment": [{"equipment_id": e["id"]} for e in picked]})
    return equipment, orders, mobs


SAVED = [{}, {"due_soon_days": 10, "due_soon_hours": 25.5}, {"due_soon_days": "45"}]

for _ in range(70):
    equipment, orders, mobs = random_fleet(R.randint(0, 6), R.randint(0, 25), R.randint(0, 4))
    saved = R.choice(SAVED)
    today = rdate(date(2025, 6, 1), date(2027, 6, 1))
    data = {"equipment": equipment, "work_orders": orders, "mobilisations": mobs}
    cfg = settings_of(saved)
    args = {"equipment": equipment, "work_orders": orders, "mobilisations": mobs, "saved": saved, "today": today.isoformat()}
    run("board", args, lambda d=data, c=cfg, t=today: with_records(d, c, lambda: {
        "board": erp_ops.equipment_board(t), "due": erp_ops.maintenance_due(t)}))
    start = R.choice([None, rdate(date(2025, 1, 1), date(2026, 6, 1)).isoformat()])
    end = R.choice([None, rdate(date(2025, 6, 1), date(2027, 1, 1)).isoformat()])
    margs = dict(args, start=start, end=end)
    run("metrics", margs, lambda d=data, c=cfg, t=today, s=start, e=end: with_records(d, c, lambda: erp_ops.maintenance_metrics(
        date.fromisoformat(s) if s else None, date.fromisoformat(e) if e else None, t)))

# The worked example of the test suite: 181 required days, 4.5 down, 3 failures.
EX_EQ = [{"id": "e000000000000009", "code": "DR-09", "name": "Mesin bor 9", "status": "available", "in_service_date": "2026-01-01",
          "service_days": 90, "calibration_months": 12, "last_calibration": "2025-05-01"},
         {"id": "e000000000000010", "code": "DR-10", "name": "Mesin bor baru", "status": "available", "in_service_date": "2026-07-01"}]
EX_WO = [
    {"id": "a000000000000001", "equipment_id": "e000000000000009", "type": "corrective", "status": "completed", "date": "2026-02-10",
     "start_date": "2026-02-11", "completed_date": "2026-02-13", "downtime": 3.0},
    {"id": "a000000000000002", "equipment_id": "e000000000000009", "type": "corrective", "status": "completed", "date": "2026-04-01",
     "completed_date": "2026-04-02", "downtime": 0.5},
    {"id": "a000000000000003", "equipment_id": "e000000000000009", "type": "corrective", "status": "open", "date": "2026-06-28", "downtime": None},
    {"id": "a000000000000004", "equipment_id": "e000000000000009", "type": "preventive", "status": "completed", "date": "2026-03-25",
     "planned_date": "2026-03-31", "start_date": "2026-04-20", "completed_date": "2026-04-20", "downtime": 0.0},
    {"id": "a000000000000005", "equipment_id": "e000000000000009", "type": "calibration", "status": "completed", "date": "2026-05-01",
     "planned_date": "2026-05-01", "completed_date": "2026-05-10", "calibration_result": "pass", "downtime": 1.0},
    {"id": "a000000000000006", "equipment_id": "e000000000000009", "type": "preventive", "status": "open", "date": "2026-06-20",
     "planned_date": "2026-06-29"},
]
for today in ("2026-07-01", "2026-10-26"):
    args = {"equipment": EX_EQ, "work_orders": EX_WO, "mobilisations": [], "saved": {}, "today": today,
            "start": "2026-01-01", "end": "2026-06-30"}
    run("metrics", args, lambda t=today: with_records({"equipment": EX_EQ, "work_orders": EX_WO}, settings_of({}),
                                                      lambda: erp_ops.maintenance_metrics(date(2026, 1, 1), date(2026, 6, 30),
                                                                                          date.fromisoformat(t))))
run("metrics", {"equipment": EX_EQ, "work_orders": EX_WO, "mobilisations": [], "saved": {}, "today": "2026-07-01",
                "start": "2026-07-02", "end": "2026-06-30"},
    lambda: with_records({}, settings_of({}), lambda: erp_ops.maintenance_metrics(date(2026, 7, 2), date(2026, 6, 30), date(2026, 7, 1))))
run("metrics", {"equipment": [], "work_orders": [], "mobilisations": [], "saved": {}, "today": "2026-07-01", "start": None, "end": None},
    lambda: with_records({}, settings_of({}), lambda: erp_ops.maintenance_metrics(None, None, date(2026, 7, 1))))

# --------------------------------------------------------------------------- calibration on a date

for _ in range(80):
    equipment, orders, _ = random_fleet(1, R.randint(0, 8), 0)
    for wo in orders:
        if R.random() < 0.6:
            wo["type"], wo["status"] = "calibration", "completed"
    eq = equipment[0]
    when = rdate(date(2024, 1, 1), date(2027, 12, 31))
    run("calibration", {"eq": eq, "orders": orders, "when": when.isoformat()},
        lambda e=eq, o=orders, w=when: erp_lab.calibration_on(e, o, w))
    tests = [{"id": f"t{k:015x}", "sample_ref": f"S-{k}", "borehole_id": "BH-1",
              "tested": maybe(rdate(date(2024, 1, 1), date(2027, 1, 1)).isoformat(), 0.7),
              "received": maybe(rdate(date(2024, 1, 1), date(2027, 1, 1)).isoformat(), 0.5),
              "equipment_used": [{"equipment_id": R.choice([eq["id"], "other"])}]} for k in range(R.randint(0, 6))]
    exclude = R.choice([None] + [o["id"] for o in orders])
    run("since", {"eq": eq, "orders": orders, "when": when.isoformat(), "exclude": exclude, "tests": tests},
        lambda e=eq, o=orders, w=when, x=exclude, t=tests: with_records({"lab_tests": t}, settings_of({}),
                                                                       lambda: erp_lab.tests_since_last_good_calibration(e, o, w, x)))

# --------------------------------------------------------------------------- performance cards

for _ in range(120):
    kpis = []
    weights = R.choice([[100], [40, 30, 30], [50, 50], [33.33, 33.33, 33.34], [60, 30]])
    for w in weights:
        kpis.append({"perspective": R.choice(["financial", "customer", "internal", "learning", "", "other"]),
                     "kpi": "K", "unit": maybe("x", 0.5), "target": R.choice([0, 4, 10, 20, 12.5, "8"]),
                     "weight": w, "polarity": R.choice(["higher", "lower", None]),
                     "actual": maybe(R.choice([0, 3, 9, 12, 15, 7.5, -1]), 0.85)})
    comps = [{"competency": f"C{i}", "weight": w, "score": maybe(R.choice(["1", "2", "3", "4", "5", "6", 3]), 0.85)}
             for i, w in enumerate(R.choice([[50, 50], [100], [25, 25, 50], [70, 20]]))]
    record = {"employee": "e@example.com", "employee_name": maybe("Staf", 0.7),
              "period_type": R.choice(["annual", "semester", "quarter"]),
              "period_start": maybe(rdate().isoformat(), 0.9), "period_end": maybe("2030-12-31", 0.9),
              "kpis": kpis if R.random() < 0.85 else [], "competencies": comps if R.random() < 0.8 else [],
              "kpi_share_pct": maybe(R.choice([70, 60, 80.5, 0, 100]), 0.6), "cap_pct": maybe(R.choice([120, 150, 100, 0]), 0.4)}

    def perf(r=record):
        rec = json.loads(json.dumps(r))
        erp_ops.compute_performance(rec)
        return rec
    run("performance", {"record": record}, perf)

# --------------------------------------------------------------------------- vendors, purchase orders

for _ in range(60):
    scores = {k: maybe(R.choice(["1", "2", "3", "4", "5", 4, 2.5]), 0.9) for k, _ in erp_ops.VENDOR_CRITERIA}
    saved = R.choice([{}, {"weight_price": 0, "vendor_approved_from": 80}, {"weight_quality": 50.5}])
    cfg = settings_of(saved)
    critical = R.random() < 0.15
    run("vendor_score", {"scores": scores, "saved": saved, "critical": critical},
        lambda s=scores, c=cfg, k=critical: {"score": erp_ops.vendor_score(s, c),
                                             "outcome": erp_ops.vendor_outcome(erp_ops.vendor_score(s, c), k, c)})


def random_po(i: int, pr_id: str):
    items = [{"qty": number(0, 20), "unit_price": number(0, 5e6)} for _ in range(R.randint(0, 3))]
    receipts = [{"line": R.choice([1, 2, 3, "1", 0]), "qty": number(0, 20), "condition": R.choice(["good", "damaged", None])}
                for _ in range(R.randint(0, 4))]
    return {"id": f"p{i:015x}", "number": f"PO-{i}", "procurement_id": pr_id, "items": items, "receipts": receipts,
            "status": R.choice(["draft", "issued", "closed", "cancelled", None]), "paid_date": maybe("2026-10-01", 0.2),
            "invoice_no": maybe("INV", 0.2), "invoice_amount": maybe(number(0, 3e7), 0.3), "total": number(0, 3e7)}


for k in range(60):
    pr = {"id": f"r{k:015x}", "number": f"PR-{k}", "title": "T", "wf_status": R.choice(["draft", "returned", "submitted", "reviewed",
                                                                                         "approved", None]),
          "cancelled": R.random() < 0.1, "approved_amount": number(0, 5e7), "warning_count": R.choice([0, 2.0, None])}
    pos = [random_po(j, R.choice([pr["id"], "other"])) for j in range(R.randint(0, 4))]
    run("procurement", {"pr": pr, "pos": pos},
        lambda p=pr, o=pos: {"status": erp_ops.procurement_status(p, o), "progress": [erp_ops.po_progress(x) for x in o],
                             "lines": [list(erp_ops._po_lines(x)) for x in o]})

# --------------------------------------------------------------------------- KPI achievement

for target, actual, polarity, cap in [(10, 12, "higher", 120), (20, 15, "higher", 120), (4, 3, "lower", 200), (4, 9, "lower", 120),
                                      (0, 0, "lower", 120), (0, 1, "lower", 120), (0, 1, "higher", 120), (-5, 3, "higher", 120),
                                      (3, -3, "lower", 120), (7.3, 1.1, "lower", 133.3)]:
    run("kpi", {"target": target, "actual": actual, "polarity": polarity, "cap": cap},
        lambda a=(float(target), float(actual), polarity, float(cap)): erp_ops.kpi_achievement(*a))

OUT.write_text(json.dumps(CASES, ensure_ascii=False, indent=None, separators=(",", ":")) + "\n", encoding="utf-8")
print(f"{len(CASES)} cases -> {OUT.relative_to(ROOT)}")
