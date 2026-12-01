"""Differential fixture for the borehole log modules (storage.py, models.py, details.py, ags.py,
ags_import.py).

Runs the same inputs through the Python modules and writes inputs and results to
``server/tests/fixtures/ags_diff.json``. The Rust test ``server/tests/ags_diff.rs`` runs them
through the Rust port and compares: the AGS4 export byte for byte, the import plan and the CSV
text exactly (key order and number formatting included), validation errors by type, location,
message and input.

Run from the repository root:  python3 server/tools/diff_ags.py
"""
from __future__ import annotations

import copy
import json
import os
import random
import sys
import tempfile
from datetime import date

ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))
sys.path.insert(0, ROOT)
os.environ["DATA_DIR"] = tempfile.mkdtemp(prefix="soilboring-diff-")
os.environ.setdefault("AUTH_TOKEN_SECRET", "diff-secret-" + "x" * 32)
os.environ["SOILBORING_TESTING"] = "1"
os.environ.pop("ORG_NAME", None)
for _name in ("DATABASE_URL", "POSTGRES_URL"):
    os.environ.pop(_name, None)

from pydantic import ValidationError  # noqa: E402

from backend.app import ags_import, details, docstore, storage  # noqa: E402
from backend.app.ags import AGSExportError, build_ags  # noqa: E402
from backend.app.models import Report, ReportUpdate  # noqa: E402
from backend.app.routers.boreholes import PhotoUpload  # noqa: E402

OUT = os.path.join(ROOT, "server", "tests", "fixtures", "ags_diff.json")
TODAY = date(2026, 3, 15)
rng = random.Random(20261202)


def dumps(value) -> str:
    return json.dumps(value, ensure_ascii=False, separators=(",", ":"))


def errors(exc: ValidationError):
    # Objects and lists in "input" (the whole model or row) are left out to keep the file small.
    return [{"type": e["type"], "loc": list(e["loc"]), "msg": e["msg"],
             "input": "<object>" if isinstance(e["input"], (dict, list)) else e["input"]}
            for e in exc.errors(include_url=False)]


def sample_report(**overrides):
    data = {
        "BoreholeID": "BH-001", "ProjectName": "Proyek Jalan Layang", "SiteName": "Zona A",
        "Latitude": "-6.176", "Longitude": "106.865", "StartDate": "2026-03-10", "EndDate": "2026-03-11",
        "DrillingMethod": "Wash Boring + SPT", "FinalDepth_m": "30.0", "TargetDepth_m": "30",
        "GroundwaterEncountered": True, "GroundwaterDepth_m": "2.8", "USCS_Class": "CL", "Avg_SPT_N60": "14",
        "Contractor": "PT GeoBore", "Remarks": "Lapisan lempung, lunak",
    }
    data.update(overrides)
    return data


def public_depth(raw):
    out = {}
    for bid, body in raw.items():
        dumped = details.DetailsIn.model_validate(body).model_dump(exclude={"expected_updated_at"})
        dumped["photos"] = []
        for test in dumped["spt"]:
            parsed = details.SPTTest.model_validate(test)
            test["n"] = parsed.n
            test["reported"] = parsed.reported()
        out[bid] = dumped
    return out


def as_csv_rows(rows):
    """The rows as the CSV gives them back (strings)."""
    text = storage._render_csv(rows)
    docstore.write_text(storage.DOC, text)
    return storage.load_reports()


# --------------------------------------------------------------------------- export cases

EXPORT = []


def export_case(name, project, rows, depth=None):
    csv_rows = as_csv_rows(rows)
    try:
        filename, text = build_ags(project, csv_rows, today=TODAY, depth_data=depth)
        expected = {"filename": filename, "text": text}
    except AGSExportError as exc:
        expected = {"error": str(exc)}
    EXPORT.append({"name": name, "project": project, "reports": csv_rows, "depth": depth, "expected": expected})
    return expected


