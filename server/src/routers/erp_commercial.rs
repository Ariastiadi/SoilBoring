//! Commercial ERP views and actions (blueprint A.1): pricing configuration, conversion of an
//! approved PBD into a quotation, weekly rows from a Gantt chart, client card, receivable aging
//! and NPAR, collection notes and the commercial overview for the management dashboard (port of
//! `routers/erp_commercial.py`).

use axum::extract::Path;
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{json, Value};

use crate::app::AppState;
use crate::auth::CurrentUser;
use crate::erp_commercial::{self as calc, GanttError, OverviewData};
use crate::error::{blocking, AppError, AppResult};
use crate::fields::Entity;
use crate::records::{self, Record};
use crate::validate::{JsonBody, QueryParams, Validator};
use crate::{audit, entities, py};

const DATE_PATTERN: &str = r"^\d{4}-\d{2}-\d{2}$";

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/erp/commercial/config", get(pricing_config))
        .route(
            "/api/erp/commercial/pbd/{pbd_id}/quotation",
            post(pbd_to_quotation),
        )
        .route(
            "/api/erp/commercial/work-plans/weeks",
            post(weeks_from_gantt),
        )
        .route(
            "/api/erp/commercial/clients/{client_id}/card",
            get(client_card),
        )
        .route("/api/erp/commercial/clients", get(client_summaries))
        .route("/api/erp/commercial/receivables", get(receivables))
        .route(
            "/api/erp/commercial/invoices/{invoice_id}/collection-notes",
            post(add_collection_note),
        )
        .route("/api/erp/commercial/overview", get(commercial_overview))
}

/// `^\d{4}-\d{2}-\d{2}$` as pydantic checks it (`\d` is any Unicode digit there).
fn date_pattern(text: &str) -> bool {
    let chars: Vec<char> = text.chars().collect();
    chars.len() == 10
        && chars.iter().enumerate().all(|(i, c)| {
            if i == 4 || i == 7 {
                *c == '-'
            } else {
                c.is_numeric()
            }
        })
}

/// `Optional[str] = Field(default=None, pattern=_DATE)`.
fn opt_date(v: &mut Validator, name: &str) -> Option<String> {
    match v.raw(name) {
        None | Some(Value::Null) => None,
        Some(_) => Some(v.str_pattern(name, None, DATE_PATTERN, date_pattern)),
    }
}

fn entity(name: &str) -> AppResult<&'static Entity> {
    entities::get(name).ok_or_else(|| AppError::Internal(format!("unknown entity {name}")))
}

fn need_read(user: &CurrentUser, names: &[&str]) -> AppResult<()> {
    for name in names {
        if !records::can_read(entity(name)?, &user.role) {
            return Err(AppError::http(403, "Your role cannot open this page"));
        }
    }
    Ok(())
}

fn settings() -> AppResult<Option<Record>> {
    records::get_singleton("settings")
}

/// The records of one kind the user may see.
fn visible(name: &str, user: &CurrentUser) -> AppResult<Vec<Record>> {
    let e = entity(name)?;
    if !records::can_read(e, &user.role) {
        return Ok(Vec::new());
    }
    Ok(records::list_records(name)?
        .into_iter()
        .filter(|r| records::can_see(e, &user.role, r, &user.email))
        .collect())
}

/// `_today(as_of)`: the date asked for, or today.
fn today_of(as_of: Option<&str>) -> AppResult<String> {
    match as_of.filter(|a| !a.is_empty()) {
        Some(text) => calc::iso_date(text)
            .map(|d| d.format("%Y-%m-%d").to_string())
            .ok_or_else(|| AppError::http(422, "as_of is not a valid date")),
        None => Ok(calc::today().format("%Y-%m-%d").to_string()),
    }
}

fn as_of_param(query: &QueryParams) -> AppResult<Option<String>> {
    let mut q = Validator::query(query);
    let as_of = opt_date(&mut q, "as_of");
    q.finish()?;
    Ok(as_of)
}

