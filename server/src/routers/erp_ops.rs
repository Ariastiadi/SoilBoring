//! Live views of the operations ERP modules: equipment status board, maintenance due list,
//! procurement stages, a fixed asset's depreciation schedule as of a date, and the operations
//! overview for the management dashboard (port of `routers/erp_ops.py`). Records themselves are
//! read and saved through `/api/records`.

use axum::extract::Path;
use axum::routing::get;
use axum::{Json, Router};
use chrono::NaiveDate;
use serde_json::{json, Map, Value};

use crate::app::AppState;
use crate::auth::CurrentUser;
use crate::erp_ops::{self, text, val};
use crate::error::{blocking, AppError, AppResult};
use crate::validate::{QueryParams, Validator};
use crate::{entities, erp_lab, records};

const MANAGEMENT: [&str; 3] = ["admin", "manager", "finance"];

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/erp/ops/overview", get(overview))
        .route("/api/erp/ops/equipment-status", get(equipment_status))
        .route("/api/erp/ops/maintenance-due", get(maintenance_due))
        .route("/api/erp/ops/maintenance-metrics", get(maintenance_metrics))
        .route("/api/erp/ops/vendor-standing", get(vendor_standing))
        .route("/api/erp/ops/lab/calibration", get(lab_calibration))
        .route("/api/erp/ops/procurement-status", get(procurement_status))
        .route(
            "/api/erp/ops/assets/{record_id}/schedule",
            get(asset_schedule),
        )
        .route("/api/erp/ops/asset-groups", get(asset_groups))
}

fn forbidden() -> AppError {
    AppError::http(403, "Your role cannot open this page")
}

fn can_read(entity: &str, user: &CurrentUser) -> bool {
    entities::get(entity).is_some_and(|e| records::can_read(e, &user.role))
}

fn need(entity: &str, user: &CurrentUser) -> AppResult<()> {
    if can_read(entity, user) {
        Ok(())
    } else {
        Err(forbidden())
    }
}

/// An optional date parameter: empty is "not given"; anything else must be an ISO date.
fn as_of(value: Option<&str>) -> AppResult<Option<NaiveDate>> {
    match value {
        None | Some("") => Ok(None),
        Some(v) => erp_ops::parse_date(v)
            .map(Some)
            .ok_or_else(|| AppError::http(422, "as_of is not a valid date")),
    }
}

fn list(items: Vec<Map<String, Value>>) -> Json<Value> {
    Json(Value::Array(items.into_iter().map(Value::Object).collect()))
}

async fn overview(user: CurrentUser) -> AppResult<Json<Value>> {
    if !MANAGEMENT.contains(&user.role.as_str()) {
        return Err(forbidden());
    }
    blocking(move || Ok(Json(erp_ops::overview(&user.role, &user.email, None)?))).await
}

async fn equipment_status(user: CurrentUser) -> AppResult<Json<Value>> {
    need("equipment", &user)?;
    blocking(|| Ok(list(erp_ops::equipment_board(None)?))).await
}

async fn maintenance_due(user: CurrentUser) -> AppResult<Json<Value>> {
    need("equipment", &user)?;
    blocking(|| Ok(Json(erp_ops::maintenance_due(None)?))).await
}

/// Availability, MTBF, MTTR, preventive share and PM compliance (default: the last 12 months).
async fn maintenance_metrics(user: CurrentUser, query: QueryParams) -> AppResult<Json<Value>> {
    let mut q = Validator::query(&query);
    let from = q.opt_str("from", 10);
    let to = q.opt_str("to", 10);
    q.finish()?;
    need("work_orders", &user)?;
    let (from, to) = (as_of(from.as_deref())?, as_of(to.as_deref())?);
    blocking(move || Ok(Json(erp_ops::maintenance_metrics(from, to, None)?))).await
}

/// Each vendor's status from its latest evaluation (approved vendor list).
async fn vendor_standing(user: CurrentUser) -> AppResult<Json<Value>> {
    need("vendors", &user)?;
    blocking(|| Ok(list(erp_ops::vendor_board(None)?))).await
}

/// Calibration status of every equipment item with a calibration interval on a date (default
/// today).
async fn lab_calibration(user: CurrentUser, query: QueryParams) -> AppResult<Json<Value>> {
    let mut q = Validator::query(&query);
    let on = q.opt_str("on", 10);
    q.finish()?;
    need("lab_tests", &user)?;
    let when = as_of(on.as_deref())?.unwrap_or_else(erp_ops::today);
    blocking(move || {
        let orders = records::list_records("work_orders")?;
        let mut equipment = records::list_records("equipment")?;
        equipment.sort_by_key(|e| text(e, "code"));
        let mut out = Vec::new();
        for e in &equipment {
            if erp_ops::truthy(e, "calibration_months") && !erp_ops::is(e, "status", "disposed") {
                out.push(erp_lab::calibration_on(e, &orders, when)?);
            }
        }
        Ok(list(out))
    })
    .await
}

async fn procurement_status(user: CurrentUser) -> AppResult<Json<Value>> {
    need("procurements", &user)?;
    blocking(move || {
        let role = user.role.as_str();
        let entity = entities::get("procurements").ok_or_else(AppError::not_found)?;
        let prs: Vec<_> = records::list_records("procurements")?
            .into_iter()
            .filter(|p| records::can_see(entity, role, p, &user.email))
            .collect();
        // Purchase orders feed the stage even for requesters who cannot open them; amounts stay
        // hidden.
        let pos = records::list_records("purchase_orders")?;
        let mut out: Vec<Map<String, Value>> = prs
            .iter()
            .map(|p| erp_ops::procurement_status(p, &pos))
            .collect();
        if !can_read("purchase_orders", &user) {
            for row in out.iter_mut() {
                for key in ["ordered", "invoiced", "paid"] {
                    row.insert(key.into(), Value::Null);
                }
                let orders: Vec<Value> = erp_ops::rows(row, "orders")
                    .iter()
                    .map(|o| {
                        json!({"id": val(o, "id"), "number": val(o, "number"),
                        "progress": val(o, "progress"), "total": null})
                    })
                    .collect();
                row.insert("orders".into(), Value::Array(orders));
            }
        }
        out.sort_by_key(|r| std::cmp::Reverse(text(r, "number")));
        Ok(list(out))
    })
    .await
}

async fn asset_schedule(
    user: CurrentUser,
    Path(record_id): Path<String>,
    query: QueryParams,
) -> AppResult<Json<Value>> {
    let mut q = Validator::query(&query);
    let when = q.opt_str("as_of", 10);
    q.finish()?;
    need("fixed_assets", &user)?;
    blocking(move || {
        let record = records::get_record("fixed_assets", &record_id)?;
        Ok(Json(erp_ops::asset_schedule_result(
            &record,
            as_of(when.as_deref())?,
        )))
    })
    .await
}

/// Tax groups (useful life and rates) and the suggested group per asset category, for the form.
async fn asset_groups(_user: CurrentUser) -> AppResult<Json<Value>> {
    let groups: Map<String, Value> = erp_ops::TAX_TABLE
        .iter()
        .map(|(k, life, sl, db)| {
            (
                k.to_string(),
                json!({"life_years": life, "straight_line_pct": sl, "declining_pct": db}),
            )
        })
        .collect();
    let suggested: Map<String, Value> = erp_ops::SUGGESTED_GROUP
        .iter()
        .map(|(k, v)| (k.to_string(), json!(v)))
        .collect();
    Ok(Json(json!({"groups": groups, "suggested": suggested})))
}
