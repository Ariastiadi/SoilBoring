"""Differential test of the Rust port of erp_commercial.py against the Python module.

Builds varied inputs (seeded random records: as the API stores them, and raw with ints, numbers
as text, empty and missing values, unknown keys, out-of-range scores, ...) plus the inputs of the
Python unit tests, runs them through the Python functions (difficulty, config, approval_level,
pbd_compute, quotation_from_pbd, client_decision_compute, earned_value, work_plan_compute,
weeks_from_gantt, guarantee_compute, expiry_status, receivables, contract_values, client_card,
overview) and writes the inputs with the Python results to
server/tests/fixtures/erp_commercial_diff.json. The Rust test server/tests/erp_commercial_diff.rs
runs the same inputs through the Rust functions and compares the JSON: text and key order
exactly, ints and floats kept apart, floats to 1e-9 relative.

    python3 server/tools/diff_erp_commercial.py            # write the fixture and run the Rust test
    python3 server/tools/diff_erp_commercial.py --no-run   # only write the fixture
    python3 server/tools/diff_erp_commercial.py --cases 3000 --out /tmp/x.json   # a larger set

Results: {"ok": value}, {"error": text} for a CommercialError (422), {"invalid": true} for the
errors the weeks endpoint answers with "The activities are not valid", {"crash": type} where
Python gave a 500 (the Rust port must not panic there).
"""
from __future__ import annotations

import argparse
import copy
import json
import math
import os
import random
import subprocess
import sys
from typing import Any, Callable, Dict, List

ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))
sys.path.insert(0, ROOT)

from backend.app import erp_commercial as calc  # noqa: E402
from backend.app.entities import SERVICE_LINES  # noqa: E402

FIXTURE = os.path.join(ROOT, "server", "tests", "fixtures", "erp_commercial_diff.json")
TODAY = "2026-10-26"


def json_safe(value: Any) -> Any:
    if isinstance(value, float) and not math.isfinite(value):
        return str(value)
    if isinstance(value, dict):
        return {k: json_safe(v) for k, v in value.items()}
    if isinstance(value, (list, tuple)):
        return [json_safe(v) for v in value]
    return value


def run(fn: Callable[[Dict[str, Any]], Any], inp: Dict[str, Any]) -> Dict[str, Any]:
    try:
        out = fn(copy.deepcopy(inp))
    except calc.CommercialError as exc:
        return {"error": str(exc)}
    except Exception as exc:  # noqa: BLE001 - a 500 in the Python server
        return {"crash": type(exc).__name__}
    return {"ok": json_safe(out)}


def _mut(fn: Callable[..., None], key: str, *rest: str) -> Callable[[Dict[str, Any]], Any]:
    def call(i: Dict[str, Any]) -> Any:
        record = i[key]
        fn(record, *[i.get(r) for r in rest])
        return record
    return call


def _rates(i: Dict[str, Any]) -> Dict[str, Any]:
    return {r["id"]: r for r in i.get("rates") or []}


def _gantt(i: Dict[str, Any]) -> Any:
    try:
        return calc.weeks_from_gantt(i["activities"], i.get("budget"))
    except calc.CommercialError:
        raise
    except (TypeError, ValueError, KeyError):
        return {"invalid": True}


def _difficulty(i: Dict[str, Any]) -> Any:
    out = calc.difficulty(i["rows"], calc.effective_factors(i.get("settings")), i.get("zone") or "")
    return out


FUNCS: Dict[str, Callable[[Dict[str, Any]], Any]] = {
    "difficulty": _difficulty,
    "config": lambda i: calc.config(i.get("settings")),
    "approval_level": lambda i: calc.approval_level(i.get("value"), i.get("settings")),
    "pbd_compute": lambda i: (calc.pbd_compute(i["record"], _rates(i), i.get("settings"), i.get("project"), i.get("client")),
                              i["record"])[1],
    "quotation_from_pbd": lambda i: calc.quotation_from_pbd(i["pbd"], _rates(i), i.get("client"), i["today"]),
    "client_decision_compute": _mut(calc.client_decision_compute, "record", "pbd", "project", "settings"),
    "earned_value": lambda i: calc.earned_value(i["bac"], i["planned"], i["actual"], i["ac"], i["warning"]),
    "work_plan_compute": _mut(calc.work_plan_compute, "record", "pbd", "settings"),
    "weeks_from_gantt": _gantt,
    "guarantee_compute": _mut(calc.guarantee_compute, "record", "contract", "client", "settings", "today"),
    "expiry_status": lambda i: calc.expiry_status(i["record"], i["days"], i["today"]),
    "receivables": lambda i: calc.receivables(i["invoices"], i["projects"], i["clients"], i.get("settings"), i["today"],
                                              i.get("client_id")),
    "contract_values": lambda i: calc.contract_values(i["projects"], i["contracts"]),
    "client_card": lambda i: calc.client_card(i["client"], i["projects"], i["contracts"], i["invoices"], i["plans"], i["pbds"],
                                              i["quotes"], i["decisions"], i["clients"], i.get("settings"), i["today"]),
    "overview": lambda i: calc.overview(i["data"], i.get("settings"), dict(SERVICE_LINES), i["today"]),
}