/// Difficulty factors, risk premium table, zones, provinces and limits in force.
async fn pricing_config(user: CurrentUser) -> AppResult<Json<Value>> {
    need_read(&user, &["pbd"])?;
    blocking(move || Ok(Json(calc::config(settings()?.as_ref())))).await
}

/// Conversion to client rates (A.1.5): a draft quotation from an approved PBD.
async fn pbd_to_quotation(
    user: CurrentUser,
    Path(pbd_id): Path<String>,
    body: JsonBody,
) -> AppResult<(StatusCode, Json<Value>)> {
    let mut v = Validator::body(body)?;
    let date = opt_date(&mut v, "date");
    v.finish()?;
    blocking(move || {
        let (pbd_entity, quotes) = (entity("pbd")?, entity("quotes")?);
        let role = user.role.as_str();
        if !records::can_read(pbd_entity, role) {
            return Err(AppError::not_found());
        }
        if !records::can_write(quotes, role, None, &user.email) {
            return Err(AppError::http(403, "Your role cannot change this record"));
        }
        let pbd = match records::get_record("pbd", &pbd_id) {
            Ok(r) => r,
            Err(AppError::NotFound) => return Err(AppError::not_found()),
            Err(e) => return Err(e),
        };
        if pbd.get("wf_status").and_then(Value::as_str) != Some("approved") {
            return Err(AppError::http(
                409,
                "Only an approved PBD can be converted into a quotation",
            ));
        }
        let rates = calc::rates_by_id()?;
        let project = match pbd.get("project_id").filter(|v| py::truthy(v)) {
            Some(id) => Some(records::get_record("projects", &py::str_of(id))?),
            None => None,
        };
        let client = match project.as_ref().and_then(|p| p.get("client_id")) {
            Some(id) if py::truthy(id) => calc::get_opt("clients", Some(id))?,
            _ => None,
        };
        let today = date.unwrap_or_else(|| calc::today().format("%Y-%m-%d").to_string());
        let data = calc::quotation_from_pbd(&pbd, &rates, client.as_ref(), &today)?;
        let quote = records::save("quotes", &data, &user.email, None, None)?;
        audit::record(
            &user.email,
            "quotes.created",
            &quote
                .get("number")
                .map(py::str_of)
                .unwrap_or_else(|| "None".into()),
            Some(json!({"from": pbd.get("number").cloned().unwrap_or(Value::Null)})),
            false,
        );
        let mut out = records::for_viewer(quotes, &quote, role);
        out.insert("_can_edit".into(), json!(true));
        Ok((StatusCode::CREATED, Json(Value::Object(out))))
    })
    .await
}

/// Weekly rows (planned progress and budget) spread from the Gantt chart; not saved.
async fn weeks_from_gantt(user: CurrentUser, body: JsonBody) -> AppResult<Json<Value>> {
    let mut v = Validator::body(body)?;
    let activities: Vec<Value> = v
        .dict_list("activities", 100)
        .into_iter()
        .map(Value::Object)
        .collect();
    let budget = v.opt_float_limits("budget", 0.0, 1e14);
    v.finish()?;
    need_read(&user, &["work_plans"])?;
    match calc::weeks_from_gantt(&activities, budget) {
        Ok(rows) => Ok(Json(Value::Array(rows))),
        Err(GanttError::Commercial(msg)) => Err(AppError::http(422, msg)),
        Err(GanttError::Invalid) => Err(AppError::http(422, "The activities are not valid")),
    }
}

