"""Differential fixtures for the Rust port of the engineering analyses.

Runs the Python functions of backend/app/engineering.py, eng_wall.py and eng_slope.py on the
interface defaults (frontend/src/tabs/Analyses*.tsx, analysis_runner.py), on published examples,
on edge inputs and on seeded random inputs, and writes every input with the Python result (or
the error message) to server/tests/fixtures/eng_diff.json. The Rust test server/tests/diff_eng.rs
runs the same inputs through the Rust functions and compares the results.

Run from the repository root:  python3 server/tools/diff_eng.py

Non-finite floats are written as {"$f": "nan" | "inf" | "-inf"} in the inputs and as the strings
the server sends ("nan", "inf", "-inf") in the results. The slope search runs its three
refinement passes without the wall-clock limit so the fixture does not depend on the machine.
"""
from __future__ import annotations

import json
import math
import random
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT))

from backend.app import eng_slope, eng_wall, engineering as eng  # noqa: E402

eng_slope.SEARCH_BUDGET_S = 1e9

OUT = ROOT / "server" / "tests" / "fixtures" / "eng_diff.json"
CASES: list[dict] = []


def _decode(value):
    if isinstance(value, dict):
        if set(value) == {"$f"}:
            return float(value["$f"])
        return {k: _decode(v) for k, v in value.items()}
    if isinstance(value, list):
        return [_decode(v) for v in value]
    return value


def _safe(value):
    if isinstance(value, float) and not math.isfinite(value):
        return str(value)
    if isinstance(value, dict):
        return {k: _safe(v) for k, v in value.items()}
    if isinstance(value, (list, tuple)):
        return [_safe(v) for v in value]
    return value


def NAN():
    return {"$f": "nan"}


def INF():
    return {"$f": "inf"}


def run(fn: str, args: dict, call) -> None:
    case = {"name": f"{fn} #{sum(1 for c in CASES if c['fn'] == fn) + 1}", "fn": fn, "args": args}
    try:
        case["ok"] = _safe(call(_decode(args)))
    except (ValueError, ZeroDivisionError) as exc:  # CalcError is a ValueError
        case["error"] = str(exc) or "The data cannot be calculated"
    CASES.append(case)


# --------------------------------------------------------------------------- engineering.py

def factors(a):
    return eng.bearing_capacity_factors(a["phi_deg"])


def bearing(a):
    return eng.bearing_capacity_shallow(**a)


def pile(a):
    return eng.pile_capacity_decourt(**a)


def profile(a):
    return eng.pile_capacity_profile(**a)


def settlement(a):
    return eng.consolidation_settlement(**a)


def liquefaction(a):
    return eng.liquefaction_spt(**a)


for phi in [0, 0.5, 1, 10, 15, 20, 25, 28, 30, 32.5, 35, 40, 45, 49.9, 50, -1, 50.1, NAN(), INF()]:
    run("bearing_capacity_factors", {"phi_deg": phi}, factors)

UI_BEARING = {"B": 2.0, "L": 2.0, "Df": 1.5, "c": 0.0, "phi_deg": 30.0, "gamma": 18.0, "gamma_sat": 19.0,
              "gw_depth": None, "fs": 3.0}
run("bearing_capacity_shallow", UI_BEARING, bearing)
for extra in [
    {"L": None}, {"gw_depth": 0.0}, {"gw_depth": 1.0}, {"gw_depth": 1.5}, {"gw_depth": 2.5}, {"gw_depth": 3.5},
    {"gw_depth": 10.0}, {"gamma_sat": None, "gw_depth": 1.0}, {"c": 25.0, "phi_deg": 0.0}, {"c": 10.0},
    {"phi_deg": 45.0}, {"phi_deg": 20.0}, {"Df": 4.0}, {"Df": 0.0}, {"L": 6.0}, {"fs": 2.5}, {"B": 1.0, "L": None, "Df": 2.0},
    {"B": 2.0, "L": 2.0 + 5e-10}, {"phi_deg": 25.0, "c": 0.0, "L": None},
    # invalid inputs (Python test_bearing_invalid and more)
    {"B": -1.0}, {"B": 0.0}, {"L": 1.0}, {"Df": -0.5}, {"c": -5.0}, {"phi_deg": 55.0}, {"phi_deg": -1.0},
    {"gamma": 0.0}, {"fs": 0.5}, {"gw_depth": -1.0}, {"gamma_sat": 9.0}, {"gamma_sat": 9.81},
    {"gamma_sat": None, "gamma": 8.0}, {"c": 0.0, "phi_deg": 0.0}, {"B": NAN()}, {"L": INF()}, {"fs": NAN()},
]:
    run("bearing_capacity_shallow", {**UI_BEARING, **extra}, bearing)