ags_rows = [
    sample_report(BoreholeID="BH-01", ProjectName="Jembatan Kali", Latitude="-6.175123", Longitude="106.865201",
                  GroundElevation_mRL="8.5", BoreholeDiameter_mm="150", CasingInstalled_mm="100",
                  GroundwaterEncountered="True", GroundwaterDepth_m="3.2", SoilDescription='Lempung "lanau", abu-abu',
                  USCS_Class="CH", Avg_SPT_N60="27.5", DrillingMethod="Wash Boring + SPT", LoggingGeologist="Andi Pérez",
                  CoreSize="NQ"),
    sample_report(BoreholeID="BH-02", ProjectName="Jembatan Kali", DrillingMethod="Sonic + vane", Latitude="", Longitude="",
                  GroundwaterEncountered="False", FinalDepth_m="12"),
    sample_report(BoreholeID="BH-03", ProjectName="Jembatan Kali", DrillingMethod="Hollow Stem Auger", EndDate=""),
    sample_report(BoreholeID="OTHER-1", ProjectName="Another project"),
]
depth_raw = {
    "BH-01": {
        "layers": [{"top": 0, "base": 3.5, "uscs": "CH", "description": "Lempung lunak abu-abu"},
                   {"top": 3.5, "base": 12, "uscs": "SM", "description": ""},
                   {"top": 12, "base": 30, "uscs": "XX", "description": "Batuan lapuk"}],
        "spt": [{"depth": 2, "seat": 1, "inc1": 2, "inc2": 2},
                {"depth": 27, "seat": 20, "inc1": 50, "penetration_mm": 80, "remarks": "refusal"},
                {"depth": 29, "seat": 15, "inc1": 30, "inc2": 20, "penetration_mm": 230}],
        "samples": [{"top": 1.5, "base": 2, "type": "U", "ref": "UDS-1"}, {"top": 6, "type": "D"},
                    {"top": 7, "type": "D", "ref": ""}, {"top": 8, "type": "D", "ref": "D1"}],
        "core": [{"top": 25, "base": 28, "tcr": 95, "scr": 80, "rqd": 60}, {"top": 28, "base": 30}],
    },
    "BH-03": {"layers": [{"top": 0, "base": 30, "uscs": "CL-ML", "description": "Lanau"}],
              "spt": [{"depth": 1.5, "seat": 0, "inc1": 0, "inc2": 0}], "samples": [], "core": []},
}
DEPTH = public_depth(depth_raw)
export_case("jembatan", "jembatan kali", ags_rows, DEPTH)
export_case("jembatan without depth", "Jembatan Kali", ags_rows)
export_case("minimal", "Proyek Jalan Layang", [sample_report(BoreholeID="X1", Latitude="", Longitude="",
                                                            BoreholeDiameter_mm="", CasingInstalled_mm="",
                                                            GroundwaterEncountered="False")])
export_case("cpt and hand auger", "Proyek Jalan Layang", [
    sample_report(BoreholeID="S-01", DrillingMethod="CPT / CPTu (Sondir)"),
    sample_report(BoreholeID="HA-01", DrillingMethod="Hand Auger"),
])
export_case("rig and core", "Proyek Jalan Layang", [
    sample_report(BoreholeID="C-01", DrillingMethod="Coring + SPT", DrillRig="LF90D rig 2", CoreSize="HQ", BoreholeDiameter_mm=""),
    sample_report(BoreholeID="C-02", DrillingMethod="Coring + SPT", CoreSize="NQ", BoreholeDiameter_mm="80"),
    sample_report(BoreholeID="C-03", DrillingMethod="Rotary Wash + SPT", CoreSize="pq", BoreholeDiameter_mm="0",
                  CasingInstalled_mm="-5"),
    sample_report(BoreholeID="C-04", DrillingMethod="coring + spt", CoreSize="BQ", BoreholeDiameter_mm="abc"),
    sample_report(BoreholeID="C-05", DrillingMethod="Auger  Manual", CoreSize="AQ", FinalDepth_m=""),
    sample_report(BoreholeID="C-06", DrillingMethod="auger manual", Latitude="95", Longitude="-179.99999",
                  StartDate="5/3/2026", EndDate="2026/03/07", GroundElevation_mRL="-0.004"),
])
export_case("unicode and odd values", "  Proyék  Sungai / Kali ", [
    sample_report(BoreholeID="BH-é2", ProjectName="Proyék Sungai / Kali", SiteName="Zóna\tB  utara",
                  Contractor="PT Geo Ñ", Remarks="Catatan.  \n Baris dua.", SoilDescription="Pasir halus.",
                  USCS_Class="SM", Avg_SPT_N60="1e1", TargetDepth_m="25.50", LoggingGeologist="日本 Ahli",
                  Latitude="0.00001", Longitude="-0", GroundwaterEncountered="yes", GroundwaterDepth_m="1.005"),
    sample_report(BoreholeID="BH-1", ProjectName="proyék sungai / kali", SiteName="", Contractor="",
                  DrillingMethod="", GroundwaterEncountered="1", GroundwaterDepth_m="2.675"),
])
export_case("ids collide", "Proyek Jalan Layang",
            [sample_report(BoreholeID="BH-é1"), sample_report(BoreholeID="BH-e1")])
export_case("no ascii id", "Proyek Jalan Layang", [sample_report(BoreholeID="日本")])
export_case("unknown project", "Nope", [sample_report()])
export_case("generated refs", "jembatan kali", ags_rows,
            public_depth({"BH-01": {"samples": [{"top": 1, "type": "D", "ref": ""}, {"top": 1.5, "type": "D", "ref": "D1"},
                                                {"top": 2, "type": "B"}, {"top": 2.5, "type": "D", "ref": "d2"}]}}))

# --------------------------------------------------------------------------- import cases