# --------------------------------------------------------------------------- random inputs

class Gen:
    def __init__(self, seed: int) -> None:
        self.r = random.Random(seed)

    def pick(self, xs: List[Any]) -> Any:
        return self.r.choice(xs)

    def chance(self, p: float) -> bool:
        return self.r.random() < p

    def id(self) -> str:
        return "".join(self.r.choice("0123456789abcdef") for _ in range(16))

    def number(self, lo: float, hi: float, raw: bool, step: float = 0.0) -> Any:
        x = self.r.uniform(lo, hi)
        if step:
            x = round(x / step) * step
        if not raw:
            return round(float(x), 6)
        return self.pick([x, int(x), str(round(x, 2)), round(x, 1), None, "", "abc", float(int(x)), True, -x])

    def money(self, raw: bool, hi: float = 5e8) -> Any:
        return self.number(0, hi, raw, step=self.pick([1, 1000, 1e5]))

    def date(self, raw: bool) -> Any:
        y, m, d = self.r.randint(2024, 2027), self.r.randint(1, 12), self.r.randint(1, 28)
        text = f"{y:04d}-{m:02d}-{d:02d}"
        if raw and self.chance(0.15):
            return self.pick(["", None, "2026-02-30", "20261001", "2026-W40-3", text + "T10:00:00", "x"])
        return text


def gen_settings(g: Gen, raw: bool) -> Any:
    if g.chance(0.35):
        return None
    s: Dict[str, Any] = {"id": g.id(), "company_name": g.pick(["Perusahaan Uji", "", "PT X"])}
    if g.chance(0.4):
        n = g.r.randint(0, 5)
        keys = [f["key"] for f in calc.DEFAULT_FACTORS]
        s["difficulty_factors"] = [{"key": g.pick(keys + ["", "custom"]), "factor": g.pick(["Region zone", "Access", " Soil ", "", "Água fría"]),
                                    "weight": g.number(0, 4, raw), "level_1": g.pick(["a", "", None])} for _ in range(n)]
    if g.chance(0.4):
        s["risk_premium_table"] = [{"index": g.number(0, 6, raw, 1), "premium_pct": g.number(0, 30, raw)} for _ in range(g.r.randint(0, 4))]
    if g.chance(0.4):
        s["approval_limits"] = [{"up_to": g.pick([None, g.number(1e6, 2e10, raw, 1e6)]), "level": g.pick(["Manager", "Director", "", " CEO "])}
                                for _ in range(g.r.randint(0, 4))]
    for key, lo, hi in (("max_cost_ratio_pct", 50, 95), ("default_margin_pct", 0, 60), ("npar_days", 30, 200),
                        ("default_payment_days", 0, 60), ("guarantee_warning_days", 0, 90), ("evm_warning_index", 0.5, 1)):
        if g.chance(0.4):
            s[key] = g.number(lo, hi, raw, 1 if key.endswith("days") else 0)
    if g.chance(0.4):
        s["ecl_rates"] = [{"bucket": g.pick([k for k, _ in calc.ECL_BUCKETS] + ["", "nope"]), "rate_pct": g.number(-10, 120, raw)}
                          for _ in range(g.r.randint(0, 5))]
    return s


def gen_rates(g: Gen, raw: bool) -> List[Dict[str, Any]]:
    out = []
    for i in range(g.r.randint(0, 4)):
        out.append({"id": g.id(), "code": g.pick([f"R-{i}", "", None]), "description": g.pick(["Drilling", "SPT", ""]),
                    "unit": g.pick(["m", "", "test"]), "price": g.pick([None, 0, g.money(raw, 2e6)]),
                    "min_price": g.pick([None, 0, g.money(raw, 2e6)]), "cost_unit": g.pick([None, g.money(raw, 1e6)])})
    return out