# bearing table defaults: B_list 1 1.5 2 2.5 3, Df_list 1 1.5 2, L/B 1 and a strip (L/B >= 50)
for df in (1.0, 1.5, 2.0):
    for b in (1.0, 1.5, 2.0, 2.5, 3.0):
        for ratio in (1.0, 100.0):
            run("bearing_capacity_shallow", {**UI_BEARING, "B": b, "L": b * ratio if ratio < 50 else None, "Df": df}, bearing)

rng = random.Random(20261202)
for _ in range(150):
    b = round(rng.uniform(0.5, 4.0), 2)
    args = {"B": b, "L": rng.choice([None, b, round(b * rng.uniform(1, 4), 2)]), "Df": round(rng.uniform(0, 4), 2),
            "c": rng.choice([0.0, round(rng.uniform(0, 80), 1)]), "phi_deg": rng.choice([0.0, round(rng.uniform(0, 50), 1)]),
            "gamma": round(rng.uniform(14, 22), 1), "gw_depth": rng.choice([None, round(rng.uniform(0, 6), 2)]),
            "gamma_sat": rng.choice([None, round(rng.uniform(17, 23), 1)]), "fs": rng.choice([2.0, 2.5, 3.0])}
    run("bearing_capacity_shallow", args, bearing)


def spt_profile(step=1.5, deepest=30.0, seed=1, cap=60):
    r = random.Random(seed)
    out, d = [], step
    while d <= deepest + 1e-9:
        out.append({"depth": round(d, 2), "n": r.randint(1, cap)})
        d += step
    return out


LAYERS_A = [{"top": 0, "base": 3, "uscs": "CL"}, {"top": 3, "base": 7.5, "uscs": "ML"}, {"top": 7.5, "base": 12, "uscs": "SM"},
            {"top": 12, "base": 18, "uscs": "SP-SM"}, {"top": 18, "base": 24, "uscs": "CH"}, {"top": 24, "base": 32, "uscs": "GW"}]
LAYERS_B = [{"top": 0, "base": 4, "uscs": "MH"}, {"top": 4, "base": 9, "uscs": "XX"}, {"top": 9, "base": 15, "uscs": ""},
            {"top": 15, "base": 22, "uscs": " sc / sm "}]
SPT_A = spt_profile()
SPT_B = [{"depth": 1.0 + i, "n": n} for i, n in enumerate([2, 4, 3, 6, 8, 12, 15, 11, 20, 24, 31, 45, 52, 60])]
UI_PILE = {"diameter": 0.6, "length": 20.0, "spt": SPT_A, "layers": LAYERS_A, "pile_type": "bored", "fs_shaft": 2.5, "fs_tip": 2.5}
run("pile_capacity_decourt", UI_PILE, pile)
run("pile_capacity_profile", {k: v for k, v in UI_PILE.items() if k != "length"}, profile)
for extra in [
    {"pile_type": "driven"}, {"pile_type": " Bored "}, {"length": 5.0}, {"length": 12.25}, {"length": 30.0}, {"length": 31.0},
    {"length": 31.5}, {"diameter": 1.2}, {"diameter": 0.3, "length": 0.2}, {"diameter": 5.0}, {"diameter": 5.5},
    {"spt": SPT_B, "layers": LAYERS_B, "length": 14.0}, {"spt": SPT_B, "layers": LAYERS_B, "length": 9.5, "pile_type": "driven"},
    {"spt": SPT_B, "layers": LAYERS_B, "length": 3.0}, {"spt": SPT_B, "layers": [{"top": 0, "base": 5, "uscs": "SP"}], "length": 10.0},
    {"spt": [{"depth": 1.5, "n": 12}, {"depth": 3.0, "n": 12}, {"depth": 4.5, "n": 12}, {"depth": 6.0, "n": 12}, {"depth": 7.5, "n": 12},
             {"depth": 9.0, "n": 30}], "layers": [{"top": 0, "base": 15, "uscs": "SP"}], "length": 8.5, "diameter": 0.3},
    {"spt": [{"depth": 5, "n": 10}], "length": 4.0}, {"fs_shaft": 3.0, "fs_tip": 2.0},
    # invalid
    {"pile_type": "screw"}, {"spt": []}, {"layers": []}, {"fs_tip": 0.0}, {"spt": [{"depth": -1, "n": 5}]},
    {"spt": [{"depth": 1, "n": -5}]}, {"spt": [{"depth": "1", "n": 5}]}, {"spt": [{"depth": 1, "n": True}]},
    {"spt": [{"depth": 1, "n": 5}, {"depth": 1.0000000001, "n": 6}]}, {"spt": "x"}, {"spt": [5]},
    {"layers": [{"top": 5, "base": 2, "uscs": "SP"}]}, {"layers": [{"top": 0, "base": 40, "uscs": 5}]}, {"layers": ["x"]},
    {"diameter": -0.4}, {"length": 0.0}, {"length": NAN()},
]:
    args = {**UI_PILE, **extra}
    run("pile_capacity_decourt", args, pile)
    run("pile_capacity_profile", {k: v for k, v in args.items() if k != "length"}, profile)