IMPORT = []


def import_case(name, text, **opts):
    docstore.reset_all_for_tests()
    try:
        plan = ags_import.run(text, **opts)
        expected = {"plan": dumps(plan), "public": dumps(ags_import.public_plan(plan))}
    except ags_import.AGSImportError as exc:
        expected = {"error": str(exc)}
    IMPORT.append({"name": name, "text": text, "opts": opts, "expected": expected})


for case in EXPORT:
    if "text" in case["expected"]:
        import_case("round trip: " + case["name"], case["expected"]["text"])
import_case("round trip with project name", EXPORT[0]["expected"]["text"], project_name="Proyek Baru", on_duplicate="overwrite")

VALIDATION_FILE = "\r\n".join([
    '"GROUP","PROJ"', '"HEADING","PROJ_ID","PROJ_NAME"', '"UNIT","",""', '"TYPE","ID","X"', '"DATA","P1","Proyek Uji"', "",
    '"GROUP","LOCA"', '"HEADING","LOCA_ID","LOCA_FDEP","LOCA_STAR"', '"UNIT","","ft",""', '"TYPE","ID","2DP","DT"',
    '"DATA","BH-A","32.81","2026-01-05"', '"DATA","BH-A","10","2026-01-05"', '"DATA","BH-B","5"', "",
    '"GROUP","GEOL"', '"HEADING","LOCA_ID","GEOL_TOP","GEOL_BASE","GEOL_DESC"', '"UNIT","","m","m",""', '"TYPE","ID","2DP","2DP","X"',
    '"DATA","BH-A","0","10","Pasir (SP)"', '"DATA","BH-Z","0","1","Orphan"', "",
    '"GROUP","XXXX"', '"HEADING","LOCA_ID"', '"UNIT",""', '"TYPE","ID"', '"DATA","BH-A"', "",
    'BAD,"LINE"',
]) + "\r\n"
import_case("validation messages", VALIDATION_FILE)