def gen_project(g: Gen, raw: bool, client_id: Any = None) -> Dict[str, Any]:
    return {"id": g.id(), "code": "P", "name": g.pick(["Proyek", "", "Jembatan"]), "client_id": client_id if client_id is not None else g.id(),
            "status": g.pick(["tender", "contract", "ongoing", "reporting", "completed", "cancelled", "", None]),
            "province": g.pick([c for c, _ in calc.PROVINCES][:10] + ["", None, "XX"]),
            "location": g.pick(["Semarang", "", None]), "services": g.pick([[], ["geotechnical"], ["laboratory", "cpt"], None, ["x"]]),
            "start_date": g.date(raw), "contract_value": g.pick([None, 0, g.money(raw, 2e9)])}


def gen_pbd_record(g: Gen, raw: bool, rates: List[Dict[str, Any]], project_id: str) -> Dict[str, Any]:
    keys = [f["key"] for f in calc.DEFAULT_FACTORS]
    names = [f["factor"] for f in calc.DEFAULT_FACTORS]
    diff = []
    for _ in range(g.r.randint(0, 20)):
        row: Dict[str, Any] = {"score": g.pick([g.number(0, 7, raw, 1), 3.0, 1.0, 5.0])}
        if g.chance(0.7):
            row["key"] = g.pick(keys + ["gone", ""])
        if g.chance(0.4):
            row["factor"] = g.pick(names + ["Old factor", " region ZONE ", ""])
        if g.chance(0.3):
            row["note"] = g.pick(["catatan", "", None])
        diff.append(row)
    costs = []
    for _ in range(g.r.randint(0, 7)):
        row = {"section": g.pick([s for s, _ in calc.SECTIONS] + ["", None, "misc"]), "description": g.pick(["Line", "", None]),
               "qty": g.number(0, 100, raw, g.pick([0, 1])), "unit": g.pick(["m", "", "ls"])}
        if g.chance(0.6):
            row["days"] = g.number(0, 30, raw, 1)
        if g.chance(0.8):
            row["unit_cost"] = g.money(raw, 2e7)
        if rates and g.chance(0.5):
            row["rate_id"] = g.pick(rates)["id"]
        elif g.chance(0.1):
            row["rate_id"] = g.pick(["", "0123456789abcdef"])
        costs.append(row)
    rec: Dict[str, Any] = {"id": g.id(), "number": "PBD-1", "date": g.date(False), "project_id": project_id, "difficulty": diff, "costs": costs,
                           "scope": g.pick(["full", "partial", ""]), "services": g.pick([[], ["geotechnical"]]),
                           "rounding": g.pick(["1000", "10000", "100000", "1000000", "", None] + (["0", 500, True] if raw else [])),
                           "conversion": g.pick(["spread", "separate", "", None]),
                           "cost_reference": g.pick(["", "ahsp", "consultancy", None]),
                           "wf_status": g.pick(["draft", "approved", "submitted", None])}
    for key, lo, hi in (("margin_pct", 0, 60), ("tax_pct", 0, 12), ("risk_pct_override", 0, 20), ("duration_weeks", 0, 30)):
        if g.chance(0.6):
            rec[key] = g.number(lo, hi, raw, 1 if g.chance(0.5) else 0)
    for key in ("province", "zone", "location"):
        if g.chance(0.3):
            rec[key] = g.pick({"province": ["JT", "PS", "", "XX"], "zone": [z[0] for z in calc.ZONES] + ["", "Q"],
                               "location": ["Site", ""]}[key])
    return rec