for seed in range(2, 22):
    r = random.Random(seed)
    spt = spt_profile(step=r.choice([1.0, 1.5, 2.0, 2.5]), deepest=r.uniform(6, 30), seed=seed, cap=r.choice([30, 60]))
    layers, top = [], 0.0
    while top < 33:
        base = round(top + r.uniform(1, 8), 2)
        layers.append({"top": top, "base": base, "uscs": r.choice(["CL", "CH", "ML", "MH", "SM", "SP", "SW-SM", "GP", "OH", "PT", "XX", "", "cl-ml"])})
        top = base
    args = {"diameter": r.choice([0.3, 0.4, 0.6, 0.8, 1.0, 1.5]), "length": round(r.uniform(2, spt[-1]["depth"] + 1), 2),
            "spt": spt, "layers": layers, "pile_type": r.choice(["driven", "bored"]), "fs_shaft": 2.5, "fs_tip": r.choice([2.5, 3.0])}
    run("pile_capacity_decourt", args, pile)
    run("pile_capacity_profile", {k: v for k, v in args.items() if k != "length"}, profile)

# settlement: the UI defaults with layers as the form fills them from the strata (as numbers)
SET_LAYERS = [
    {"top": 0, "base": 1.5, "gamma": 18, "gamma_sat": 19, "Cc": 0, "e0": 0.6},
    {"top": 1.5, "base": 6, "gamma": 16, "gamma_sat": 17, "Cc": 0.35, "Cr": 0.06, "e0": 1.1, "sigma_p": 60, "uscs": "CH"},
    {"top": 6, "base": 9.5, "gamma": 16.5, "gamma_sat": 17.5, "Cc": 0.25, "e0": 0.9, "uscs": "CL"},
    {"top": 9.5, "base": 12, "gamma": 19, "gamma_sat": 20, "Cc": 0, "e0": 0.5, "uscs": "SP"},
]
UI_SET = {"layers": SET_LAYERS, "q": 100.0, "B": 2.0, "L": 2.0, "Df": 1.5, "gw_depth": None}
run("consolidation_settlement", UI_SET, settlement)
LAYERS_NC = [{"top": 0, "base": 2, "gamma": 18, "Cc": 0, "e0": 0.6}, {"top": 2, "base": 3, "gamma": 17, "Cc": 0.3, "e0": 1.0}]
for extra in [
    {"gw_depth": 1.0}, {"gw_depth": 0.0}, {"gw_depth": 5.0}, {"L": None}, {"L": 5.0}, {"Df": 0.0}, {"q": 0.0}, {"q": 400.0},
    {"layers": LAYERS_NC, "B": 2.0, "L": 2.0, "Df": 1.0},
    {"layers": [dict(LAYERS_NC[0]), dict(LAYERS_NC[1], sigma_p=200)], "Df": 1.0},
    {"layers": [dict(LAYERS_NC[0]), dict(LAYERS_NC[1], sigma_p=60, Cr=0.05)], "Df": 1.0},
    {"layers": [dict(LAYERS_NC[0]), dict(LAYERS_NC[1], sigma_p=20)], "Df": 1.0},
    {"layers": [dict(LAYERS_NC[0]), dict(LAYERS_NC[1], Cr=0.5)], "Df": 1.0},
    {"layers": [{"top": 0, "base": 10, "gamma": 17, "Cc": 0.3, "e0": 1.0}], "q": 80.0, "B": 2.0, "L": 3.0, "Df": 1.0},
    {"layers": [{"top": 0, "base": 2, "gamma": 18, "gamma_sat": 20, "Cc": 0.4, "e0": 1.2}], "q": 50.0, "B": 1.5, "L": None,
     "Df": 0.0, "gw_depth": 0.5},
    {"layers": [{"top": 0, "base": 2.5, "gamma": 18, "Cc": 0.4, "e0": 1.2, "gamma_sat": None, "Cr": None, "sigma_p": None}],
     "Df": 0.0, "gw_depth": 1.0},
    # invalid
    {"q": -10.0}, {"B": 0.0}, {"L": 1.0}, {"Df": 12.0}, {"gw_depth": -1.0},
    {"layers": [{"top": 1, "base": 3, "gamma": 18, "Cc": 0.3, "e0": 1}]},
    {"layers": [{"top": 0, "base": 1, "gamma": 18, "Cc": 0.3, "e0": 1}, {"top": 1.5, "base": 3, "gamma": 18, "Cc": 0.3, "e0": 1}]},
    {"layers": [{"top": 0, "base": 3, "gamma": 18, "Cc": -0.1, "e0": 1}]},
    {"layers": [{"top": 0, "base": 3, "gamma": 18, "Cc": 0.3, "e0": 0}]},
    {"layers": [{"top": 0, "base": 3, "gamma": 18, "Cc": 0.3, "e0": 1, "sigma_p": -5}]},
    {"layers": [{"top": 0, "base": 3, "gamma": 9, "Cc": 0.3, "e0": 1}], "gw_depth": 0.0, "Df": 0.0},
    {"layers": [{"top": "0", "base": "3", "gamma": "17", "Cc": "0.3", "e0": "1"}]},
    {"layers": [{"top": 0, "base": 3, "gamma": 17, "Cc": 0.3, "e0": 1, "Cr": ""}]},
    {"layers": [{"top": 0, "base": 3, "gamma": 17, "Cc": 0.3, "e0": 1, "uscs": 7}]},
    {"layers": [{"top": 0, "base": 3, "gamma": 17, "Cc": 0.3}]},
    {"layers": "abc"}, {"layers": [{"top": 0, "base": 3, "gamma": 17, "Cc": 11, "e0": 1}]},
]:
    run("consolidation_settlement", {**UI_SET, **extra}, settlement)

