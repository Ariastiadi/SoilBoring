## Soil Boring Ops – Geotechnical Field Log

Borehole logging for geotechnical field work: logs, strata, SPT, samples, core runs and photos, a printable bore log, AGS4 export, offline use in the field and an AI assistant that runs in the browser. Around the field log it runs the whole job of a soil investigation company: clients, projects, quotations, contracts, CPT (sondir), geophysics/geology/survey work, laboratory tests, engineering analyses, the report with recommendations for the client, and invoices. The steps below guide everyone from first-time users to experienced engineers.

- **Server:** Rust (axum on tokio), one binary `soilboring` that serves the API and the built UI and holds the admin commands
- **Frontend:** React + Vite (TypeScript), Bahasa Indonesia by default with an English option
- **Data:** files in `data/` (logs in `reports.csv`), or a Postgres database when `DATABASE_URL` is set. `soilboring seed-demo` can fill a fresh install with 123 synthetic 2024 borehole logs for a demo.
- **Live demo deployment:** [soilboring.vercel.app](https://soilboring.vercel.app) (sign-in required)

![Borehole list](docs/assets/en-boreholes.png)

**Borehole profile:** graphic log (column width follows grain size) next to SPT N against depth.

![Borehole profile](docs/assets/en-profile.png)

**New log:** the form in sections, with the required fields checked off beside the submit button.

![New log form](docs/assets/en-new-log.png)

**On a phone:** bottom navigation; each borehole becomes a compact entry.

<img src="docs/assets/en-phone.png" alt="Borehole list on a phone" width="320">

**Project hub:** one project from tender to final report, with its boreholes, CPT, lab tests, analyses, report, quotation, contract and invoices.

![Project hub](docs/assets/en-project-hub.png)

**Pile capacity from SPT:** allowable capacity for each pile length, from the borehole's strata and SPT.

![Pile capacity analysis](docs/assets/en-analysis-pile.png)

**Invoice (print / PDF):** VAT, PPh 23 withheld by the client, amount in words and the bank account.

![Invoice](docs/assets/en-invoice-print.png)

---

### Quick Start (fast path)

```bash
# 1) one-time: create the first admin (prompts for a password; the first run compiles the server)
cargo run -p soilboring-server --bin soilboring -- create-user you@example.com --role admin

# 2) optional: demo data
cargo run -p soilboring-server --bin soilboring -- seed-demo

# 3) run server + frontend together (installs the frontend packages on the first run)
./dev.sh          # macOS/Linux
# or
pwsh ./dev.ps1    # Windows PowerShell
```

Open `http://localhost:5173` and sign in with the account you just created.

---

### Prerequisites

- Rust, stable toolchain from [rustup](https://rustup.rs) (the Docker image builds with 1.97). On Windows rustup also asks for the Visual Studio C++ build tools.
- Node.js 20.19+ (22 LTS recommended)
- Nothing extra for AI: without a server AI, **Geo AI runs Qwen in the browser** (see below). Optionally an Ollama server (`OLLAMA_URL`) for server-side answers and automatic narratives.

---

### Install & Run (step-by-step)

#### 1) Server

```bash
cargo run -p soilboring-server --bin soilboring -- serve     # http://localhost:8000
```

For production use the release build (`cargo build --release -p soilboring-server --bin soilboring`, binary in `target/release/soilboring`). The server reads its settings from environment variables; restart it after a code change (`cargo run` rebuilds only what changed).

Command line (`soilboring <command>`; `cargo run -p soilboring-server --bin soilboring -- <command>` from a checkout):

| Command | What it does |
| --- | --- |
| `serve` (default) | Serves the API on `HOST`:`PORT`, and the web UI when `FRONTEND_DIST` points at a built `frontend/dist`. Stops cleanly on Ctrl+C or SIGTERM. |
| `create-user EMAIL [--role ROLE]` | Creates an account (role `admin`, `manager`, `general`, `lab` or `finance`; default `general`) and asks for the password twice. |
| `list-users` | Lists the accounts with their roles. |
| `seed-demo [-n COUNT] [--seed SEED] [--force]` | Writes synthetic demo logs (default 123, seed 42). Refuses to overwrite existing logs without `--force`. |
| `print-config` | Prints the resolved data folder, storage mode and UI folder as JSON. |
| `healthcheck` | Requests `http://127.0.0.1:$PORT/api/health` with a 3 s timeout and exits 0 when it answers 200, else 1 (used by the Docker health check). |

The commands use the same settings as the server (`DATA_DIR` or `DATABASE_URL`), so run them with the environment of the deployment they should change.

Environment variables:

| Variable | Default | Purpose |
| --- | --- | --- |
| `HOST`, `PORT` | `0.0.0.0`, `8000` | Address and port the server listens on. |
| `DATA_DIR` | `data/` | Where `reports.csv` and `users.json` live (file mode). |
| `DATABASE_URL` | – | Postgres connection string (e.g. a free Neon database; `POSTGRES_URL` is read when it is unset). When set, the logs, users and token secret are stored in the table `soilboring_documents` instead of files. Needed on hosts without a persistent disk, such as Render's free plan. The connection uses TLS whenever the database server offers it (Neon requires it), with the certificate and host name verified. |
| `DB_POOL_SIZE` | `5` | Maximum number of Postgres connections per server process. |
| `FRONTEND_DIST` | – | Folder of the built UI (`frontend/dist`); when set, the server also serves the UI with its security and cache headers (Docker does this). |
| `AUTH_TOKEN_SECRET` | auto-generated | Signing secret for login tokens (min. 16 chars). If unset, a random secret is generated once and stored in `DATA_DIR/.token_secret`. **Set it explicitly in production.** Known weak values such as `change-me-please` are refused. |
| `AUTH_TOKEN_TTL` | `28800` | Token lifetime in seconds (8 h). |
| `ADMIN_EMAIL`, `ADMIN_PASSWORD` | – | If both are set and no users exist yet, the first admin is created at startup. |
| `SMTP_HOST`, `SMTP_PORT`, `SMTP_USER`, `SMTP_PASSWORD`, `SMTP_FROM`, `SMTP_SSL` | – | Optional mail server for password-reset emails (see *Account security*). |
| `APP_BASE_URL` | Vercel production URL | Site address used in emailed links; never taken from the request. |
| `ALLOW_FIRST_RUN_SETUP` | `true` | While no account exists, the sign-in page offers to create the first admin (limited to `ADMIN_EMAIL` when that is set). Set `false` to turn this off. |
| `CORS_ORIGINS` | `http://localhost:5173,http://127.0.0.1:5173` | Comma-separated browser origins allowed to call the API cross-origin (`*` is not accepted). Not needed when UI and API share one origin (Docker). |
| `OLLAMA_URL` | *(empty = server AI off)* | e.g. `http://localhost:11434/api/chat`, or `https://ollama.com/api/chat` with `OLLAMA_API_KEY` and a cloud model such as `gpt-oss:120b`. Without it, Geo AI runs Qwen in the browser. |
| `OLLAMA_MODEL` | `gpt-oss:120b-cloud` | Model name. |
| `OLLAMA_API_KEY` | – | Bearer token for hosted/proxied Ollama endpoints. |
| `ORG_NAME` | – | Organisation name shown in the title bar and login page and used in AGS4 exports (e.g. `PT Geoteknik Nusantara`). |
| `APP_TIMEZONE` | `Asia/Jakarta` | Time zone for "today", report timestamps and the last-7/30-days views. |
| `LOG_LEVEL` | `INFO` | Log level: `error`, `warn` (or `warning`), `info`, `debug`, `trace`, or a filter such as `soilboring_server=debug`. Logs go to stderr. |

> **File mode: run a single server process.** Files are guarded by locks inside one process (it uses all CPU cores by itself). With `DATABASE_URL` the data, the sign-in lockout and the locks live in Postgres, so several processes or serverless instances are fine (only the AI narrative cache stays per process).

#### 2) Frontend

```bash
cd frontend
npm install
npm run dev    # http://localhost:5173
```

In development Vite proxies `/api/*` to `http://localhost:8000` (change with `VITE_BACKEND_URL`; `dev.sh`/`dev.ps1` set it from `BACKEND_PORT`), so no `.env` is needed. `dev.sh`/`dev.ps1` build the server with `cargo build`, then start it with `cargo run` next to the Vite dev server. Set `VITE_API_URL` only when the API lives on a different host, e.g. `VITE_API_URL=http://192.168.1.20:8000` (and add the UI origin to `CORS_ORIGINS`).

Both dev servers bind to `0.0.0.0` by default so they are reachable on your LAN. Override with `BACKEND_HOST/BACKEND_PORT` or `FRONTEND_HOST/FRONTEND_PORT` if needed.

---

### Authentication & Roles

- Every API endpoint except `/api/auth/login`, `/api/auth/setup` (first admin only), `/api/auth/signup` (account requests), `/api/config`, the health checks and the public seal check `/api/verify/{code}` requires a signed-in user.
- **First admin:** on a fresh install with no accounts, the sign-in page shows **Create admin account**; the first account created there is an admin and the form disappears afterwards. Alternatives: `ADMIN_EMAIL`/`ADMIN_PASSWORD` at startup, or the CLI below.
- **Account requests:** the sign-in page has *No account yet? Request one*. The applicant gives their name, email, kind of work, a password and an optional note. Nobody can sign in until an admin approves the request under **Users** (the menu shows how many wait) and chooses the role; the applicant then signs in with the password they chose, which was stored only as a hash. Rejected requests are removed, and unhandled ones expire after 30 days. The answer is the same whether or not the email already has an account, at most 5 requests per connection per hour and 100 open requests are accepted, and admins get an email per request when SMTP is set up. Requests from temporary inboxes (mailinator, 10minutemail and about 10,000 other such domains, list from [disposable-email-domains](https://github.com/disposable-email-domains/disposable-email-domains), CC0) are refused. Switch it off in **Company settings** or with `SELF_SIGNUP=false`.
- Users live in `data/users.json` (never committed to git). Manage them in the **Users** tab (admins) or with the CLI:

  ```bash
  soilboring create-user someone@example.com --role general
  soilboring list-users
  ```

  (From a checkout: `cargo run -p soilboring-server --bin soilboring -- list-users`.)

- Passwords are stored as salted PBKDF2-HMAC-SHA256 (600k iterations). Entries from older versions (`sha256$...` or plain text in a hand-edited file) still work and are upgraded automatically on the next successful login.
- Minimum password length is 8. After 5 failed sign-ins for an email, further attempts are blocked for 15 minutes.
- Everyone can change their own password under **Account & security** (bottom of the side menu; on phones under *More*). Admins can set a new password for another user with **Reset Password** in the Users tab.
- Roles:
  - **admin**: everything, including users, company settings and the activity log.
  - **manager** (project leader / commercial): projects, clients, quotations, contracts, reports, analyses; can edit any log.
  - **general** (field): creates logs, CPT and other field work and edits only their own; sees projects without the contract value.
  - **lab**: laboratory tests and their results.
  - **finance**: invoices and payments, price list, quotations and contracts.
  - **client**: read-only account of a customer, linked to one or more client records (*Users* → *Choose clients*, also when approving an account request). It sees only the **client portal**: the issued (approved and sealed) reports, the authorised laboratory results and the borehole logs of its own projects, and its own account settings. Every other endpoint answers `403` for this role, including endpoints added later (default deny in `get_current_user`); prices, contracts, invoices, drafts and internal records are never shown.
- An admin cannot remove their own account, and the last admin can never be removed.
- Tokens are signed with `AUTH_TOKEN_SECRET` and expire per `AUTH_TOKEN_TTL`. Changing or resetting a password, or removing the account, ends every other session of that user.
- In a hand-edited `users.json`, each entry needs a `"role"` of `admin`, `manager`, `general`, `lab`, `finance` or `client` (a client entry lists its client record IDs in `"client_ids"`). A missing or unknown role is treated as `general` (a warning is logged), never as admin.
- Emails only need the form `name@domain`, so intranet addresses such as `ops@site.local` work.

---

### Data Schema

`data/reports.csv` headers:

```
BoreholeID, ProjectName, SiteName, Latitude, Longitude, GroundElevation_mRL,
StartDate, EndDate, DrillingMethod, DrillRig, CoreSize, BoreholeDiameter_mm, TargetDepth_m, FinalDepth_m,
CasingInstalled_mm, GroundwaterDepth_m, GroundwaterEncountered, SoilDescription,
USCS_Class, Avg_SPT_N60, Contractor, LoggingGeologist, Remarks, SubmittedBy
```

Rules enforced by the API:

- `BoreholeID`, `ProjectName`, `SiteName`, `StartDate`, `EndDate`, `DrillingMethod`, `FinalDepth_m` and `Contractor` are required.
- `CoreSize` is empty or a wireline size `AQ`, `BQ`, `NQ`, `HQ`, `PQ`. Choosing one in the form fills the nominal hole diameter (48, 60, 75.7, 96, 122.6 mm). Logs saved by older versions simply have these two columns empty.
- `BoreholeID` must be unique (case-insensitive); a duplicate returns `409`. It may not contain `/ \ ? # %` or control characters.
- Dates use `YYYY-MM-DD` and `StartDate` may not be after `EndDate`; numeric fields must be finite numbers; latitude/longitude must be in range.
- `SubmittedBy` is set from the signed-in user and `BoreholeID` cannot be changed after creation; clients cannot overwrite them.
- A `reports.csv` saved by Excel as "CSV UTF-8" (with a byte-order mark) is read normally.
- Writes are atomic (temp file + rename), so a crash can never leave a half-written CSV. A CSV with *fewer* known columns is migrated on the next write; one with *unknown* columns is rejected with `409` instead of being overwritten.

---

### Features at a Glance

The side menu (bottom bar on phones, the rest under *More*) is grouped the way a soil investigation job runs. Each role sees only its own groups.

- **Commercial operations**
  - **Projects:** status from tender → contract → ongoing → reporting → completed, project leader, services and contract value. A project's page (the hub) gathers its boreholes (logs whose *Project* is the project name), CPT, field worksheets, lab tests, analyses, reports, quotations, contracts and invoices, each with an *Add* button that fills in the project.
  - **Clients:** contractors, state-owned companies (BUMN), private owners and government agencies, each with a price tier (client or internal/group price).
  - **Quotations:** items picked from the price list (client or internal price) or pasted from Excel; discount, VAT 11% and total calculated; numbered QUO-YYYY-NNN; mobilisation/demobilisation priced or stated as excluded; a price check flags items below the internal price and refuses items below a minimum selling price; printable with the company letterhead, the exclusions and the amount in words.
  - **Contracts:** contract number, value (incl. VAT), dates, signatories, payment terms in % and the signed documents. Each term shows its invoice, or a *Create invoice* button.
- **Field work**
  - **Boreholes** (start page) and **New log** — see below.
  - **CPT / sondir:** mechanical sondir (kg/cm²) or electric CPT/CPTu (MPa, kPa) — readings pasted from Excel or read from the data logger's CSV file. Interpretation: corrected cone resistance qt, friction ratio, pore pressure ratio Bq, soil behaviour type index Ic and zone (Robertson 2009), su for clays, φ' for sands, and the dissipation test (t50, ch after Teh & Houlsby).
  - **Field worksheets:** one form per kind of work, with the company's document numbers, calculation, charts, an *Example* fill, the standards it follows, a field QC status (waiting / passed / redo) and an A4 print: daily report and daily HSE report, field work instruction, coordinate table; GPS point description and logsheet, topographic points, traverse (Bowditch adjustment, closure 1:X), levelling (rise & fall, misclosure); pocket penetrometer, SPT correction (N60, (N1)60), field vane shear, permeability (falling, rising and constant head; Lugeon packer test), test pit, field CBR, plate load test; resistivity 1D and 2D (geometric factor, apparent resistivity, pseudo-section), downhole and crosshole seismic (interval velocities, Gmax, Vs30), thermal resistivity (needle probe).
  - **Compaction control and site safety:** the daily report also records site conditions (weather list, ground, access, rainfall, fit for work), delays with hours lost, materials, crew and the site manager's direction; the pre-drilling checklist / permit to work (01.05) gives *fit to start* when no critical item is answered No, with OSHA excavation slopes and a JSA; sand cone field density (03.09, SNI 2828:2011 / ASTM D1556) gives the relative compaction per point against a Proctor test picked from the laboratory; DCP (03.10, ASTM D6951 and the Bina Marga DCP guideline) gives the DCP index and CBR per layer.
  - **Monitoring instruments** (03.11): piezometers, groundwater wells, inclinometers, settlement plates and extensometers with readings pasted from Excel, change since the base reading, rate per day, alert / action alarms, time charts and inclinometer displacement profiles; instruments in alarm are counted on the management overview.
  - **Coordinates & maps:** latitude/longitude ⇄ UTM (WGS84) for a pasted table, and Google Earth (KML) files of the points or of a whole project (boreholes, CPT and field points).
- **Laboratory**
  - **Laboratory tests:** raw data per test with the calculation, chart and standard of each: water content & density, specific gravity, grain size with hydrometer, Atterberg limits, Proctor compaction, CBR, unconfined compression, UU and CU triaxial (Mohr circles), direct shear, consolidation (e–log p, Cc, Cr, σ'p, cv), swelling, Los Angeles abrasion, sulfate soundness and slake durability; soil and groundwater chemistry (pH, sulfate, chloride, resistivity, loss on ignition → sulfate exposure class S0–S3 after ACI 318-19 / SNI 2847:2019 with cement type, w/cm and f'c, and the FHWA/AASHTO corrosion indicators for steel piles), laboratory permeability (constant and falling head, k at 20 °C), point load index (Is(50), estimated UCS, ISRM classes), relative density of sands (ASTM D4253/D4254) and dispersivity (crumb, pinhole, double hydrometer). Results feed the engineering analyses.
  - **Sample register:** every sample taken in the boreholes, with the tests requested or done on it. Tick samples and tests to send a laboratory instruction (the tests appear as *requested*), and print sample labels with a QR code; the lab form reads the label code.
  - **Results summary:** all finished results per sample in one table, exported to CSV or printed for the report.
  - **Laboratory quality (ISO/IEC 17025):** **sample receipts** (condition on arrival, deviations, customer consulted, storage, chain of custody, retention and disposal), the equipment used per test with its calibration checked on the test date, a statement of measurement uncertainty, review and authorisation of results by someone other than the person who entered them (changed results need a new authorisation), and **nonconformities** with correction, impact on earlier results and corrective action. Whether unauthorised results may be used is set in **Operations settings**.
- **Engineering**
  - **Engineering analyses:** shallow foundation bearing capacity (Vesic/De Beer/Hansen factors) and a bearing table over several widths and depths (with a warning below FS 3), pile capacity from SPT (Decourt) with a capacity-versus-length chart, consolidation settlement (2:1 stress spread), liquefaction (Idriss & Boulanger 2014), SPT correction, and the seismic site class and design spectrum after SNI 1726:2019 (whose PGA_M can be taken as amax in the liquefaction analysis). Retaining walls (cantilever or gravity): Rankine or Coulomb earth pressure, Mononobe–Okabe for the seismic case, overturning, sliding, eccentricity and bearing checks with a to-scale section and pressure diagram (the defaults reproduce Das' cantilever wall example). Slope stability: infinite slope with seepage, and circular slips by simplified Bishop (with the ordinary method of slices) over an automatic grid search, up to 5 layers, phreatic line or ru, crest surcharge and kh; the critical circle is drawn with the next ones and classed after SNI 8460:2017 (the defaults reproduce the ACADS benchmark 1(a)). *Use field and lab data* fills the inputs from the borehole's strata, SPT, groundwater and lab results. All results are preliminary and say so.
  - **Client reports:** the soil investigation report, built from a **template per project type** (building / high-rise, bridge, road / toll road, port / marine structure, dam / embankment, railway, industrial plant, slope / landslide, general). Each template is an ordered section outline (e.g. high-rise: executive summary, project and site, scope and standards, field investigation, laboratory testing, subsurface profile and groundwater, design parameters, bearing capacity, settlement, seismic site class, liquefaction, foundation recommendation, excavation and dewatering, pile design, monitoring, limitations). Sections are filled from the project's data where the app has it (boreholes, strata, SPT, CPT, field worksheets, lab results, SPT and lab statistics per soil class, analyses of the matching type) and each has its own editable text; sections can be renamed, reordered, left out or added. An **annex list** is picked from the project's records and files (bore logs, CPT plots, lab and field sheets, photos, calibration certificates of the equipment used, site plan), and a **standards picker** (the worksheet standards plus SNI 8460, SNI 2827, Eurocode 7, FHWA GEC 5/10/12 …) prints the list of references. Reports go through the approval flow (drafter → reviewer → approver, which fills prepared / reviewed / approved by). A **new version** (v2, v3 …) of an approved report keeps its number and needs a revision note; when it is approved the earlier version is marked superseded. Reports saved by older versions stay valid: their summary, scope and recommendations print as sections and they start the flow as drafts.
  - **Integrity seal:** when a report is approved, and when a lab result is authorised, the issued content is written as canonical JSON (sorted keys, UTF-8) with the issuer and time and hashed with SHA-256; the seal stores the hash, the content, the issuer and the time. The print shows a short code (`XXXX-XXXX-XXXX`) and a QR code that open the public page `/verify/<code or hash>` (no sign-in), which shows only the kind of document, number and title, project, issuing company, date and status: *valid*, *superseded* (a newer version or authorisation was issued) or *revoked* (approval reopened or authorisation withdrawn). The staff view of an approved report also says when the project data changed after it was issued.
- **Finance:** **Invoices** (from a contract term or free items; VAT, PPh 23 withholding, payments, outstanding and overdue status; printable) and the **Price list** (client price, internal/group price, minimum price, standard exclusions; import from Excel; a rate build-up per item — equipment, labour, consumables, operations and overhead per hour × hours per unit, plus contingency, risk premium and margins — gives the cost per unit and the calculated internal and client prices next to the published ones).
- **Work queue:** **Approvals** — every document with an approval flow goes drafter → reviewer → approver (submit, review, approve, return with a note, reopen), with its history; records in review are locked, approved ones cannot be deleted, and one person cannot review or approve their own submission (switchable in company settings for very small teams). **Management overview** for directors: commercial pipeline, contracts, receivables and NPAR, projects against budget, guarantees, equipment, maintenance, purchasing, assets and performance.
- **Work coordination:** **project tasks** (phase tasks per service — reconnaissance, mobilisation, field data, processing and laboratory, analysis, report, demobilisation — created once when a project reaches contract or ongoing, or with *Create standard tasks* on the project page, dated over the project period; assignee, priority, checklist, blocked reason and status history; field staff change the status of tasks assigned to them), **My tasks** (overdue first, with a count in the menu), a **task board** per project, **field submissions** (the field team sends a day's daily report, worksheets, CPT, logs and attachments to the office — and to the laboratory when samples go with it; the office acknowledges, processes, finishes or returns it with a note; sent packages are locked and kept with their history), the **crew roster** (who is deployed where and when, man-days per project, medical clearance and safety induction warnings 14 days ahead, daily rates only for management and finance) and **laboratory work orders** (from the tests requested in the sample register or by hand; due date from turnaround targets per test category in working or calendar days, set in **Operations settings**; status and progress follow the tests and their authorisation; KPIs for average turnaround, on-time share, overdue and awaiting review; a test queue by category). Live views: `/api/erp/work/*`.
- **Commercial ERP:** **Pricing & budgeting decisions** (project cost budget from the price list's cost per unit, mobilisation, a 16-factor project difficulty index with region zones A–N giving the risk premium, margin, bid price, minimum client price and cost/revenue ratio; an approved decision turns into a quotation), **client decisions**, **weekly work plans** (Gantt, weekly budget drawdown and realisation, S-curve, checks against the pricing decision), **bank guarantees & SKBDN** (expiry warnings), contracts of kind contract, SPK, SPMK or subcontract, **client cards** (payment record, rating) and **receivables** (aging by due date and by invoice date; invoices older than 90 days move to the NPAR committee, with collection notes, and an expected credit loss allowance per aging bucket after PSAK 109). Weekly work plans also show earned value (PV, EV, AC, CPI, SPI, EAC, TCPI), and pricing decisions for government clients are checked against the AHSP indirect cost range (Permen PUPR 8/2023) or the consultancy direct-cost guide. Factors, premiums, margins and limits are set in **Pricing policy**.
- **Logistics, purchasing, assets and people:** **equipment register** (live status, calibration and service due), **mobilisation & demobilisation**, **maintenance work orders** (parts, costs, downtime; availability, MTBF and MTTR per item after EN 13306), **vendors** with **vendor evaluations** (weighted scores, approved / conditional / blocked, re-evaluation date, after ISO 9001 8.4), **procurement cards** (request, quotation comparison with a minimum number of quotes, approval) and **purchase orders** (goods receipt, vendor invoice), **fixed assets** (tax depreciation after PMK 72/2023 groups 1–4 and buildings, book depreciation after PSAK 216, schedules, disposals) and **work plan & performance cards** (weighted KPIs and competencies; staff see only their own card).
- **Data & references**
  - **Geo AI:** questions in plain language, answered from the logs, with the data rows used shown as evidence.
  - **Summaries** and **Dashboard** (borehole count by drilling method, USCS class per log, final depth ranges, groundwater-encountered rate, and metres logged per soil class in the strata).
  - **Data checks** (administrators and managers): duplicate or look-alike borehole IDs, strata that overlap, leave gaps or end above the final depth, depth data deeper than the hole, SPT N above 100 or above 50 blows per increment without a recorded refusal (ASTM D1586 / SNI 4153) and sudden N jumps within one stratum, missing coordinates or elevation, lab tests and sample receipts whose borehole or sample is not in the logs, lab results done but not authorised for more than N days, and CPT without readings; each with a link to the record.
  - **Worksheet list:** every worksheet by document number (01 General … 05 Laboratory), opened blank or filled with example data.
  - **Standards:** the SNI and ASTM standards per kind of work.
- **Administration** (admins): **Users**, the **Activity** log and **Company settings** (name, address, NPWP, bank account and signatory printed on quotations, invoices, worksheets and reports).
- Attachments (contracts, lab sheets, field data) are PDF, JPEG, PNG, CSV, TXT, ZIP, XLSX or DOCX up to 5 MB each and are stored with the data, so on the free Neon plan they share its 0.5 GB.
- Business API: `GET /api/schemas` (record definitions and what the signed-in role may open), `GET/POST /api/records/{entity}`, `GET/PUT/DELETE /api/records/{entity}/{id}` (send `expected_updated_at` with `PUT` to detect conflicting edits; a record still referenced elsewhere cannot be deleted), `POST /api/analyses/run`, `GET /api/worksheets` (worksheet list with standards and examples), `POST /api/worksheets/calc` (calculate without saving), `GET /api/samples`, `POST /api/tools/coordinates`, `POST /api/tools/kml`, `GET /api/export/kml?project_id=`, `POST /api/files`, `GET /api/files/{id}`, `GET /api/client-reports/templates`, `GET /api/client-reports/{id}/content` (report content; frozen at issue), `GET /api/data-checks?days=7`, `GET /api/verify/{code or hash}` (public), `GET /api/client/overview`, `/api/client/reports/{id}`, `/api/client/boreholes/{id}`, `/api/client/projects/{id}/lab` (client accounts), `PUT /api/users/{email}/clients`. Entities: `clients`, `projects`, `rates`, `quotes`, `contracts`, `cpt`, `field_activities`, `lab_tests`, `analyses`, `project_reports`, `invoices`, `settings`.
- **About:** primer on soil boring with the Indonesian standards (SNI) used in practice.
- **Language:** Bahasa Indonesia (default) or English, switched at the bottom of the side menu. Messages from the server, calculation notes, summary texts and dates (dd/mm/yyyy) follow the chosen language.

### Depth data, profile, bore log sheet, photos and map

Open a borehole from the **Boreholes** list. Its section menu holds:

- **Profile:** the borehole to depth scale: a graphic log whose column width follows grain size (fine soils narrow, coarse soils wide), USCS labels, samples, groundwater and end of hole, next to SPT N plotted against depth (hollow points = refusal).
- **Strata:** from/to depth, USCS group, soil or rock description. Layers may not overlap; a new row starts where the previous one ended.
- **SPT:** blows for the 150 mm seating drive and the two 150 mm test increments; N is calculated. For refusal (e.g. 50 blows) enter the test penetration reached in mm (reported as `50/80mm`). Decimal commas (1,5) are accepted.
- **Samples:** depth range, AGS4 sample type (U, UT, TW, P, D, B, SPTLS, C, W) and reference.
- **Core runs:** TCR, SCR and RQD in % (SCR ≤ TCR, RQD ≤ SCR are checked).
- **Photos:** core boxes and site photos from the camera or the gallery; they are reduced to at most 1600 px (JPEG) in the browser before upload and stored with the data (max. 30 per borehole, 2 MB each).
- **History:** every change to the log, its depth data and photos, with user and time.
- **Bore log (print / PDF):** an A4 sheet per 15 m (one sheet up to 20 m) with header data, depth scale, graphic log (patterns by USCS group), descriptions, samples, SPT N graph, core TCR/RQD bars, groundwater and end of hole. Use the browser's *Save as PDF*.

Changes are saved with the bar at the bottom (*Save depth data* / *Discard changes*). If someone else saved the same borehole in the meantime, saving is refused (`409`) instead of overwriting their work. The **map** (*Show map* on the Boreholes page) places every borehole with coordinates on OpenStreetMap; click a point to open it.

A borehole's status in the list: *Drilling now* while its end date is today or later; *Depth data complete* when strata reach the final depth (within 0.5 m) and there is at least one SPT; otherwise *incomplete* or *no depth data yet*.

The depth data also goes into the AGS4 export (GEOL, ISPT, SAMP, CORE). API: `GET/PUT /api/details/{BoreholeID}` (send `expected_updated_at` to detect conflicting edits), `GET /api/depth-overview` (strata and SPT of every borehole, for the list), `POST /api/photos`, `GET/DELETE /api/photos/{id}`.

### Working offline in the field

The app is installable ("Add to home screen") and keeps its own files in the browser, so it opens without a connection. A log submitted while offline is kept on the device, tied to the user who made it, and sent with that user's sign-in when the connection is back (also retried every minute and when the app is reopened). Waiting logs appear at the top of the Boreholes list as *Waiting to be sent*; a log the server refuses (e.g. the Borehole ID already exists) stays there with the reason, to retry or discard. Viewing data, depth data and photos needs a connection.

### Account security

- **Two-step verification (TOTP):** *Account & security* → scan the QR code with any authenticator app (Google/Microsoft Authenticator, Aegis, ...). Sign-in then asks for the 6-digit code. Admins can turn it off for a user who lost their phone.
- **Recovery codes:** 10 one-time codes, created when two-step verification is turned on or at any time on the same page. Each one can replace an authenticator code, or set a new password via *Forgot password?* on the sign-in page.
- **Password reset by email:** optional. Set `SMTP_HOST`, `SMTP_PORT` (587, or 465 for SSL), `SMTP_USER`, `SMTP_PASSWORD`, `SMTP_FROM`, and `APP_BASE_URL` (on Vercel the production domain is used automatically). The link is valid for 30 minutes and works once. The same server sends admins a note for every account request. Any SMTP service works; free ones without a credit card include a Gmail account with an [app password](https://support.google.com/accounts/answer/185833) (`smtp.gmail.com`, port 587, about 500 mails a day), Brevo (300 a day) and Mailjet (200 a day).
- **Sign-in lockout:** 5 failed attempts per email in 15 minutes. The counter is stored with the data (file or database), so it holds across several app instances.
- **Activity log:** admins see every change (logs, depth data, photos, accounts) in the *Activity* tab; other users see the history of a borehole. The newest 5000 events are kept; passwords and codes are never logged.

### Server security

- The server is written in Rust: safe Rust has no out-of-bounds memory access (indexing is bounds-checked), no use after free and no data races. The server crate forbids `unsafe` code (`unsafe_code = "forbid"` in `server/Cargo.toml`); its dependencies are widely used crates pinned in `Cargo.lock`.
- TLS (Postgres, SMTP, the AI server) uses rustls with built-in root certificates; there is no OpenSSL.
- Request bodies are limited to 16 MB; SQL is always parameterised; document and file names are checked so they cannot leave the data folder; tokens and codes are compared in constant time; passwords are hashed with PBKDF2-HMAC-SHA256 (600,000 iterations).
- Responses carry `X-Content-Type-Options`, `Referrer-Policy`, `Cache-Control: no-store` for the API, and for the UI a Content-Security-Policy, `X-Frame-Options: DENY` and cross-origin isolation (COOP/COEP). CORS only allows the origins listed in `CORS_ORIGINS`.
- The Docker image runs as an unprivileged user (uid 10001) and contains only the binary and the built UI on top of `debian:bookworm-slim`.
- CI runs `clippy` with warnings as errors, `cargo audit` against the RustSec advisory database and `npm audit` for the UI packages on every push and pull request; `Cargo.lock` and `package-lock.json` pin every dependency.

### Android app

The Android app (`android/`, Kotlin, Android 8.0 or newer) opens https://soilboring.vercel.app in a WebView and adds what a browser tab does poorly in the field:

- photos from the camera or the gallery for any upload field (camera photos are also kept in Pictures/SoilBoring);
- the GPS position for boreholes and survey points (permission asked when a page first needs it);
- exports (CSV, KML, AGS4, recovery codes) saved to Download/SoilBoring;
- *Print / save as PDF* through the Android print dialog, on A4;
- the back button inside the app, and a retry screen when there is no connection and nothing is stored yet.

Offline logging works as in the browser. Sign-in and offline logs stay on the phone (no cloud backup).

**Install:** download the APK from [Releases](https://github.com/Ariastiadi/SoilBoring/releases/latest), or add `https://github.com/Ariastiadi/SoilBoring` in [Obtainium](https://github.com/ImranR98/Obtainium) or Komi Store to get updates.

**Build and release:** the `android` workflow builds the APK on every change under `android/` (workflow artifact). To release, raise `versionCode` and `versionName` in `android/app/build.gradle.kts` and update `android/release-notes.md`: the next run on `main` finds no release for that version yet, signs the APK and publishes the release `v<versionName>` (pushing that tag does the same). Signing uses the repository secret `SIGNING_KEY` (first line the keystore password, then the PKCS12 keystore with alias `soilboring` in base64); without it the APK is signed with a debug key and no release is made. A fork pointing at its own deployment changes `HOST` in `MainActivity.kt`.

### AI without an API key: Qwen on this device

Geo AI works on every deployment, also without any AI server or key: the browser runs a small open model (Qwen 2.5 1.5B or 0.5B, GGUF from Hugging Face) with llama.cpp compiled to WebAssembly ([wllama](https://github.com/ngxson/wllama)), the same approach as the browser engine of [talkdude](https://github.com/Ariastiadi/talkdude).

- Open **Geo AI**, pick a model and press **Download** once (about 1 GB for 1.5B, 400 MB for 0.5B). It stays in the browser's private storage; later visits start right away and answers work offline.
- The server only supplies the most relevant data rows (`POST /api/ai/prompt`, sized for the model's short context); the question and the answer never leave the browser. No cost, no account, no usage limit.
- Summaries and Dashboard then offer **Write summary with Qwen (this device)** instead of the server narrative.
- The engine (`wllama.wasm`) is fetched from jsDelivr and checked against the SHA-256 of the exact version in `package-lock.json`. The page is cross-origin isolated (COOP/COEP) so the model can use several CPU threads; WebGPU is used on desktops when available.
- Needs a recent Chrome, Edge or Firefox (Safari uses a slower compatibility build); not in private windows. Small models give simpler answers than large server models; when `OLLAMA_URL` is set, Geo AI offers both.

---

### AGS4 export

Choose a project in the **Project** filter of the Boreholes page and pick **Export → AGS4 for the chosen project** (or call `GET /api/export/ags?project=<name>`). The file follows AGS4 edition 4.1.1, the ground-investigation data format read by gINT, HoleBASE, OpenGround and similar tools, and passes the official AGS4 checker ([python-ags4](https://pypi.org/project/python-ags4/)). The tests read every export back with the AGS4 rules and compare it byte for byte with reference exports that passed that checker (`server/tests/ags_diff.rs`).

| App field | AGS4 |
| --- | --- |
| BoreholeID, ground level, final depth, start/end date, lat/long (as D:M:S, WGS84), site | `LOCA` |
| Drilling method | `LOCA_TYPE` / `HDPH_TYPE` (standard codes: W, RO, RC, AUGH, SCP, HA; other methods get M1, M2 … listed in `ABBR`) |
| Hole 0 m to final depth, drill rig (`HDPH_EXC`), wireline core size (`HDPH_BTYP`), logging geologist, contractor | `HDPH` |
| Borehole / casing diameter (nominal Q-series hole size when only the core size was logged) | `HDIA` / `CDIA` |
| Groundwater depth (when encountered) | `WSTG` |
| USCS class, average SPT N60, target depth, soil description, remarks | `LOCA_REM` |
| Strata (from/to, USCS, description) | `GEOL` |
| Each SPT (seating, test drive, N or refusal) | `ISPT` |
| Samples (depth, type, reference) | `SAMP` |
| Core runs (TCR, SCR, RQD) | `CORE` |

Depth groups are only written for boreholes that have depth data; nothing is invented from the log's single soil description or average N60. Text is converted to ASCII as AGS4 requires (é → e).

### AGS4 import

**Boreholes → Import / export → Import AGS4 file…** (admin, manager, field users) reads an AGS4 file (and basic AGS3 files) back into the app: `LOCA`, `HDPH`, `HDIA`, `CDIA`, `GEOL`, `ISPT`, `SAMP`, `CORE`, `WSTG`/`WSTD` (`WSTK` in AGS3) become logs and depth data, and the laboratory groups `LNMC`, `LLPL`, `GRAG`, `LDEN`, `LPDN`, `CMPG`, `SHBG`, `PTST`, `RPLT`, `RELD` and `GCHM` (`CLSS` in AGS3) become finished lab test results. The preview lists what will be created, overwritten or skipped, the rows per group, and errors and warnings from the AGS4 rules (GROUP/HEADING/UNIT/TYPE/DATA order, field counts, key fields and parent rows, unknown groups, units converted such as ft → m). Boreholes that already exist are skipped or overwritten, as chosen; field users can only overwrite their own logs. An export followed by an import gives the same logs and depth data (the SPT blows per 150 mm increment travel in `ISPT_INC`/`ISPT_PEN`). API: `POST /api/import/ags/preview`, `POST /api/import/ags`.

---

### Project Structure

```
server/                # Rust crate soilboring-server (library + binary soilboring); see server/ARCHITECTURE.md
  src/
    main.rs, cli.rs    # binary: serve, create-user, list-users, seed-demo, print-config, healthcheck
    app.rs             # routes, security headers, CORS, body limit, the built UI, startup
    auth.rs            # users, password hashing, tokens, login throttle, 2FA, recovery codes
    details.rs         # depth data (strata, SPT, samples, core runs) and photos
    audit.rs           # activity log
    mailer.rs          # optional password-reset email (SMTP)
    analytics.rs       # dashboard/summary stats, AI context, narrative cache
    validate.rs, models.rs  # request validation
    ollama_client.rs
    storage.rs         # locked, atomic CSV storage
    ags.rs, ags_import.rs   # AGS4 export and import
    config.rs          # ORG_NAME, APP_TIMEZONE and other settings
    docstore.rs        # file or Postgres (DATABASE_URL) storage
    entities.rs, fields.rs  # business record definitions (from data/entities.json)
    records.rs         # validation, totals, numbering, references, files, permissions
    client_reports.rs  # report templates, versions, report content, client portal data
    seals.rs           # SHA-256 integrity seal and the public verify view
    data_checks.rs     # data checks page
    eng/               # bearing capacity, pile capacity, settlement, liquefaction, retaining walls, slopes
    analysis_runner.rs # runs an analysis from borehole and lab data
    calcbase.rs        # shape of worksheet results (values, tables, charts, notes)
    sheets.rs          # worksheet catalogue (from data/sheets.json)
    calc/              # worksheet, laboratory and CPT calculations
    seismic.rs         # site class and design spectrum (SNI 1726:2019)
    geo.rs             # UTM conversion and KML files
    erp_*.rs           # operations, laboratory quality, work coordination, commercial ERP
    seed_demo.rs       # synthetic demo logs
    routers/           # one module per API area
  data/                # entities.json, sheets.json, disposable_domains.txt (compiled in)
  tests/               # API tests (tests/api), calculation and differential tests, fixtures
api/index.rs           # the Vercel function (the same server, Rust runtime)
frontend/
  src/
    App.tsx            # side menu / bottom bar, pages
    tabs/              # Boreholes (DailyReportData), New log (DailyReportForm), Geo AI, Summaries,
                       #   Dashboard, Users, Activity, About, Business (projects ... invoices), Analyses,
                       #   Worksheets (worksheet list, standards, coordinates, sample register, lab summary)
    records.tsx        # forms, lists and views built from /api/schemas
    worksheets.tsx     # worksheet results, charts, example and calculate tools
    nav.ts             # page keys and links between pages
    BoreholeDetail.tsx # depth data, photos, history of one borehole
    Profile.tsx        # graphic log + SPT plot, mini soil columns
    BoreLog.tsx        # printable A4 bore log
    BoreholeMap.tsx    # Leaflet map
    soil.tsx           # USCS patterns, colours, grain-size widths
    ui.tsx             # page heading, dd/mm/yyyy date field, icons
    i18n.ts, i18n-id.ts# Bahasa Indonesia / English, server messages translated
    outbox.ts          # logs saved offline
    localai.ts, LocalAI.tsx  # Qwen in the browser
    api.ts, Login.tsx, Security.tsx, ChangePassword.tsx, unsaved.ts, styles.css
  public/              # sw.js (offline), manifest.webmanifest, icons
android/
  app/src/main/java/.../MainActivity.kt  # WebView app: camera, GPS, downloads, printing
  release-notes.md     # notes of the next release
scripts/
  docker-entrypoint.sh # container start: fixes ./data ownership when started as root, drops to the app user
archive/               # original templates and spec (not used at runtime)
data/                  # runtime data; contents are git-ignored
Cargo.toml, Cargo.lock # workspace: the server crate and the Vercel function
Dockerfile             # single-service image (UI + API), used by Docker Compose and Render
render.yaml            # Render blueprint
vercel.json, .vercelignore  # Vercel deployment
```

---

### Tests & CI

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace                                  # unit, differential and API tests (file mode)
TEST_DATABASE_URL=postgresql://user:pass@localhost:5432/scratch \
  cargo test -p soilboring-server --test api            # API tests in Postgres mode
cd frontend && npm ci && npx tsc -b && npm run build
```

The API tests (`server/tests/api`) call the server in process and check paths, status codes, JSON and the exact error texts the UI translates. In Postgres mode they **empty the database before every test**: point `TEST_DATABASE_URL` at a scratch database only. `server/tests/README.md` explains the harness.

GitHub Actions (`.github/workflows/ci.yml`) runs on every push to `main` and on pull requests: the frontend type check and build; `cargo fmt`, `clippy` with warnings as errors and all tests; the API tests against a Postgres service; a build and smoke test of the Docker images (health check, non-root user); and a security job with `cargo audit` (RustSec advisories for every locked crate) and `npm audit --omit=dev --audit-level=high` (fails on high or critical advisories in the UI's packages).

---

### Docker (single VM)

Build and run the full stack behind one port (frontend at `/`, backend at `/api`):

```bash
cp .env.example .env
# edit .env: set AUTH_TOKEN_SECRET (required) and, for a fresh install, ADMIN_EMAIL / ADMIN_PASSWORD
docker compose build
docker compose up -d
```

`docker compose` refuses to start without `AUTH_TOKEN_SECRET`. Generate one with `openssl rand -base64 48`. Remove `ADMIN_PASSWORD` from `.env` after the first start.

Other settings: `AUTH_TOKEN_TTL`, `HTTP_PORT` (default 80), `OLLAMA_URL`, `OLLAMA_MODEL`, `OLLAMA_API_KEY`. The Docker UI always talks to its own origin (`/api` is proxied by nginx).

Manage users inside the stack as the app user, e.g. `docker compose exec -u app backend soilboring create-user you@example.com --role admin` (or `soilboring list-users`, `soilboring seed-demo`).

The root `Dockerfile` builds one image in three stages: Node builds `frontend/dist`, Rust builds `soilboring` (release profile, `--locked`), and a `debian:bookworm-slim` runtime holds only the binary, the UI and an unprivileged user `app` (uid 10001), with `DATA_DIR=/app/data` and `FRONTEND_DIST=/app/ui`. It listens on `$PORT` (default 8000), and its `HEALTHCHECK` runs `soilboring healthcheck`, so the image needs no curl. Run on its own (`docker run -p 8000:8000 ...`) it serves the UI and the API on one port.

Notes:

- Data persistence: `./data` on the host is bind-mounted at `/app/data`. The server runs as the unprivileged user `app`; Compose starts the container as root only so the entrypoint can fix the ownership of `./data`, then it drops to `app` before starting the server.
- Ollama on the host: the default `OLLAMA_URL` is `http://host.docker.internal:11434/api/chat` (works on Linux too thanks to `extra_hosts`). For a containerized Ollama, add an `ollama` service and point `OLLAMA_URL` at `http://ollama:11434/api/chat`, with a volume for the models.
- The nginx proxy allows AI requests up to 180 s. Both services have health checks (backend: `/api/health`, frontend: the start page).
- Terminate TLS in front of this stack (reverse proxy or load balancer); the app itself speaks plain HTTP.

---

### Deploy on Vercel (free) with a Neon database

Vercel's Hobby plan and Neon's free Postgres need no credit card, and both accept "Sign in with GitHub". `vercel.json`, the root `Cargo.toml` and `api/index.rs` hold the whole setup: Vercel builds the UI (`frontend/dist`) and serves it as static files, and runs the Rust server as one function (Vercel's Rust runtime) for everything under `/api`, so UI and API share one address.

1. **Vercel:** Add New → Project → import this repository; keep the detected settings.
2. **Database:** in the Vercel project open *Storage* → *Create* → **Neon** (free) and connect it with the prefix `DATABASE`; Vercel then sets `DATABASE_URL` itself. Or create a Neon project yourself and add its connection string as `DATABASE_URL`.
3. Optionally add `ORG_NAME`, `APP_TIMEZONE`, `ADMIN_EMAIL` under *Environment Variables*. Then deploy.
4. Open the site: as long as no account exists, the sign-in page offers **Create admin account**. Do this right after the first deploy (or set `ADMIN_EMAIL`, so only that address can be used).

Without `DATABASE_URL` the app still starts, but keeps its data in `/tmp`, which Vercel wipes regularly. `vercel.json` gives the UI the same security headers as the server; the app page, `sw.js` and the manifest are revalidated on every visit (`no-cache`), so every deployment reaches the browsers, and asset files are cached for a year under hashed names. `vercel.json` places the function in `cle1` (Ohio), next to Neon's AWS US East 2; pick the matching Vercel region if your database lives elsewhere. Every push to `main` redeploys.

### Backups and uptime

- **Daily database backup:** `.github/workflows/backup.yml` runs every night at 02:17 WIB (and on demand from the Actions tab). It dumps the database with `pg_dump`, encrypts the file with AES-256 (`openssl`, PBKDF2) using the passphrase in the `BACKUP_KEY` secret, and keeps it 30 days as a workflow artifact. Set the repository secrets `BACKUP_DATABASE_URL` (the same connection string as `DATABASE_URL` on Vercel) and `BACKUP_KEY` (a long random passphrase kept somewhere safe outside GitHub); without them the job only reports that backups are not set up. The file is encrypted because artifacts of a public repository can be downloaded by any signed-in GitHub user. To restore, download the artifact and run:

  ```bash
  openssl enc -d -aes-256-cbc -pbkdf2 -iter 200000 -in soilboring-db-YYYY-MM-DD.dump.enc -out db.dump -pass pass:'<BACKUP_KEY>'
  pg_restore --clean --if-exists --no-owner --no-privileges -d "<DATABASE_URL of the target database>" db.dump
  ```

  GitHub pauses scheduled workflows of a repository without commits for 60 days; a commit (or *Enable workflow* in the Actions tab) starts them again.
- **Uptime:** point a free monitor such as [UptimeRobot](https://uptimerobot.com) (50 monitors, every 5 minutes, no card) at `https://<your-site>/api/health`. That endpoint does not touch the database, so the checks do not keep Neon's compute awake.

### Deploy on Render with a Neon database

Render's web service has no persistent disk and Neon's free Postgres keeps the data. Render may ask new accounts for a credit card even for the free plan.

1. **Neon:** create a project and copy the connection string (`postgresql://...`). Keep Neon and Render in the same region (`render.yaml` uses Ohio, matching Neon's AWS US East 2); every request talks to the database, so a long distance between them makes the app slow.
2. **Render:** New → Blueprint → pick this repository. Render reads `render.yaml` and creates one Docker web service from the root `Dockerfile` (UI and API together).
3. When asked, fill in `DATABASE_URL` (the Neon string), `ADMIN_EMAIL` and `ADMIN_PASSWORD` (the first admin, created while there are no users; or leave the password empty and use **Create admin account** on the sign-in page), and optionally `ORG_NAME`. `AUTH_TOKEN_SECRET` is generated by Render.
4. After the first sign-in, remove `ADMIN_PASSWORD` from the service's environment (the account stays).

Notes: the free service sleeps after 15 minutes without visitors, and the first request then takes about a minute. Every push to `main` redeploys. To move to a VPS later (Docker Compose, Coolify, Dokploy …) keep `DATABASE_URL`, or export the logs as CSV first.

To try the database mode locally: `DATABASE_URL=postgresql://user:pass@localhost:5432/db cargo run -p soilboring-server --bin soilboring` (the table is created automatically).

---

### Upgrading from an earlier version

1. **Back up `data/users.json` before pulling.** It is no longer tracked by git, so `git pull` removes the old tracked copy from your working tree. The previous file also lived in the public history of this repository: consider every password in it exposed and change them (Change Password, or Reset Password in the Users tab).
2. Set `AUTH_TOKEN_SECRET` (Docker requires it). Everyone has to sign in again once.
3. The AI, dashboard and summary endpoints now require sign-in; any script calling them needs a bearer token from `/api/auth/login`.
4. `OLLAMA_URL` no longer has a localhost default; set it to turn AI on.
5. Docker: the `./data` folder is re-owned by the container's app user on first start.
6. Check that every entry in `data/users.json` has `"role": "admin"` or `"role": "general"`; an entry without a role is now a general user.
7. From the Python server: nothing to migrate. The Rust server reads and writes the same files and the same database table, and existing passwords and sign-ins stay valid. `python -m backend.app.manage ...` is now `soilboring ...`, `scripts/seed_demo_data.py` is `soilboring seed-demo` (same logs for the same seed), and the backend image in Docker Compose is built from the root `Dockerfile`.

---

### Tips for New Users

- Ensure the server (`http://localhost:8000`) and frontend (`http://localhost:5173`) are both running.
- If you see auth errors, verify your account exists (`soilboring list-users`, or `cargo run -p soilboring-server --bin soilboring -- list-users` from a checkout).
- To reset logs, delete `data/reports.csv`; it is recreated on the next save.

### Tips for Power Users

- In development, point `VITE_API_URL` at a remote backend to use the UI against a shared server (and set `CORS_ORIGINS` there). The Docker image always uses its own origin.
- Set `DATA_DIR` to an external volume to keep field logs on shared storage.
- Put the app behind HTTPS and keep `AUTH_TOKEN_SECRET` out of version control.
- Override `OLLAMA_MODEL`/`OLLAMA_URL` to plug in your own model or hosted AI endpoint.

---

### License & Credits

Licensed under the [GNU General Public License v3.0](LICENSE).

SoilBoring was originally created by **Abu Hanifah** ([abuhanifah86/SoilBoring](https://github.com/abuhanifah86/SoilBoring)). This repository continues that work with security, data-integrity, testing and deployment improvements.