LAB_FILE = "\r\n".join([
    '"GROUP","PROJ"', '"HEADING","PROJ_ID","PROJ_NAME","PROJ_CONT"', '"UNIT","","",""', '"TYPE","ID","X","X"',
    '"DATA","P2","Gudang Pelabuhan","PT Contoh Geoteknik"', "",
    '"GROUP","TRAN"', '"HEADING","TRAN_ISNO","TRAN_DATE","TRAN_AGS","TRAN_PROD"', '"UNIT","","yyyy-mm-dd","",""',
    '"TYPE","X","DT","X","X"', '"DATA","1","2026-02-10"," 4.1 "," Lab "', "",
    '"GROUP","LOCA"', '"HEADING","LOCA_ID","LOCA_TYPE","LOCA_FDEP","LOCA_STAR","LOCA_ENDD","LOCA_LAT","LOCA_LON","LOCA_REM","LOCA_GL"',
    '"UNIT","","","m","yyyy-mm-dd","yyyy-mm-dd","","","","m"',
    '"TYPE","ID","PA","2DP","DT","DT","DMS","DMS","X","2DP"',
    '"DATA","BH-L1","RC","20.00","2026-02-01","2026-02-03","-06:10:30.44","106:51:54.72","USCS: CH. Average SPT N60: 27.5. Core size: NQ wireline (core 47.6 mm). Target depth: 30 m. Soil: Lempung. Remarks: Catatan. Baris dua","8.5"',
    '"DATA","BH-L2","ZZ","","","","-6.5","107","Just a note",""',
    '"DATA","BH-L3","","","","2026-02-09","","","",""', "",
    '"GROUP","HDPH"', '"HEADING","LOCA_ID","HDPH_TOP","HDPH_BASE","HDPH_TYPE","HDPH_STAR","HDPH_ENDD","HDPH_BTYP","HDPH_EXC","HDPH_CONT"',
    '"UNIT","","m","m","","","","","",""', '"TYPE","ID","2DP","2DP","PA","DT","DT","X","X","X"',
    '"DATA","BH-L2","5","12","ZZ","04/02/2026","2026-02-06","HQ wireline","Rig 5","PT Lain"',
    '"DATA","BH-L2","0","5","RO","03/02/2026","2026-02-05","","Rig 4",""', "",
    '"GROUP","HDIA"', '"HEADING","LOCA_ID","HDIA_DPTH","HDIA_DIAM","HDIA_REM"', '"UNIT","","m","cm",""', '"TYPE","ID","2DP","0DP","X"',
    '"DATA","BH-L1","20","15",""', '"DATA","BH-L2","12","9.6","Nominal HQ wireline hole size"', "",
    '"GROUP","CDIA"', '"HEADING","LOCA_ID","CDIA_DPTH","CDIA_DIAM"', '"UNIT","","m","in"', '"TYPE","ID","2DP","0DP"',
    '"DATA","BH-L1","3","4"', "",
    '"GROUP","GEOL"', '"HEADING","LOCA_ID","GEOL_TOP","GEOL_BASE","GEOL_DESC","GEOL_REM"', '"UNIT","","m","m","",""',
    '"TYPE","ID","2DP","2DP","X","X"', '"DATA","BH-L2","0","5","Lempung (CL-ML) lunak",""', '"DATA","BH-L2","5","12.5","Pasir","USCS:  sp-sm, padat"',
    '"DATA","BH-L2","12.5","","Tanpa dasar",""', "",
    '"GROUP","CORE"', '"HEADING","LOCA_ID","CORE_TOP","CORE_BASE","CORE_PREC","CORE_SREC","CORE_RQD","CORE_REM"',
    '"UNIT","","m","m","%","%","%",""', '"TYPE","ID","2DP","2DP","0DP","0DP","0DP","X"',
    '"DATA","BH-L1","10","12","98","90","75","retak é"', '"DATA","BH-L1","12","","","","",""', "",
    '"GROUP","WSTG"', '"HEADING","LOCA_ID","WSTG_DPTH","WSTD_POST"', '"UNIT","","m","m"', '"TYPE","ID","2DP","2DP"',
    '"DATA","BH-L1","4.5","0"', '"DATA","BH-L2","3","2.5"', "",
    '"GROUP","WSTD"', '"HEADING","LOCA_ID","WSTG_DPTH","WSTD_NMIN","WSTD_POST"', '"UNIT","","m","min","m"', '"TYPE","ID","2DP","0DP","2DP"',
    '"DATA","BH-L2","3","20","2.2"', '"DATA","BH-L2","3","40","2.1"', "",
    '"GROUP","ISPT"', '"HEADING","LOCA_ID","ISPT_TOP","ISPT_SEAT","ISPT_NVAL","ISPT_MAIN","ISPT_NPEN","ISPT_REP","ISPT_INC1","ISPT_INC2","ISPT_INC3","ISPT_INC4","ISPT_INC5","ISPT_INC6",'
    '"ISPT_PEN3","ISPT_PEN4","ISPT_PEN5","ISPT_PEN6","ISPT_REM"', '"UNIT","","m","","","","mm","","","","","","","","mm","mm","mm","mm",""',
    '"TYPE","ID","2DP","0DP","0DP","0DP","0DP","X","0DP","0DP","0DP","0DP","0DP","0DP","0DP","0DP","0DP","0DP","X"',
    '"DATA","BH-L1","3.00","4","22","","","","","","5","5","6","6","75","75","75","75","ok"',
    '"DATA","BH-L1","6.00","","","","","","2","3","10","20","","","","","","",""',
    '"DATA","BH-L1","9.00","","","","","25/120mm","","","","","","","","","","","keras"',
    '"DATA","BH-L1","12.00","","50","","230","","","","","","","","","","","",""',
    '"DATA","BH-L1","15.00","","","31","","","","","","","","","","","","",""',
    '"DATA","BH-L1","18.00","","","","","","","","","","","","","","","","none"',
    '"DATA","BH-L1","","","5","","","","","","","","","","","","","",""',
    '"DATA","BH-L1","19.00","","250","","","","","","","","","","","","","",""',
    '"DATA","BH-L1","19.50","","","","","","","","30","25","","","80","40","","",""', "",
    '"GROUP","SAMP"', '"HEADING","LOCA_ID","SAMP_TOP","SAMP_REF","SAMP_TYPE","SAMP_ID","SAMP_BASE","SAMP_REM"', '"UNIT","","m","","","","m",""',
    '"TYPE","ID","2DP","X","PA","ID","2DP","X"', '"DATA","BH-L1","2.00","UDS-1","U","S1","2.50",""', '"DATA","BH-L1","5.00","W-1","W","S2","",""',
    '"DATA","BH-L1","7.00","UDS-1","UT100","S3","6","dup"', '"DATA","BH-L1","8.00","","ES","S4","",""', '"DATA","BH-L1","9.00","X1","ZZ","S5","",""',
    '"DATA","BH-L1","","Y1","D","S6","",""', '"DATA","BH-L1","10.00","","","S7","",""', "",
    '"GROUP","LLPL"', '"HEADING","LOCA_ID","SAMP_TOP","SAMP_REF","SAMP_TYPE","SAMP_ID","LLPL_LL","LLPL_PL","LLPL_PI","LLPL_METH"',
    '"UNIT","","m","","","","%","%","",""', '"TYPE","ID","2DP","X","PA","ID","0DP","XN","0DP","X"',
    '"DATA","BH-L1","2.00","UDS-1","U","S1","62","28","34","ASTM D4318"', '"DATA","BH-L1","2.00","UDS-1","U","S1b","64","29","","BS 1377"',
    '"DATA","BH-L1","7.00","","","","700","20","",""', "",
    '"GROUP","LNMC"', '"HEADING","LOCA_ID","SAMP_TOP","SAMP_REF","SAMP_TYPE","SAMP_ID","LNMC_MC"', '"UNIT","","m","","","","%"',
    '"TYPE","ID","2DP","X","PA","ID","X"', '"DATA","BH-L1","2.00","UDS-1","U","S1","41.5"', '"DATA","BH-L1","2.004","UDS-1","U","S1x","42.5"', "",
    '"GROUP","GRAG"', '"HEADING","LOCA_ID","SAMP_TOP","SAMP_REF","SAMP_TYPE","SAMP_ID","GRAG_GRAV","GRAG_SAND","GRAG_SILT","GRAG_CLAY","GRAG_FINE","GRAG_UC","GRAG_CC"',
    '"UNIT","","m","","","","%","%","%","%","%","",""', '"TYPE","ID","2DP","X","PA","ID","1DP","1DP","1DP","1DP","1DP","2DP","2DP"',
    '"DATA","BH-L1","2.00","UDS-1","U","S1","0.0","12.5","45.0","42.5","87.5","12.3","1.1"', "",
    '"GROUP","LDEN"', '"HEADING","LOCA_ID","SAMP_TOP","SAMP_REF","SAMP_TYPE","SAMP_ID","LDEN_BDEN","LDEN_DDEN","LDEN_MC"', '"UNIT","","m","","","","g/cm3","kg/m3","%"',
    '"TYPE","ID","2DP","X","PA","ID","2DP","2DP","1DP"', '"DATA","BH-L1","2.00","UDS-1","U","S1","1.75","1240",""', '"DATA","BH-L1","5.00","W-1","W","S2","1.8","1.4","30"', "",
    '"GROUP","LPDN"', '"HEADING","LOCA_ID","SAMP_TOP","SAMP_REF","SAMP_TYPE","SAMP_ID","LPDN_PDEN"', '"UNIT","","m","","","","Mg/m3"',
    '"TYPE","ID","2DP","X","PA","ID","2DP"', '"DATA","BH-L1","2.00","UDS-1","U","S1","2.65"', "",
    '"GROUP","CMPG"', '"HEADING","LOCA_ID","SAMP_TOP","SAMP_REF","SAMP_TYPE","SAMP_ID","CMPG_TESN","CMPG_MAXD","CMPG_MCOP"', '"UNIT","","m","","","","","Mg/m3","%"',
    '"TYPE","ID","2DP","X","PA","ID","X","2DP","1DP"', '"DATA","BH-L1","2.00","UDS-1","U","S1","1","1.85","14.5"', '"DATA","BH-L1","2.00","UDS-1","U","S1","2","1.87","14.0"', "",
    '"GROUP","SHBG"', '"HEADING","LOCA_ID","SAMP_TOP","SAMP_REF","SAMP_TYPE","SAMP_ID","SHBG_PCOH","SHBG_PHI"', '"UNIT","","m","","","","kg/cm2","degrees"',
    '"TYPE","ID","2DP","X","PA","ID","2DP","0DP"', '"DATA","BH-L1","2.00","UDS-1","U","S1","0.25","28"', "",
    '"GROUP","PTST"', '"HEADING","LOCA_ID","SAMP_TOP","SAMP_REF","SAMP_TYPE","SAMP_ID","PTST_TESN","PTST_K","PTST_VOID"', '"UNIT","","m","","","","","cm/s",""',
    '"TYPE","ID","2DP","X","PA","ID","X","2SF","2DP"', '"DATA","BH-L1","2.00","UDS-1","U","S1","1","1.2345e-5","0.85"', "",
    '"GROUP","RPLT"', '"HEADING","LOCA_ID","SAMP_TOP","SAMP_REF","SAMP_TYPE","SAMP_ID","RPLT_PLSI"', '"UNIT","","m","","","","kPa"',
    '"TYPE","ID","2DP","X","PA","ID","2DP"', '"DATA","BH-L1","11.00","C-1","C","S9","2500"', "",
    '"GROUP","RELD"', '"HEADING","LOCA_ID","SAMP_TOP","SAMP_REF","SAMP_TYPE","SAMP_ID","RELD_DMAX","RELD_DMIN"', '"UNIT","","m","","","","Mg/m3","Mg/m3"',
    '"TYPE","ID","2DP","X","PA","ID","2DP","2DP"', '"DATA","BH-L1","5.00","W-1","W","S2","1.9","1.5"', "",
    '"GROUP","GCHM"', '"HEADING","LOCA_ID","SAMP_TOP","SAMP_REF","SAMP_TYPE","SAMP_ID","GCHM_CODE","GCHM_NAME","GCHM_METH","GCHM_TTYP","GCHM_RESL","GCHM_UNIT"',
    '"UNIT","","m","","","","","","","","",""', '"TYPE","ID","2DP","X","PA","ID","PA","X","X","PA","U","PU"',
    '"DATA","BH-L1","5.00","W-1","W","S2","pH","","","LAB","6.4",""', '"DATA","BH-L1","5.00","W-1","W","S2","SO4","","","LAB","1650","mg/l"',
    '"DATA","BH-L1","5.00","W-1","W","S2","Cl","","","LAB","0.32","g/l"', '"DATA","BH-L1","2.00","UDS-1","U","S1","","Sulphate","","LAB","1200","mg/kg"',
    '"DATA","BH-L1","2.00","UDS-1","U","S1","CL","","","LAB2","0.05","%"', '"DATA","BH-L1","2.00","UDS-1","U","S1","LOI","","","LAB","4.5","%"',
    '"DATA","BH-L1","2.00","UDS-1","U","S1","RES","","","LAB","35","ohm m"', '"DATA","BH-L1","2.00","UDS-1","U","S1","PH","","","LAB3","7.9",""',
    '"DATA","BH-L1","2.00","UDS-1","U","S1","SO4","","","LAB4","0.3","g/l"', '"DATA","BH-L1","2.00","UDS-1","U","S1","XYZ","","","LAB","3",""', "",
    '"GROUP","MCVG"', '"HEADING","LOCA_ID","SAMP_TOP"', '"UNIT","","m"', '"TYPE","ID","2DP"', '"DATA","BH-L1","2.00"', "",
    '"GROUP","ABBR"', '"HEADING","ABBR_HDNG","ABBR_CODE","ABBR_DESC"', '"UNIT","","",""', '"TYPE","X","X","X"',
    '"DATA","LOCA_TYPE","ZZ","Sonic drilling"', '"DATA","HDPH_TYPE","ZZ","Sonic (hole)"',
]) + "\r\n"
import_case("lab file", LAB_FILE)
import_case("lab file without lab", LAB_FILE, include_lab=False)
import_case("lab file with project", LAB_FILE, project_name="  Override  ", on_duplicate="overwrite")