LIQ_LAYERS = [
    {"top": 0, "base": 2, "uscs": "CL", "gamma": 17.5},
    {"top": 2, "base": 6, "uscs": "SM", "fines": 18, "gamma": 18, "gamma_sat": 19},
    {"top": 6, "base": 9, "uscs": "SP"},
    {"top": 9, "base": 12, "uscs": "ML", "pi": 5},
    {"top": 12, "base": 15, "uscs": "CL-ML"},
    {"top": 15, "base": 18, "uscs": "SC", "pi": 9},
    {"top": 18, "base": 25, "uscs": "XX"},
]
LIQ_SPT = [{"depth": 1.5 * (i + 1), "n": n} for i, n in enumerate([3, 5, 6, 4, 9, 12, 7, 15, 18, 22, 30, 41, 8, 14, 50, 10])]
UI_LIQ = {"spt": LIQ_SPT, "layers": LIQ_LAYERS, "gw_depth": 1.2, "amax_g": 0.3, "magnitude": 7.5, "energy_ratio": 60.0,
          "borehole_diameter_mm": 100.0}
run("liquefaction_spt", UI_LIQ, liquefaction)
for extra in [
    {"gw_depth": 0.0}, {"gw_depth": 5.0}, {"amax_g": 0.1}, {"amax_g": 0.6}, {"magnitude": 6.0}, {"magnitude": 8.5},
    {"energy_ratio": 80.0}, {"borehole_diameter_mm": 60.0}, {"borehole_diameter_mm": 130.0}, {"borehole_diameter_mm": 180.0},
    {"borehole_diameter_mm": 250.0}, {"rod_extra_m": 0.0}, {"rod_extra_m": 3.0}, {"sampler_liners": True},
    {"layers": [{"top": 0, "base": 10, "uscs": "SP", "gamma": 18, "gamma_sat": 19}], "spt": [{"depth": 4, "n": 5}], "gw_depth": 1.0},
    {"layers": [{"top": 0, "base": 3, "uscs": "SM"}, {"top": 3, "base": 8, "uscs": "CH"}, {"top": 8, "base": 12, "uscs": "SM", "pi": 12},
                {"top": 12, "base": 25, "uscs": "SP"}],
     "spt": [{"depth": 1.5, "n": 4}, {"depth": 5, "n": 3}, {"depth": 10, "n": 5}, {"depth": 15, "n": 45}, {"depth": 22, "n": 5}],
     "gw_depth": 2.0},
    {"layers": [{"top": 0, "base": 25, "uscs": "SP"}], "spt": [{"depth": 25, "n": 5}]},
    {"layers": [{"top": 0, "base": 10, "uscs": "SP"}], "spt": [{"depth": 0, "n": 5}], "gw_depth": 0.0},
    # invalid
    {"amax_g": 0.0}, {"amax_g": -0.2}, {"amax_g": 2.5}, {"gw_depth": -1.0}, {"magnitude": 12.0}, {"energy_ratio": 0.0},
    {"borehole_diameter_mm": 0.0}, {"rod_extra_m": 11.0}, {"spt": [{"depth": 30, "n": 5}]},
    {"layers": [{"top": 0, "base": 25, "uscs": "SP", "fines": 120}]}, {"layers": [{"top": 1, "base": 25, "uscs": "SP"}]},
    {"layers": [{"top": 0, "base": 25, "uscs": "SP", "gamma_sat": 9}]}, {"layers": [{"top": 0, "base": 25, "uscs": "SP", "pi": "x"}]},
    {"layers": [{"top": 0, "base": 25, "uscs": "SP", "gamma": "18"}]},
]:
    run("liquefaction_spt", {**UI_LIQ, **extra}, liquefaction)