/// Client card (A.1.11): statistics, payment behaviour, aging and pipeline of one client.
async fn client_card(
    user: CurrentUser,
    Path(client_id): Path<String>,
    query: QueryParams,
) -> AppResult<Json<Value>> {
    let as_of = as_of_param(&query)?;
    need_read(&user, &["clients", "invoices"])?;
    blocking(move || {
        let client = match records::get_record("clients", &client_id) {
            Ok(r) => r,
            Err(AppError::NotFound) => return Err(AppError::not_found()),
            Err(e) => return Err(e),
        };
        let projects = visible("projects", &user)?;
        let contracts = visible("contracts", &user)?;
        let invoices = visible("invoices", &user)?;
        let plans = visible("work_plans", &user)?;
        let pbds = visible("pbd", &user)?;
        let quotes = visible("quotes", &user)?;
        let decisions = visible("client_decisions", &user)?;
        let clients = visible("clients", &user)?;
        let settings = settings()?;
        let today = today_of(as_of.as_deref())?;
        Ok(Json(calc::client_card(
            &client,
            &projects,
            &contracts,
            &invoices,
            &plans,
            &pbds,
            &quotes,
            &decisions,
            &clients,
            settings.as_ref(),
            Some(&today),
        )?))
    })
    .await
}

/// Client recap (Rekapitulasi Klien): one line per client.
async fn client_summaries(user: CurrentUser, query: QueryParams) -> AppResult<Json<Value>> {
    let as_of = as_of_param(&query)?;
    need_read(&user, &["clients", "invoices"])?;
    blocking(move || {
        let today = today_of(as_of.as_deref())?;
        let projects = visible("projects", &user)?;
        let contracts = visible("contracts", &user)?;
        let invoices = visible("invoices", &user)?;
        let plans = visible("work_plans", &user)?;
        let clients = visible("clients", &user)?;
        let mut out: Vec<(f64, String, Value)> = Vec::new();
        for c in &clients {
            let settings = settings()?;
            let card = calc::client_card(
                c,
                &projects,
                &contracts,
                &invoices,
                &plans,
                &[],
                &[],
                &[],
                &clients,
                settings.as_ref(),
                Some(&today),
            )?;
            let s = &card["stats"];
            let contract_value = s["contract_value"].clone();
            let sort_value = contract_value.as_f64().filter(|x| *x != 0.0).unwrap_or(0.0);
            out.push((
                -sort_value,
                py::str_or_empty(c.get("name")),
                json!({
                    "id": c.get("id").cloned().unwrap_or(Value::Null),
                    "name": c.get("name").cloned().unwrap_or(Value::Null),
                    "type": c.get("type").cloned().unwrap_or(Value::Null),
                    "since_year": card["client"]["since_year"],
                    "projects": s["projects"], "contract_value": contract_value, "invoiced": s["invoiced"],
                    "paid": s["paid"], "outstanding": s["outstanding"], "overdue": s["overdue"], "npar": s["npar"],
                    "avg_days_to_pay": s["avg_days_to_pay"], "on_time_rate_pct": s["on_time_rate_pct"],
                    "rating": s["rating"],
                }),
            ));
        }
        out.sort_by(|a, b| {
            a.0.partial_cmp(&b.0)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.1.cmp(&b.1))
        });
        Ok(Json(Value::Array(
            out.into_iter().map(|(_, _, v)| v).collect(),
        )))
    })
    .await
}

/// Receivable aging (A.1.10) and the NPAR list.
async fn receivables(user: CurrentUser, query: QueryParams) -> AppResult<Json<Value>> {
    let mut q = Validator::query(&query);
    let as_of = opt_date(&mut q, "as_of");
    let client_id = q.opt_str("client_id", 40);
    q.finish()?;
    need_read(&user, &["invoices"])?;
    blocking(move || {
        let invoices = visible("invoices", &user)?;
        let projects = visible("projects", &user)?;
        let clients = visible("clients", &user)?;
        let settings = settings()?;
        let today = today_of(as_of.as_deref())?;
        let out = calc::receivables(
            &invoices,
            &projects,
            &clients,
            settings.as_ref(),
            Some(&today),
            client_id.as_deref(),
        )?;
        Ok(Json(Value::Object(out)))
    })
    .await
}