AGS3_FILE = "\r\n".join([
    '"**PROJ"', '"*PROJ_ID","*PROJ_NAME"', '"<UNITS>","",""', '"P3","Jalan Tol Uji"', "",
    '"**HOLE"', '"*HOLE_ID","*HOLE_TYPE","*HOLE_FDEP","*HOLE_STAR","*?HOLE_REM"', '"<UNITS>","","","m","dd/mm/yyyy",""',
    '"BH3","CP","15.0","04/03/2026",""', '"BH4","","","",""', "",
    '"**GEOL"', '"*HOLE_ID","*GEOL_TOP","*GEOL_BASE","*GEOL_DESC"', '"<UNITS>","","m","m",""',
    '"BH3","0.0","15.0","Lempung"', '"<CONT>","",""," kaku"', '"BH4","0","3"', "",
    '"**?CLSS"', '"*HOLE_ID","*SAMP_TOP","*SAMP_REF","*CLSS_NMC","*CLSS_LL","*CLSS_PL","*CLSS_BDEN","*CLSS_DDEN","*CLSS_PD"',
    '"BH3","1.0","S1","35","55","25","1.8","1.3","2.68"', '"BH3","2.0","S2","","40","","","",""', "",
    '"**WSTK"', '"*HOLE_ID","*WSTK_DEP","*WSTK_NMIN","*WSTK_POST"', '"<UNITS>","","m","min","m"', '"BH3","4.5","20","3.9"',
    '"**PROJ"', '"x"',
])
import_case("ags3", AGS3_FILE)