for seed in range(30, 70):
    r = random.Random(seed)
    layers, top = [], 0.0
    while top < 21:
        base = round(top + r.uniform(1, 6), 2)
        row = {"top": top, "base": base, "uscs": r.choice(["SP", "SM", "SC", "SW", "GP", "ML", "CL-ML", "CL", "MH", "XX", ""])}
        if r.random() < 0.5:
            row["fines"] = round(r.uniform(0, 80), 1)
        if r.random() < 0.3:
            row["pi"] = round(r.uniform(0, 20), 1)
        if r.random() < 0.5:
            row["gamma"] = round(r.uniform(15, 20), 1)
            row["gamma_sat"] = round(r.uniform(18, 21), 1)
        layers.append(row)
        top = base
    spt = spt_profile(step=r.choice([1.0, 1.5, 2.0]), deepest=min(top, 20.5), seed=seed, cap=r.choice([20, 45]))
    run("liquefaction_spt", {"spt": spt, "layers": layers, "gw_depth": round(r.uniform(0, 5), 2), "amax_g": round(r.uniform(0.05, 0.6), 3),
                             "magnitude": round(r.uniform(5.5, 8.5), 1), "energy_ratio": r.choice([45.0, 60.0, 75.0, 90.0]),
                             "borehole_diameter_mm": r.choice([66.0, 100.0, 120.0, 150.0, 200.0]),
                             "rod_extra_m": round(r.uniform(0, 3), 1)}, liquefaction)

for n in [0, 1, 5, 10, 15, 20, 25, 30, 35, 37.4, 37.5, 40, -1, NAN()]:
    run("crr_7p5_idriss_boulanger", {"n1_60cs": n}, lambda a: eng.crr_7p5_idriss_boulanger(a["n1_60cs"]))
    for m in [4.0, 5.5, 6.0, 7.5, 9.0, 9.5, 10.0]:
        run("msf_idriss_boulanger", {"n1_60cs": n, "magnitude": m}, lambda a: eng.msf_idriss_boulanger(a["n1_60cs"], a["magnitude"]))
for z in [0, 0.5, 3, 7.5, 12, 20, 34, 35, -0.1]:
    for m in [5.0, 7.5, 9.5, 3.0]:
        run("rd_idriss_boulanger", {"depth": z, "magnitude": m}, lambda a: eng.rd_idriss_boulanger(a["depth"], a["magnitude"]))
for s in ["CL", "cl-ml", "PT", "ML", "MH", "SM", "SC", "SP", "SW", "GW", "GP", "GM", "GC", "SP-SM", "GW-GC", "??", "", None,
          " sp / sm ", "S", "SMM", "OH", "CX", "-SM", "ml"]:
    run("decourt_soil_class", {"uscs": s}, lambda a: eng.decourt_soil_class(a["uscs"]))

# --------------------------------------------------------------------------- eng_wall.py

for phi in (20, 25, 30, 35, 40):
    for beta in (0, 5, 10, 19.9, 25, 45):
        run("rankine_ka", {"phi": phi, "beta": beta}, lambda a: eng_wall.rankine_ka(a["phi"], a["beta"]))
    run("rankine_kp", {"phi": phi}, lambda a: eng_wall.rankine_kp(a["phi"]))
    for c, sv in ((0, 50), (10, 50), (10, 0), (0, 0), (25, 5), (5, 300)):
        for beta in (0, 10):
            run("mazindrani_ka", {"phi": phi, "beta": beta, "c": c, "sigma_v": sv},
                lambda a: eng_wall.mazindrani_ka(a["phi"], a["beta"], a["c"], a["sigma_v"]))
    for delta, theta, alpha, kh, kv in ((20, 0, 0, 0, 0), (21.33, 15, 0, 0, 0), (15, 10, 10, 0, 0), (17.5, 0, 5, 0.2, 0),
                                        (22, 8, 0, 0.15, 0.05), (10, 0, 0, 0.3, -0.1), (0, 5, 5, 0.6, 0.2), (10, 0, 0, 0.1, 1.0)):
        run("mononobe_okabe_kae", {"phi": phi, "delta": delta, "theta": theta, "alpha": alpha, "kh": kh, "kv": kv},
            lambda a: eng_wall.mononobe_okabe_kae(a["phi"], a["delta"], a["theta"], a["alpha"], a["kh"], a["kv"]))