/// Commercial staff and finance add a collection note without editing the invoice itself.
async fn add_collection_note(
    user: CurrentUser,
    Path(invoice_id): Path<String>,
    body: JsonBody,
) -> AppResult<Json<Value>> {
    let mut v = Validator::body(body)?;
    let date = opt_date(&mut v, "date");
    let action = v.str("action", 2, 20);
    let note = v.str("note", 1, 500);
    let next_date = opt_date(&mut v, "next_date");
    v.finish()?;
    if !["admin", "manager", "finance"].contains(&user.role.as_str()) {
        return Err(AppError::http(403, "Your role cannot change this record"));
    }
    blocking(move || {
        let invoices = entity("invoices")?;
        for _attempt in 0..3 {
            let invoice = match records::get_record("invoices", &invoice_id) {
                Ok(r) => r,
                Err(AppError::NotFound) => return Err(AppError::not_found()),
                Err(e) => return Err(e),
            };
            let mut notes: Vec<Value> = match invoice.get("collection_notes") {
                Some(Value::Array(items)) => items.clone(),
                _ => Vec::new(),
            };
            let day = date
                .clone()
                .unwrap_or_else(|| calc::today().format("%Y-%m-%d").to_string());
            notes.push(json!({"date": day, "action": action, "note": note,
                              "next_date": next_date.clone().unwrap_or_default(), "by": user.email}));
            let mut data: Record = invoice
                .iter()
                .filter(|(k, _)| !k.starts_with('_'))
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            data.insert("collection_notes".into(), Value::Array(notes));
            let expected = invoice.get("updated_at").filter(|v| !v.is_null()).cloned();
            let saved = match records::save(
                "invoices",
                &data,
                &user.email,
                Some(&invoice_id),
                expected.as_ref(),
            ) {
                Ok(r) => r,
                Err(AppError::Invalid(msg)) => return Err(AppError::http(422, msg)),
                Err(AppError::Conflict(_)) => continue, // changed in between: read again
                Err(e) => return Err(e),
            };
            let target = match saved.get("number") {
                Some(n) if py::truthy(n) => py::str_of(n),
                _ => invoice_id.clone(),
            };
            audit::record(
                &user.email,
                "invoices.collection_note",
                &target,
                Some(json!({"action": action})),
                false,
            );
            let mut out = records::for_viewer(invoices, &saved, &user.role);
            out.insert(
                "_can_edit".into(),
                json!(records::can_write(
                    invoices,
                    &user.role,
                    Some(&saved),
                    &user.email
                )),
            );
            return Ok(Json(Value::Object(out)));
        }
        Err(AppError::http(409, "The invoice is being changed; try again"))
    })
    .await
}

/// The service lines of the projects (`dict(SERVICE_LINES)`).
fn service_labels() -> Vec<(String, String)> {
    entities::get("projects")
        .and_then(|e| e.field("services"))
        .and_then(|f| f.options.as_ref())
        .map(|options| {
            options
                .iter()
                .filter_map(Value::as_array)
                .filter_map(|o| {
                    Some((
                        py::str_of(o.first()?),
                        o.get(1).map(py::str_of).unwrap_or_default(),
                    ))
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Commercial figures for the management dashboard (A.1.14).
async fn commercial_overview(user: CurrentUser, query: QueryParams) -> AppResult<Json<Value>> {
    let as_of = as_of_param(&query)?;
    need_read(&user, &["invoices", "pbd"])?;
    blocking(move || {
        let data = OverviewData {
            projects: visible("projects", &user)?,
            clients: visible("clients", &user)?,
            contracts: visible("contracts", &user)?,
            invoices: visible("invoices", &user)?,
            pbd: visible("pbd", &user)?,
            client_decisions: visible("client_decisions", &user)?,
            quotes: visible("quotes", &user)?,
            work_plans: visible("work_plans", &user)?,
            guarantees: visible("guarantees", &user)?,
        };
        let settings = settings()?;
        let today = today_of(as_of.as_deref())?;
        Ok(Json(calc::overview(
            &data,
            settings.as_ref(),
            &service_labels(),
            Some(&today),
        )?))
    })
    .await
}
