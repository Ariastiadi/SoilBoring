//! Extension points of the records engine and the other cross-module calls of the core.
//!
//! Python modules registered functions in dicts at import time (`fields.COMPUTE_HOOKS`,
//! `LOCK_HOOKS`, `ACTION_HOOKS`). Here each registration is one line in a list below, so adding a
//! module's hooks never touches the engine. Hooks run inside the entity lock on blocking threads
//! and may read other records (`crate::records::list_records`, `get_record`, ...).
//!
//! Errors: return `AppError::Invalid(msg)` for `records.RecordError` (422) and
//! `AppError::Conflict(msg)` for `workflow.WorkflowError` / conflicts (409).

use serde_json::Value;

use crate::error::AppResult;
use crate::records::Record;
use crate::{erp_lab, erp_ops};

/// Calculation run on every save (`COMPUTE_HOOKS[entity](record)`), before the built-in totals.
pub type ComputeHook = fn(&mut Record) -> AppResult<()>;
/// Why a record cannot be changed (`action` "edit", with the user's role) or deleted (`action`
/// "delete", role ""), or `None` (`LOCK_HOOKS[entity](record, role, action)`). Before a delete a
/// guard may also remove dependent records that were generated and never used.
pub type LockHook = fn(&Record, &str, &str) -> AppResult<Option<String>>;
/// A step of the approval flow (`ACTION_HOOKS[entity](record, action, email, role)`), called after
/// the new state is set and before the record is written; it may change or refuse the step.
pub type ActionHook = fn(&mut Record, &str, &str, &str) -> AppResult<()>;

/// Compute hooks. Several hooks of one entity run in list order (Python's `chain_hook`): keep the
/// order of the comments below when adding them.
pub const COMPUTE_HOOKS: &[(&str, ComputeHook)] = &[
    // entities_commercial.py
    ("pbd", crate::erp_commercial::compute_pbd),
    ("client_decisions", crate::erp_commercial::compute_decision),
    ("work_plans", crate::erp_commercial::compute_work_plan),
    ("guarantees", crate::erp_commercial::compute_guarantee),
    ("projects", crate::erp_commercial::compute_project_zone),
    // entities_ops.py
    ("vendors", erp_ops::compute_vendor),
    ("vendor_evaluations", erp_ops::compute_vendor_evaluation),
    ("equipment", erp_ops::compute_equipment),
    ("mobilisations", erp_ops::compute_mobilisation),
    ("work_orders", erp_ops::compute_work_order),
    ("procurements", erp_ops::compute_procurement),
    ("purchase_orders", erp_ops::compute_purchase_order),
    ("fixed_assets", erp_ops::compute_fixed_asset),
    ("performance_cards", erp_ops::compute_performance),
    // entities_lab.py
    ("lab_tests", erp_lab::compute_lab_test),
    ("sample_receipts", erp_lab::compute_sample_receipt),
    ("nonconformities", erp_lab::compute_nonconformity),
    // entities_monitor.py
    ("instruments", crate::monitor::compute_instrument),
    // entities_report.py (the lab_tests hook after erp_lab's):
    ("project_reports", crate::client_reports::compute_report),
    ("lab_tests", crate::client_reports::seal_lab_test),
    // entities_work.py (the projects hook after the zone hook, the lab_tests hook after the seal hook):
    ("tasks", crate::erp_work::compute_task),
    ("field_submissions", crate::erp_work::compute_submission),
    ("crew_deployments", crate::erp_work::compute_deployment),
    ("lab_work_orders", crate::erp_work::compute_work_order),
    ("projects", crate::erp_work::project_tasks),
    ("lab_tests", crate::erp_work::refresh_orders_for_test),
];

/// Lock hooks; the first one listed for an entity is used.
pub const LOCK_HOOKS: &[(&str, LockHook)] = &[
    // entities_work.py:
    ("field_submissions", crate::erp_work::submission_lock),
    ("projects", crate::erp_work::project_delete_guard),
];

/// Approval-step hooks; the first one listed for an entity is used.
pub const ACTION_HOOKS: &[(&str, ActionHook)] = &[
    // entities_report.py
    ("project_reports", crate::client_reports::on_workflow),
];

/// The compute hooks of one entity, in run order.
pub fn compute_hooks(entity: &str) -> impl Iterator<Item = ComputeHook> + '_ {
    COMPUTE_HOOKS
        .iter()
        .filter(move |(name, _)| *name == entity)
        .map(|(_, hook)| *hook)
}

pub fn lock_hook(entity: &str) -> Option<LockHook> {
    LOCK_HOOKS
        .iter()
        .find(|(name, _)| *name == entity)
        .map(|(_, hook)| *hook)
}

pub fn action_hook(entity: &str) -> Option<ActionHook> {
    ACTION_HOOKS
        .iter()
        .find(|(name, _)| *name == entity)
        .map(|(_, hook)| *hook)
}

// --------------------------------------------------------------------------- services
//
// Calls from core routes into modules other parts of the port own. `None` until that module is
// in; then set it to `Some(path::to::function)`.

/// `analysis_runner.run(type, inputs)`: results, or the error to answer (a `ValueError` is a 422
/// with its text; a store that cannot be read keeps its own status).
pub type AnalysisRunner = fn(&str, &Value) -> AppResult<Value>;
pub const ANALYSIS_RUNNER: Option<AnalysisRunner> = Some(crate::analysis_runner::run);

/// `storage.load_reports()`: every borehole log as a JSON object (CSV columns as keys).
pub const LOAD_REPORTS: Option<fn() -> AppResult<Vec<Record>>> = Some(crate::storage::load_reports);

/// `storage.get_report(borehole_id)`: one log, matched like the Python server does.
pub type ReportLookup = fn(&str) -> AppResult<Option<Record>>;
pub const GET_REPORT: Option<ReportLookup> = Some(crate::storage::get_report);

/// `details.all_details()`: borehole ID → public depth data (`layers`, `spt`, `samples`, ...).
pub const ALL_DETAILS: Option<fn() -> AppResult<Record>> = Some(crate::details::all_details);

/// `analytics.build_summary_report(reports, period, start_date, end_date, month, year, lang)`
/// (`GET /api/summaries`, routers/summaries.rs).
pub type SummaryReport = fn(
    &[Record],
    &str,
    Option<chrono::NaiveDate>,
    Option<chrono::NaiveDate>,
    Option<i64>,
    Option<i64>,
    &str,
) -> AppResult<Value>;
pub const SUMMARY_REPORT: Option<SummaryReport> = Some(crate::analytics::summary_report);