for c, phi, gamma, depth, b_eff, incl in ((40, 20, 19, 1.5, 3.2, 16.0), (0, 30, 18, 1.0, 2.0, 0.0), (25, 0, 18, 1.0, 2.0, 10.0),
                                          (0, 10, 18, 3.0, 1.0, 12.0), (5, 35, 20, 0.0, 4.0, 40.0)):
    run("base_bearing", {"c": c, "phi_deg": phi, "gamma": gamma, "depth": depth, "b_eff": b_eff, "incl_deg": incl},
        lambda a: eng_wall.base_bearing(**a))

UI_WALL = {"method": "rankine", "wall_type": "cantilever", "H": "6.7", "toe": "0.7", "heel": "2.6", "t_top": "0.5", "t_bot": "0.7",
           "back_batter": "0", "D_base": "0.7", "gamma_c": "23.58", "gamma": "18", "gamma_sat": "", "phi": "30", "c": "0", "beta": "10",
           "delta": "", "q": "0", "gw": "", "found_phi": "20", "found_c": "40", "found_gamma": "19", "D_front": "1.5", "q_allow": "",
           "passive": "yes", "kh": "0", "kv": "0", "fs_ot": "2", "fs_sl": "1.5", "fs_bc": "3", "fs_ot_eq": "1.5", "fs_sl_eq": "1.1",
           "fs_bc_eq": "2"}
DAS_WALL = dict(H=6.7, toe=0.7, heel=2.6, t_top=0.5, t_bot=0.7, D_base=0.7, gamma_c=23.58, gamma=18, phi=30, c=0, beta=10,
                found_phi=20, found_c=40, found_gamma=19, D_front=1.5, passive="yes")
GRAVITY = {"method": "coulomb", "wall_type": "gravity", "heel": 0.0, "t_top": 0.6, "t_bot": 2.4, "back_batter": 0.8, "toe": 0.6, "beta": 0}
run("wall.analyse", UI_WALL, eng_wall.analyse)
run("wall.analyse", DAS_WALL, eng_wall.analyse)
for extra in [
    {"passive": "no"}, {"beta": 0}, {"beta": 0, "c": 10}, {"c": 10}, {"c": 30, "q": 15}, {"gw": 2.0}, {"gw": 0.0}, {"gw": 8.0},
    {"beta": 0, "gw": 2.0, "gamma_sat": 20}, {"q": 20}, {"kh": 0.15}, {"kh": 0.15, "kv": 0.1}, {"kv": -0.1}, {"kh": 0.2, "c": 10, "gw": 3},
    {"q_allow": 150}, {"q_allow": 250, "kh": 0.1}, GRAVITY, {**GRAVITY, "kh": 0.12}, {**GRAVITY, "gw": 3.0, "c": 5},
    {**GRAVITY, "delta": 10}, {"method": "coulomb"}, {"method": "coulomb", "beta": 15, "kh": 0.1}, {"wall_type": "gravity", "heel": 0},
    {"heel": 0.0, "toe": 0.0, "passive": "no"}, {"heel": 0.0, "toe": 3.0}, {"toe": 0, "heel": 5, "kh": 0.3},
    {"found_phi": 0, "found_c": 60}, {"found_phi": 35, "found_c": 0, "passive": "no"}, {"D_front": 0}, {"H": 12, "heel": 5, "toe": 1.5, "t_bot": 1.2},
    {"method": None, "passive": None, "wall_type": ""}, {"fs_ot": 3, "fs_sl_eq": 1.6},
    # invalid
    {"beta": 30}, {"kh": 0.5}, {"t_bot": 0.3}, {"H": "x"}, {"H": ""}, {"H": 0.2}, {"H": 0.8}, {"gamma_sat": 9}, {"method": "x"},
    {"delta": 31}, {"back_batter": 0.5}, {"found_phi": 0, "found_c": 0}, {"kv": 0.5}, {"fs_bc": 7}, {"gw": -1}, {"q_allow": 0.5},
    {"H": True}, {"toe": [1]}, {"gamma": "1,8e1"}, {"phi": "nan"},
]:
    run("wall.analyse", {**DAS_WALL, **extra}, eng_wall.analyse)