MESSY = "\n".join([
    '"GROUP","PROJ"', '"HEADING","PROJ_ID","PROJ_ID"', 'UNIT,,', '"DATA","P9","P9"', '"TYPE","ID"',
    '"GROUP","proj"', '"GROUP","PROJ"', '"DATA","x"', '"GROUP","LOCA"', '"DATA","early"', '"UNIT","m"',
    '"HEADING","LOCA_ID","LOCA_FDEP","LOCA_TYPE"', '"HEADING","again"', '"UNIT","","m"', '"TYPE","ID","2DP","PA","X"',
    '"DATA","","5","W"', '"DATA","BH-M1","5","W"', '"DATA","bh-m1","6","W"', '"DATA","BH-M2","5","AUGH"', '"DATA","BH-M3","abc","HA"',
    '"GROUP","GEOL"', '"HEADING","GEOL_TOP","GEOL_BASE"', '"DATA","0","1"',
    '"GROUP","SAMP"', '"HEADING","LOCA_ID","SAMP_TOP","SAMP_TYPE"', '"DATA","BH-M1","1","D"', '"DATA","BH-M1","1","D"',
    '"GROUP","ISPT"', '"HEADING","LOCA_ID","ISPT_TOP","ISPT_NVAL"', '"UNIT","","furlong",""', '"TYPE","ID","2DP","0DP"',
    '"DATA","BH-M1","1","10"', '"DATA","BH-M1","1.004","10"',
    '"GROUP","GEOL"', '"FOO","bar"', '"GROUP","AB"', '"   "', ' "GROUP" , "XY" ', '"' + 'x' * 30 + '","y"',
] + ['"DATA","BH-M1","%d"' % i for i in range(160)])
import_case("messy", MESSY)
import_case("not ags", "BoreholeID,ProjectName\nBH-1,X\n")
import_case("empty", "﻿ \r\n \r\n")
import_case("bad duplicate option", VALIDATION_FILE, on_duplicate="replace")
import_case("no loca", '"GROUP","PROJ"\r\n"HEADING","PROJ_ID"\r\n"UNIT",""\r\n"TYPE","ID"\r\n"DATA","P"\r\n')