def gen_work_plan(g: Gen, raw: bool) -> Dict[str, Any]:
    acts = []
    for _ in range(g.r.randint(0, 5)):
        s = g.r.randint(1, 8)
        a: Dict[str, Any] = {"activity": g.pick(["Drilling", "", "Lab"]), "start_week": g.pick([s, float(s), str(s)] if raw else [float(s)])}
        if g.chance(0.85):
            a["end_week"] = float(s + g.r.randint(-1 if g.chance(0.05) else 0, 6))
        if g.chance(0.8):
            a["weight_pct"] = g.number(0, 60, raw, g.pick([0, 5]))
        if g.chance(0.3):
            a["progress_pct"] = g.number(0, 100, raw)
        acts.append(a)
    weeks = []
    used = set()
    planned_rows = g.chance(0.3)
    for _ in range(g.r.randint(0, 10)):
        k = g.r.randint(1, 12)
        if k in used and not g.chance(0.05):
            continue
        used.add(k)
        w: Dict[str, Any] = {"week": float(k) if not raw else g.pick([k, float(k), str(k)])}
        for key, hi, p in (("budget_plan", 3e7, 0.7), ("drawdown", 3e7, 0.4), ("realised", 3e7, 0.5), ("actual_pct", 40, 0.5),
                           ("planned_pct", 40, 0.8 if planned_rows else 0.0)):
            if g.chance(p):
                w[key] = g.number(0, hi, raw, 1000 if hi > 100 else 0)
        if g.chance(0.2):
            w["notes"] = g.pick(["ok", ""])
        weeks.append(w)
    return {"id": g.id(), "number": "WP-1", "date": g.date(False), "updated_at": g.pick(["2026-10-01T00:00:00", "2026-10-02T00:00:00"]),
            "project_id": g.id(), "start_date": g.pick([g.date(raw), "", None]), "activities": acts, "weeks": weeks,
            "wf_status": g.pick(["draft", "approved"])}


def gen_invoice(g: Gen, raw: bool, project_ids: List[str]) -> Dict[str, Any]:
    total = g.money(False, 5e7)
    paid = g.pick([0.0, total, round(total / 2, 0)])
    inv: Dict[str, Any] = {"id": g.id(), "number": g.pick(["INV-1", None]), "project_id": g.pick(project_ids + ["", None]),
                           "status": g.pick(["sent", "sent", "draft", "cancelled"]), "date": g.date(raw),
                           "total": total, "paid": paid, "outstanding": g.pick([total - paid, 0.0, total]),
                           "payment_status": g.pick(["paid", "unpaid", "partial", "overdue", ""]),
                           "payments": [{"date": g.date(raw), "amount": 1.0} for _ in range(g.r.randint(0, 2))],
                           "collection_notes": g.pick([[], [{"note": "a"}], None, [{"note": "a"}, {"note": "b"}]])}
    if g.chance(0.6):
        inv["due_date"] = g.date(raw)
    if g.chance(0.2):
        inv["term"] = "Termin 1"
    return inv


def gen_guarantee(g: Gen, raw: bool) -> Dict[str, Any]:
    rec: Dict[str, Any] = {"id": g.id(), "number": "BG-1", "type": g.pick(["performance", "advance", "skbdn", "bid", "maintenance"]),
                           "status": g.pick(["requested", "issued", "released", "claimed", "cancelled"]),
                           "project_id": g.id(), "direction": g.pick(["", "issued", "received", None])}
    for key, hi in (("required_pct", 10), ("amount", 5e8), ("fee_pct", 3), ("collateral_pct", 20)):
        if g.chance(0.6):
            rec[key] = g.number(0, hi, raw, 1000 if hi > 100 else 0)
    for key in ("issue_date", "expiry_date"):
        if g.chance(0.7):
            rec[key] = g.date(raw)
    if g.chance(0.2):
        rec["beneficiary"] = "Someone"
    return rec