for seed in range(100, 160):
    r = random.Random(seed)
    t_top = round(r.uniform(0.2, 0.8), 2)
    batter = r.choice([0.0, round(r.uniform(0, 0.6), 2)])
    phi = round(r.uniform(22, 40), 1)
    args = {"method": r.choice(["rankine", "coulomb"]), "wall_type": r.choice(["cantilever", "gravity"]), "H": round(r.uniform(2, 10), 2),
            "toe": round(r.uniform(0, 2), 2), "heel": round(r.uniform(0, 5), 2), "t_top": t_top,
            "t_bot": round(t_top + batter + r.uniform(0, 1), 2), "back_batter": batter, "D_base": round(r.uniform(0.3, 1.0), 2),
            "gamma": round(r.uniform(16, 20), 1), "phi": phi, "c": r.choice([0, round(r.uniform(0, 20), 1)]),
            "beta": r.choice([0, round(r.uniform(0, phi - 5), 1)]), "q": r.choice([0, round(r.uniform(0, 30), 1)]),
            "gw": r.choice([None, round(r.uniform(0, 8), 2)]), "found_phi": round(r.uniform(0, 38), 1),
            "found_c": round(r.uniform(0, 60), 1), "found_gamma": round(r.uniform(17, 21), 1),
            "passive": r.choice(["yes", "no"]), "kh": r.choice([0, round(r.uniform(0, 0.3), 2)]),
            "kv": r.choice([0, 0, round(r.uniform(-0.1, 0.1), 2)]), "q_allow": r.choice([None, round(r.uniform(80, 400))])}
    run("wall.analyse", args, eng_wall.analyse)

# --------------------------------------------------------------------------- eng_slope.py

for args in [(10, 25, 18, 20, 20, 5, 1, 0), (0, 35, 18, 20, 30, 4, 0, 0), (0, 35, 18, 20, 30, 4, 0, 0.1), (5, 30, 18, 20, 26.57, 3, 0.5, 0),
             (20, 0, 17, 18, 45, 2, 0.3, 0.2), (0, 20, 18, 20, 40, 1, 1, 0.3)]:
    run("infinite_slope", dict(zip(("c", "phi_deg", "gamma", "gamma_sat", "beta_deg", "z", "m", "kh"), args)),
        lambda a: eng_slope.infinite_slope(**a))
for fs, seismic in ((1.6, False), (1.5, False), (1.3, False), (1.25, False), (1.1, False), (1.0, False), (0.9, False), (1.12, True),
                    (1.09, True)):
    run("classify", {"fs": fs, "seismic": seismic}, lambda a: eng_slope.classify(a["fs"], a["seismic"]))

UI_SLOPE = {"mode": "circular", "geometry": "simple", "H": "10", "beta": "26.57", "bench_w": "0", "bench_h": "",
            "surface": [{"x": "20", "y": "25"}, {"x": "30", "y": "25"}, {"x": "50", "y": "35"}, {"x": "70", "y": "35"}],
            "layers": [{"bottom": "", "gamma": "20", "gamma_sat": "", "c": "3", "phi": "19.6"}],
            "water": "none", "phreatic": [], "ru": "", "q": "0", "q_offset": "0", "kh": "0", "n_slices": "40", "depth_limit": "", "fs_req": "",
            "z": "3", "m": "0.5", "gamma": "18", "gamma_sat": "20", "c": "5", "phi": "30"}
run("slope.analyse", UI_SLOPE, eng_slope.analyse)
run("slope.analyse", {**UI_SLOPE, "mode": "infinite"}, eng_slope.analyse)
run("slope.analyse", {**UI_SLOPE, "geometry": "points"}, eng_slope.analyse)
ACADS_1A = {"mode": "circular", "geometry": "points",
            "surface": [{"x": 20, "y": 25}, {"x": 30, "y": 25}, {"x": 50, "y": 35}, {"x": 70, "y": 35}],
            "layers": [{"gamma": 20, "c": 3, "phi": 19.6}], "depth_limit": 10}
TWO = {"mode": "circular", "H": 10, "beta": 35, "bench_w": 3,
       "layers": [{"bottom": 5, "gamma": 18, "c": 10, "phi": 25}, {"gamma": 19, "c": 20, "phi": 28}]}