# --------------------------------------------------------------------------- models

MODELS = []


def model_case(kind, data):
    model = {"report": Report, "update": ReportUpdate, "details": details.DetailsIn, "photo": PhotoUpload}[kind]
    try:
        obj = model.model_validate(data)
    except ValidationError as exc:
        result = {"errors": errors(exc)}
    else:
        if kind == "update":
            result = {"ok": obj.model_dump(exclude_unset=True)}
        elif kind == "details":
            result = {"ok": obj.model_dump(exclude={"expected_updated_at"}), "expected_updated_at": obj.expected_updated_at}
        elif kind == "photo":
            result = {"ok": obj.model_dump()}
            try:
                obj.decoded()
                result["decoded"] = "ok"
            except ValueError as exc:
                result["decoded"] = str(exc)
        else:
            result = {"ok": obj.model_dump()}
    MODELS.append({"kind": kind, "input": data, "expected": result})


VALUES = [None, True, False, 0, 1, -1, 2.5, -0.0, 1e300, "", " ", "x", "abc", "12", " 12.5 ", "1_000", "nan", "inf", "-3",
          "95", "-181", "2026-03-10", "2026-3-1", "2026-02-30", "10/03/2026", "2026-01- 5", "0000-01-01", "hq", "ZQ",
          "yes", "No", "TRUE", "0", "a\x00b\x1bc\r\nd", "  padded  ", "BH/1", "BH%1", "..", ".", "é" * 70, "x" * 201,
          [], ["x"], {}, {"a": 1}]
FIELDS = list(Report.model_fields)
base = sample_report()
model_case("report", base)
model_case("report", {})
model_case("report", dict(base, SubmittedBy="spoofed", Unknown=1, FinalDepth_m=30.0, CoreSize="pq"))
for field in FIELDS:
    for value in VALUES:
        model_case("report", dict(base, **{field: value}))
for _ in range(150):
    data = copy.deepcopy(base)
    for field in rng.sample(FIELDS, 3):
        data[field] = rng.choice(VALUES)
    model_case("report", data)
model_case("report", dict(base, StartDate="2026-04-01", EndDate="2026-03-01"))
for value in VALUES:
    for field in ("ProjectName", "Remarks", "StartDate", "GroundwaterEncountered", "BoreholeID", "Latitude"):
        model_case("update", {field: value})
model_case("update", {"StartDate": "2026-04-02", "EndDate": "2026-04-01"})
model_case("update", {"StartDate": None, "ProjectName": None, "FinalDepth_m": None, "Remarks": None})

LAYER = {"top": 0, "base": 2, "uscs": "cl", "description": "x"}
SPT = {"depth": 1.5, "seat": 2, "inc1": 3, "inc2": 4, "penetration_mm": None, "remarks": ""}
SAMPLE = {"top": 1, "base": 1.5, "type": "u", "ref": "U1", "remarks": ""}
CORE = {"top": 3, "base": 4, "tcr": 90, "scr": 80, "rqd": 70, "remarks": ""}
NUMS = [None, True, "x", "2", " 3.5 ", -1, 0, 0.004, 0.005, 1.001, 2.5, 150, 200, 201, 300, 301, 999.999, 1000, 1000.004, 1e3,
        1.5, 2.0000001, [], {}, "nan"]
TEXTS = [None, 0, 5, 1.5, True, "", "  a\x01b  ", "x" * 21, "x" * 301, "é1", "日本", ["a"], {"k": 1}]
ROWS = {"layers": (LAYER, ["top", "base", "uscs", "description"]), "spt": (SPT, ["depth", "seat", "inc1", "inc2", "penetration_mm", "remarks"]),
        "samples": (SAMPLE, ["top", "base", "type", "ref", "remarks"]), "core": (CORE, ["top", "base", "tcr", "scr", "rqd", "remarks"])}