def cases(n: int, seed: int) -> List[Dict[str, Any]]:
    g = Gen(seed)
    out: List[Dict[str, Any]] = []

    def add(fn: str, inp: Dict[str, Any]) -> None:
        out.append({"fn": fn, "input": inp, **run(FUNCS[fn], inp)})

    # The inputs of the Python unit tests.
    scores = [{"key": f["key"], "factor": f["factor"], "score": 5 if f["key"] == "zone" else 3} for f in calc.DEFAULT_FACTORS]
    add("difficulty", {"rows": scores, "zone": "C"})
    add("difficulty", {"rows": [{"key": f["key"], "score": 2 if i < 8 else 3} for i, f in enumerate(calc.DEFAULT_FACTORS)], "zone": ""})
    weights = {"difficulty_factors": [{"key": f["key"], "factor": f["factor"], "weight": 3 if f["key"] == "zone" else 1}
                                      for f in calc.DEFAULT_FACTORS], "risk_premium_table": [{"index": 2, "premium_pct": 9}]}
    add("difficulty", {"rows": [{"key": f["key"], "score": 1} for f in calc.DEFAULT_FACTORS], "settings": weights, "zone": "N"})
    add("difficulty", {"rows": [], "zone": ""})
    add("config", {"settings": None})
    add("config", {"settings": weights})
    add("approval_level", {"value": 500_000, "settings": {"approval_limits": [{"up_to": 1_000_000, "level": "Manager"}]}})
    add("approval_level", {"value": 3e9, "settings": None})
    add("approval_level", {"value": 2e10, "settings": None})
    rates = [{"id": "r1", "description": "Drilling", "unit": "m", "min_price": 600000}]
    pbd = {"id": "x", "number": "PBD-1", "project_id": "p", "risk_premium_pct": 11, "margin_pct": 30, "tax_pct": 11,
           "conversion": "separate", "costs": [
               {"section": "work", "rate_id": "r1", "description": "Drilling", "qty": 60, "unit_cost": 400000},
               {"section": "accommodation", "description": "Accommodation", "qty": 5, "days": 20, "unit_cost": 150000}]}
    add("quotation_from_pbd", {"pbd": pbd, "rates": rates, "client": {"pricing_tier": "internal"}, "today": "2026-10-01"})
    add("quotation_from_pbd", {"pbd": {**pbd, "conversion": "spread"}, "rates": rates, "client": None, "today": "2026-10-01"})
    add("quotation_from_pbd", {"pbd": {**pbd, "costs": [{"section": "other", "description": "x", "qty": 1}]}, "rates": rates,
                               "client": None, "today": "2026-10-01"})
    for args in ((100_000_000, 50, 47, 50_000_000, 0.9), (50_000_000, 60, 50, 31_000_000, 0.8), (10_000_000, 80, 60, 10_000_000, 0.9),
                 (100_000_000, 30, 30, 0, 0.9), (50_000_000.0, 60.0, 50.0, 31_000_000.0, 0.9)):
        # work_plan_compute passes floats (the Rust function takes f64)
        add("earned_value", dict(zip(("bac", "planned", "actual", "ac", "warning"), map(float, args))))
    add("weeks_from_gantt", {"activities": [{"activity": "x", "start_week": 1, "end_week": 3, "weight_pct": 100}], "budget": 1_000_000})
    add("weeks_from_gantt", {"activities": [{"activity": "Drilling", "start_week": 1, "end_week": 2, "weight_pct": 40},
                                            {"activity": "Lab", "start_week": 2, "end_week": 4, "weight_pct": 60}], "budget": 50_000_000})
    for bad in ([{"start_week": "2.5"}], [{"start_week": 3, "end_week": 2}], [{"start_week": 0}], [{"start_week": -1, "end_week": 1}],
                [{"start_week": 0, "end_week": 2, "weight_pct": 50}], [{"start_week": "x"}], [{"start_week": " 2 ", "weight_pct": "10"}],
                [{"start_week": 2, "end_week": 0}], [{"start_week": 2.7, "end_week": 2.9, "weight_pct": 30}], []):
        add("weeks_from_gantt", {"activities": bad, "budget": g.pick([None, 0.0, 1e6, 12345.0])})
    for exp, st in (("2026-11-10", "issued"), ("2026-10-25", "issued"), ("2027-01-10", "issued"), ("2026-10-25", "released")):
        add("expiry_status", {"record": {"status": st, "expiry_date": exp}, "days": 30, "today": "2026-10-26"})
    projects_cv = [{"id": "a", "status": "tender", "contract_value": 5e8}, {"id": "b", "status": "ongoing", "contract_value": 3e8},
                   {"id": "c", "status": "completed", "contract_value": 9e8}]
    contracts_cv = [{"project_id": "c", "kind": "contract", "status": "signed", "value": 1e9},
                    {"project_id": "c", "kind": "spmk", "status": "signed", "value": 1e9}]
    add("contract_values", {"projects": projects_cv, "contracts": contracts_cv})
    ecl_inv = [{"id": i, "number": i, "project_id": "p", "status": "sent", "date": d, "due_date": due, "total": a, "paid": 0, "outstanding": a}
               for i, d, due, a in (("a", "2026-10-01", "2026-10-31", 10_000_000), ("b", "2026-08-01", "2026-09-15", 10_000_000),
                                    ("c", "2026-03-01", "2026-04-01", 10_000_000), ("d", "2025-01-01", "2025-02-01", 4_000_000))]
    for st in (None, {"ecl_rates": [{"bucket": "d181_360", "rate_pct": 40}]}):
        add("receivables", {"invoices": ecl_inv, "projects": [{"id": "p", "client_id": "c", "name": "P"}],
                            "clients": [{"id": "c", "name": "C"}], "settings": st, "today": "2026-10-26"})
    add("receivables", {"invoices": [], "projects": [], "clients": [], "settings": None, "today": "2026-10-26"})

    # Random cases.
    for i in range(n):
        raw = g.chance(0.4)
        settings = gen_settings(g, raw)
        rates_ = gen_rates(g, raw)
        clients = [{"id": g.id(), "name": g.pick(["Klien", "", "Dinas"]), "type": g.pick(["government", "private", None]),
                    "pricing_tier": g.pick(["client", "internal", "", None]), "since_year": g.pick([None, 2019, "2020", 0])}
                   for _ in range(g.r.randint(1, 3))]
        projects = [gen_project(g, raw, g.pick(clients)["id"]) for _ in range(g.r.randint(1, 4))]
        pids = [p["id"] for p in projects]
        kind = i % 10
        if kind == 0:
            add("difficulty", {"rows": gen_pbd_record(g, raw, rates_, pids[0])["difficulty"], "settings": settings,
                               "zone": g.pick([z[0] for z in calc.ZONES] + ["", "Q"])})
            add("config", {"settings": settings})
            add("approval_level", {"value": g.pick([None, 0, g.number(0, 2e10, False, 1e6)]), "settings": settings})
        elif kind in (1, 2):
            rec = gen_pbd_record(g, raw, rates_, pids[0])
            add("pbd_compute", {"record": rec, "rates": rates_, "settings": settings, "project": g.pick(projects + [None, {}]),
                                "client": g.pick(clients + [None])})
            pbd_ok = copy.deepcopy(rec)
            try:
                calc.pbd_compute(pbd_ok, _rates({"rates": rates_}), settings, None, None)
            except Exception:  # noqa: BLE001
                pass
            add("quotation_from_pbd", {"pbd": pbd_ok, "rates": rates_, "client": g.pick(clients + [None]),
                                       "today": g.pick([TODAY, "2026-02-30", "9999-12-20"])})
        elif kind == 3:
            pbd_rec = gen_pbd_record(g, raw, rates_, pids[0])
            try:
                calc.pbd_compute(pbd_rec, _rates({"rates": rates_}), settings, None, None)
            except Exception:  # noqa: BLE001
                pass
            terms = [{"name": g.pick(["DP", "", None]), "percent": g.number(0, 60, raw, g.pick([0, 10])), "condition": g.pick(["", "x"])}
                     for _ in range(g.r.randint(0, 4))]
            rec = {"id": g.id(), "date": TODAY, "project_id": g.pick(pids + [""]), "payment_terms": terms,
                   "start_date": g.date(raw), "end_date": g.date(raw)}
            for key in ("decided_price", "price_max", "location", "procurement"):
                if g.chance(0.5):
                    rec[key] = g.money(raw, 2e8) if "price" in key else g.pick(["x", ""])
            add("client_decision_compute", {"record": rec, "pbd": g.pick([pbd_rec, None, {}]), "project": g.pick(projects + [None]),
                                            "settings": settings})
        elif kind in (4, 5):
            pbd_rec = gen_pbd_record(g, False, rates_, pids[0])
            try:
                calc.pbd_compute(pbd_rec, _rates({"rates": rates_}), settings, None, None)
            except Exception:  # noqa: BLE001
                pass
            add("work_plan_compute", {"record": gen_work_plan(g, raw), "pbd": g.pick([pbd_rec, None]), "settings": settings})
            add("earned_value", {"bac": g.money(False, 1e9), "planned": g.number(0, 100, False), "actual": g.number(0, 100, False),
                                 "ac": g.pick([0.0, g.money(False, 1e9)]), "warning": g.number(0.5, 1, False)})
            acts = gen_work_plan(g, True)["activities"]
            add("weeks_from_gantt", {"activities": acts, "budget": g.pick([None, 0.0, g.money(False, 1e9)])})
        elif kind == 6:
            contract = g.pick([None, {"value": g.money(raw, 2e9), "end_date": g.date(raw)}, {}])
            add("guarantee_compute", {"record": gen_guarantee(g, raw), "contract": contract, "client": g.pick(clients + [None, {}]),
                                      "settings": settings, "today": TODAY})
            add("expiry_status", {"record": gen_guarantee(g, raw), "days": g.r.randint(0, 60), "today": TODAY})
        elif kind in (7, 8):
            invoices = [gen_invoice(g, raw, pids) for _ in range(g.r.randint(0, 8))]
            contracts = [{"id": g.id(), "project_id": g.pick(pids + [""]), "kind": g.pick(["contract", "spk", "", None, "spmk", "subcontract"]),
                          "status": g.pick(["signed", "amended", "closed", "draft"]), "value": g.pick([None, g.money(raw, 2e9)])}
                         for _ in range(g.r.randint(0, 4))]
            add("receivables", {"invoices": invoices, "projects": projects, "clients": clients, "settings": settings,
                                "today": g.pick([TODAY, "2027-06-01"]), "client_id": g.pick([None, "", clients[0]["id"]])})
            add("contract_values", {"projects": projects, "contracts": contracts})
            plans = [gen_work_plan(g, False) for _ in range(g.r.randint(0, 3))]
            for p in plans:
                p["project_id"] = g.pick(pids)
                p["actual_to_date"] = g.pick([None, g.number(0, 100, False)])
            pbds = [gen_pbd_record(g, False, rates_, g.pick(pids)) for _ in range(g.r.randint(0, 2))]
            add("client_card", {"client": g.pick(clients), "projects": projects, "contracts": contracts, "invoices": invoices,
                                "plans": plans, "pbds": pbds, "quotes": [{"id": g.id(), "project_id": g.pick(pids), "status": "sent", "total": 5.0}],
                                "decisions": [], "clients": clients, "settings": settings, "today": TODAY})
        else:
            invoices = [gen_invoice(g, False, pids) for _ in range(g.r.randint(0, 6))]
            pbds = []
            for _ in range(g.r.randint(0, 3)):
                p = gen_pbd_record(g, False, rates_, g.pick(pids))
                try:
                    calc.pbd_compute(p, _rates({"rates": rates_}), settings, None, None)
                except Exception:  # noqa: BLE001
                    pass
                pbds.append(p)
            plans = [gen_work_plan(g, False) for _ in range(g.r.randint(0, 3))]
            for p in plans:
                p["project_id"] = g.pick(pids)
                p["pbd_id"] = g.pick([x["id"] for x in pbds] + ["", None])
            data = {"projects": projects, "clients": clients, "invoices": invoices, "pbd": pbds, "work_plans": plans,
                    "contracts": [{"id": g.id(), "project_id": g.pick(pids), "kind": g.pick(["contract", "subcontract", None]),
                                   "status": g.pick(["signed", "draft"]), "value": g.money(False, 2e9)} for _ in range(g.r.randint(0, 3))],
                    "client_decisions": [{"id": g.id(), "wf_status": g.pick(["approved", None]), "decided_price": g.money(False)}],
                    "quotes": [{"id": g.id(), "status": g.pick(["sent", ""]), "total": g.money(False)}],
                    "guarantees": [gen_guarantee(g, False) for _ in range(g.r.randint(0, 3))]}
            add("overview", {"data": data, "settings": settings, "today": g.pick([TODAY, "2027-02-01"])})
    return out


def main() -> None:
    ap = argparse.ArgumentParser()
    ap.add_argument("--no-run", action="store_true")
    ap.add_argument("--cases", type=int, default=150)
    ap.add_argument("--seed", type=int, default=7)
    ap.add_argument("--out", default=FIXTURE)
    args = ap.parse_args()
    data = cases(args.cases, args.seed)
    with open(args.out, "w", encoding="utf-8") as fh:
        json.dump(data, fh, ensure_ascii=False, separators=(",", ":"))
    kinds: Dict[str, int] = {}
    for c in data:
        tag = next(k for k in ("ok", "error", "crash") if k in c)
        kinds[f"{c['fn']}:{tag}"] = kinds.get(f"{c['fn']}:{tag}", 0) + 1
    print(f"{len(data)} cases -> {args.out}")
    print(json.dumps(dict(sorted(kinds.items())), indent=1))
    if not args.no_run:
        env = dict(os.environ, ERP_COMMERCIAL_FIXTURES=args.out)
        subprocess.run(["cargo", "test", "-j", "2", "--test", "erp_commercial_diff"], cwd=os.path.join(ROOT, "server"), env=env, check=True)


if __name__ == "__main__":
    main()