for args in [
    ACADS_1A, {**ACADS_1A, "n_slices": 30}, {**ACADS_1A, "surface": "20 25; 30 25\n50,35; 70 35"},
    {"mode": "circular", "H": 10, "beta": math.degrees(math.atan(0.5)), "layers": [{"gamma": 20, "c": 3, "phi": 19.6}], "depth_limit": 10},
    {"mode": "circular", "H": 10, "beta": 60, "layers": [{"gamma": 20, "c": 40, "phi": 0}]},
    {"mode": "circular", "H": 10, "beta": 30, "layers": [{"gamma": 20, "c": 0, "phi": 35}]},
    TWO, {**TWO, "water": "phreatic", "phreatic": [{"x": 0, "y": 0}, {"x": 30, "y": 6}, {"x": 60, "y": 7}]},
    {**TWO, "water": "ru", "ru": 0.3}, {**TWO, "q": 30}, {**TWO, "kh": 0.15, "q": 30, "water": "ru", "ru": 0.2},
    {**TWO, "q": 20, "q_offset": 2, "fs_req": 1.3}, {**TWO, "bench_h": 3}, {**TWO, "depth_limit": 2},
    {"mode": "circular", "H": 6, "beta": 45, "layers": [{"bottom": -2, "gamma": 17, "c": 15, "phi": 10}, {"bottom": -6, "gamma": 18, "c": 30, "phi": 0},
                                                     {"gamma": 20, "c": 5, "phi": 35}], "water": "phreatic", "phreatic": "0 -1; 15 3; 40 4"},
    {"mode": "infinite", "beta": 20, "z": 5, "m": 1, "gamma": 18, "gamma_sat": 20, "c": 10, "phi": 25},
    {"mode": "infinite", "beta": 30, "z": 4, "m": 0, "gamma": 18, "c": 0, "phi": 35, "kh": 0.1},
    {"mode": "infinite", "beta": 15, "z": 2, "m": 0.3, "gamma": 19, "gamma_sat": 21, "c": 8, "phi": 0, "fs_req": 1.25},
    # invalid
    {"mode": "circular", "H": 10, "beta": 30, "layers": []},
    {"mode": "circular", "H": 10, "beta": 30, "layers": [{"bottom": 2, "gamma": 18, "c": 5, "phi": 30}, {"bottom": 4, "gamma": 18, "c": 5, "phi": 30}]},
    {**ACADS_1A, "surface": [{"x": 0, "y": 10}, {"x": 10, "y": 0}, {"x": 20, "y": 0}]},
    {**ACADS_1A, "surface": [{"x": 0, "y": 10}, {"x": 0, "y": 0}, {"x": 20, "y": 0}]},
    {**ACADS_1A, "surface": [{"x": 0, "y": 10}, {"x": 5}, {"x": 20, "y": 0}]},
    {**ACADS_1A, "surface": [{"x": 0, "y": 0}, {"x": 5, "y": 5}]},
    {"mode": "circular", "H": 10, "beta": 30, "layers": [{"gamma": 18, "c": 0, "phi": 0}]},
    {"mode": "circular", "H": 10, "beta": 30}, {"mode": "x"}, {"mode": "infinite", "beta": 20, "z": 5, "gamma": 18, "c": 0, "phi": 0},
    {"mode": "circular", "H": 10, "beta": 30, "layers": [{"gamma": 18, "c": 5, "phi": 30}] * 6},
    {"mode": "circular", "H": 10, "beta": 30, "layers": [{"gamma": 18, "c": 5, "phi": 30}, {"gamma": 18, "c": 5, "phi": 30}]},
    {**TWO, "water": "phreatic", "phreatic": [{"x": 0, "y": 0}]}, {**TWO, "water": "ru"}, {**TWO, "n_slices": 20},
    {**TWO, "bench_h": 11}, {"mode": "circular", "H": 1, "beta": 10, "layers": [{"gamma": 18, "c": 5, "phi": 30}], "depth_limit": 0},
]:
    run("slope.analyse", args, eng_slope.analyse)
for seed in range(200, 216):
    r = random.Random(seed)
    nl = r.randint(1, 3)
    layers = []
    bottom = round(r.uniform(-1, 6), 1)
    for k in range(nl):
        row = {"gamma": round(r.uniform(16, 21), 1), "c": round(r.uniform(0, 25), 1), "phi": round(r.uniform(5, 35), 1)}
        if k < nl - 1:
            row["bottom"] = bottom
            bottom = round(bottom - r.uniform(1, 5), 1)
        layers.append(row)
    H = round(r.uniform(3, 20), 1)
    args = {"mode": "circular", "H": H, "beta": round(r.uniform(15, 60), 1), "layers": layers,
            "bench_w": r.choice([0, round(r.uniform(1, 4), 1)]), "q": r.choice([0, round(r.uniform(5, 40))]),
            "kh": r.choice([0, round(r.uniform(0.05, 0.25), 2)]), "n_slices": r.choice([30, 40, 50])}
    water = r.choice(["none", "ru", "phreatic"])
    if water == "ru":
        args.update(water="ru", ru=round(r.uniform(0.05, 0.5), 2))
    elif water == "phreatic":
        args.update(water="phreatic", phreatic=[{"x": 0, "y": round(r.uniform(-1, 1), 1)}, {"x": 200, "y": round(r.uniform(0, H * 0.7), 1)}])
    run("slope.analyse", args, eng_slope.analyse)

OUT.parent.mkdir(parents=True, exist_ok=True)
OUT.write_text(json.dumps({"cases": CASES}, ensure_ascii=False, separators=(",", ":")) + "\n", encoding="utf-8")
print(f"{len(CASES)} cases ({sum('error' in c for c in CASES)} errors) written to {OUT.relative_to(ROOT)}")