model_case("details", {})
model_case("details", {"layers": [LAYER], "spt": [SPT], "samples": [SAMPLE], "core": [CORE], "expected_updated_at": "2026"})
for key, (row, fields) in ROWS.items():
    for field in fields:
        for value in NUMS + TEXTS:
            r = dict(row)
            r[field] = value
            model_case("details", {key: [r]})
        r = dict(row)
        r.pop(field)
        model_case("details", {key: [r]})
    model_case("details", {key: "x"})
    model_case("details", {key: [1, row]})
    model_case("details", {key: [row] * 301})
for _ in range(200):
    data = {}
    for key, (row, fields) in ROWS.items():
        rows = []
        for _ in range(rng.randint(0, 3)):
            r = dict(row)
            for field in rng.sample(fields, 2):
                r[field] = rng.choice(NUMS + TEXTS)
            if "top" in r and isinstance(r["top"], (int, float)) and rng.random() < 0.5:
                r["top"] = rng.choice([0, 1, 2, 3, 1.5])
                if "base" in r:
                    r["base"] = r["top"] + rng.choice([0.5, 1, 2, 3])
            if "depth" in r and rng.random() < 0.5:
                r["depth"] = rng.choice([1, 1.501, 1.504, 2])
            if "ref" in r and rng.random() < 0.5:
                r["ref"] = rng.choice(["A", "a", "é", "E", "", "日"])
            rows.append(r)
        data[key] = rows
    model_case("details", data)
model_case("details", {"expected_updated_at": 5})
model_case("details", {"expected_updated_at": "x" * 41})

JPEG = "/9j/4AAQ" + "A" * 12
for photo in [
    {"borehole_id": "BH-9", "content_type": "image/jpeg", "data_base64": JPEG, "caption": "Core box 1", "depth": 25},
    {"borehole_id": "", "content_type": "image/gif", "data_base64": "abc", "caption": "x" * 201, "depth": 1001},
    {"content_type": "image/png", "data_base64": "iVBORw0KGgoAAAAA", "caption": None, "depth": "nan"},
    {"borehole_id": "x" * 65, "content_type": "image/webp", "data_base64": "UklGRgAAAABXRUJQ", "depth": -1},
    {"borehole_id": "B", "content_type": "image/webp", "data_base64": "UklGRgAAAABXRUJR", "depth": None},
    {"borehole_id": "B", "content_type": "image/jpeg", "data_base64": "QQ==QQ==", "caption": 7},
    {"borehole_id": "B", "content_type": "image/jpeg", "data_base64": "/9j/QR==", "caption": "  \x02  "},
    {"borehole_id": 5, "content_type": 5, "data_base64": 5},
]:
    model_case("photo", photo)

# --------------------------------------------------------------------------- CSV

CSV = []
for text in [
    "", "\n", "BoreholeID\n", "\nBH-1,P\n", "Foo,Bar\n1,2\n", ",".join(storage.HEADERS) + ",Extra\n",
    "BoreholeID,ProjectName\nBH-OLD,Legacy\n", "BoreholeID,ProjectName\r\nBH-1,\"a\r\nb\"\r\n\r\nBH-2,x,y,z\r\n",
    "BoreholeID,BoreholeID,Remarks\nA,B,\"q\"\"x\"\nC\n", "BoreholeID,Remarks\n\"BH\"x,\"unterminated",
    "BoreholeID,Remarks\nBH-1,a\rb\n", "﻿BoreholeID,Remarks\nBH-1, spaced \n", "BoreholeID,Remarks\nB\x00H-1,x\n",
    ",".join(storage.HEADERS) + "\n" + ",".join(str(sample_report().get(h, "")) for h in storage.HEADERS) + "\n",
]:
    docstore.write_text(storage.DOC, text)
    try:
        result = {"rows": storage.load_reports()}
    except storage.SchemaMismatchError as exc:
        result = {"error": str(exc)}
    except Exception as exc:  # csv.Error
        result = {"error": "csv: " + str(exc)}
    CSV.append({"text": text, "expected": result})
WRITE = []
for rows in [
    [], [sample_report()], [dict(sample_report(Remarks='a, "b"\nc\rd', GroundwaterEncountered=None, Latitude=1.5)), {"BoreholeID": ""}],
    [{"BoreholeID": "x", "Unknown": "y", "SubmittedBy": "a@b.c", "FinalDepth_m": 30, "TargetDepth_m": 2.0}],
]:
    WRITE.append({"rows": rows, "expected": storage._render_csv(rows)})

with open(OUT, "w", encoding="utf-8") as handle:
    json.dump({"today": TODAY.isoformat(), "export": EXPORT, "import": IMPORT, "models": MODELS, "csv_read": CSV,
               "csv_write": WRITE}, handle, ensure_ascii=False, separators=(",", ":"))
    handle.write("\n")
print(f"{len(EXPORT)} export, {len(IMPORT)} import, {len(MODELS)} model, {len(CSV) + len(WRITE)} CSV cases -> {OUT}")
