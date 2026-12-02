# Ported pytest files: client reports and the ERP modules

Every test of `test_client_reports.py`, `test_erp_work.py`, `test_erp_ops.py` and
`test_erp_commercial.py`, with its Rust counterpart. API tests keep their names in
`server/tests/api/test_<file>.rs`; tests that only call pure functions were already ported as unit
tests next to the code (`cargo test -p soilboring-server --lib`). No test was dropped.

## test_client_reports.py → `tests/api/test_client_reports.rs`

| Python test | Rust test |
| --- | --- |
| `test_template_outline_versions_and_seal` | `test_client_reports::test_template_outline_versions_and_seal` |
| `test_tampered_seal_is_reported_invalid` | `test_client_reports::test_tampered_seal_is_reported_invalid` |
| `test_lab_result_sealed_when_authorised` | `test_client_reports::test_lab_result_sealed_when_authorised` |
| `test_old_reports_stay_valid` | `test_client_reports::test_old_reports_stay_valid` |
| `test_client_role_is_denied_everywhere_else` | `test_client_reports::test_client_role_is_denied_everywhere_else` |
| `test_client_sees_only_own_approved_reports_and_logs` | `test_client_reports::test_client_sees_only_own_approved_reports_and_logs` |
| `test_client_accounts_admin` | `test_client_reports::test_client_accounts_admin` |
| `test_data_checks` | `test_client_reports::test_data_checks` |
| `test_dashboard_distributions` | `test_client_reports::test_dashboard_distributions` |

`test_client_role_is_denied_everywhere_else` walked `app.openapi()["paths"]`. The Rust server has no
OpenAPI document, so the test reads the `.route("/api/...", get(handler)...)` calls of
`src/app.rs` and `src/routers/*.rs` (methods with a named handler; closures only forward a path to
another route) and adds the account endpoints that `routers/users.rs` dispatches itself from
`/api/users/{*rest}`. That gives 86 method/path pairs: the 82 of the Python app plus the
`/api/details/` and `/api/reports/` empty-id forms. The test-only `/api/__test__/...` routes are left
out, as they were never in the Python app.

## test_erp_work.py → `tests/api/test_erp_work.rs`

| Python test | Rust test |
| --- | --- |
| `test_working_and_calendar_days` | unit test `erp_work::tests::working_and_calendar_days` (`src/erp_work_tests.rs`) |
| `test_test_categories_and_sla` | unit test `erp_work::tests::test_categories_and_sla` (`src/erp_work_tests.rs`) |
| `test_standard_task_plan_dates` | unit test `erp_work::tests::standard_task_plan_dates` (`src/erp_work_tests.rs`) |
| `test_project_contract_creates_tasks_once` | `test_erp_work::test_project_contract_creates_tasks_once` |
| `test_new_project_created_ongoing_gets_tasks` | `test_erp_work::test_new_project_created_ongoing_gets_tasks` |
| `test_project_delete_removes_untouched_standard_tasks` | `test_erp_work::test_project_delete_removes_untouched_standard_tasks` |
| `test_task_status_by_assignee_and_permissions` | `test_erp_work::test_task_status_by_assignee_and_permissions` |
| `test_my_tasks_overdue_first_and_summary` | `test_erp_work::test_my_tasks_overdue_first_and_summary` |
| `test_field_submission_flow` | `test_erp_work::test_field_submission_flow` |
| `test_submission_needs_content_and_day_records` | `test_erp_work::test_submission_needs_content_and_day_records` |
| `test_deployment_figures` | unit test `erp_work::tests::deployment_figures_hand_checked` (`src/erp_work_tests.rs`) |
| `test_roster_daily_rate_visibility` | `test_erp_work::test_roster_daily_rate_visibility` |
| `test_order_state_hand_checked` | unit test `erp_work::tests::order_state_hand_checked` (`src/erp_work_tests.rs`) |
| `test_lab_kpis` | unit test `erp_work::tests::lab_kpis_hand_checked` (`src/erp_work_tests.rs`) |
| `test_lab_work_order_from_instruction_follows_tests` | `test_erp_work::test_lab_work_order_from_instruction_follows_tests` |
| `test_overview_for_management` | `test_erp_work::test_overview_for_management` |

## test_erp_ops.py → `tests/api/test_erp_ops.rs`

| Python test | Rust test |
| --- | --- |
| `test_add_months_clamps_to_month_end` | unit test `erp_ops::tests::add_months_clamps_to_month_end` (`src/erp_ops.rs`) |
| `test_tax_straight_line_group2_full_month_convention` | unit test `erp_ops::tests::tax_straight_line_group2_full_month_convention` (`src/erp_ops.rs`) |
| `test_tax_declining_balance_group1_writes_off_rest_at_end_of_life` | unit test `erp_ops::tests::tax_declining_balance_group1_writes_off_rest_at_end_of_life` (`src/erp_ops.rs`) |
| `test_book_double_declining_stops_at_residual` | unit test `erp_ops::tests::book_double_declining_stops_at_residual` (`src/erp_ops.rs`) |
| `test_kpi_achievement_and_rating` | unit test `erp_ops::tests::kpi_achievement_and_rating` (`src/erp_ops.rs`) |
| `test_fixed_asset_disposal_gain_and_validation` | `test_erp_ops::test_fixed_asset_disposal_gain_and_validation` |
| `test_fixed_assets_hidden_from_field_staff` | `test_erp_ops::test_fixed_assets_hidden_from_field_staff` |
| `test_equipment_due_dates_from_card_and_work_orders` | `test_erp_ops::test_equipment_due_dates_from_card_and_work_orders` |
| `test_mobilisation_status_conflicts_and_costs` | `test_erp_ops::test_mobilisation_status_conflicts_and_costs` |
| `test_vendor_names_unique_and_bank_private` | `test_erp_ops::test_vendor_names_unique_and_bank_private` |
| `test_procurement_quote_rules_budget_and_numbering` | `test_erp_ops::test_procurement_quote_rules_budget_and_numbering` |
| `test_procurement_flow_requester_to_paid` | `test_erp_ops::test_procurement_flow_requester_to_paid` |
| `test_performance_card_scores_validation_and_privacy` | `test_erp_ops::test_performance_card_scores_validation_and_privacy` |
| `test_ops_overview_shape_and_roles` | `test_erp_ops::test_ops_overview_shape_and_roles` |
| `test_required_quotes_thresholds` (4 parameter sets) | unit test `erp_ops::tests::required_quotes_thresholds` (`src/erp_ops.rs`, the same 4 values) |
| `test_vendor_evaluation_scores_outcomes_and_standing` | `test_erp_ops::test_vendor_evaluation_scores_outcomes_and_standing` |
| `test_blocked_vendor_purchase_order_and_segregation_of_duties` | `test_erp_ops::test_blocked_vendor_purchase_order_and_segregation_of_duties` |
| `test_maintenance_metrics_by_hand` | `test_erp_ops::test_maintenance_metrics_by_hand` |
| `test_impairment_indicated_on_fixed_asset` | `test_erp_ops::test_impairment_indicated_on_fixed_asset` |

## test_erp_commercial.py → `tests/api/test_erp_commercial.rs`

| Python test | Rust test |
| --- | --- |
| `test_difficulty_index_defaults_and_zone` | unit test `erp_commercial::tests::difficulty_index_defaults_and_zone` (`src/erp_commercial.rs`) |
| `test_zone_table_matches_blueprint` | unit test `erp_commercial::tests::zone_table_matches_blueprint` (`src/erp_commercial.rs`) |
| `test_pbd_calculation` | `test_erp_commercial::test_pbd_calculation` |
| `test_pbd_unit_cost_from_rate_buildup` | `test_erp_commercial::test_pbd_unit_cost_from_rate_buildup` |
| `test_pbd_approval_and_quotation` | `test_erp_commercial::test_pbd_approval_and_quotation` |
| `test_conversion_separate_and_minimum_price` | unit test `erp_commercial::tests::conversion_separate_and_minimum_price` (`src/erp_commercial.rs`) |
| `test_client_decision` | `test_erp_commercial::test_client_decision` |
| `test_work_plan` | `test_erp_commercial::test_work_plan` |
| `test_guarantee_and_contract_kinds` | `test_erp_commercial::test_guarantee_and_contract_kinds` |
| `test_receivables_card_and_overview` | `test_erp_commercial::test_receivables_card_and_overview` |
| `test_pricing_config_defaults_and_settings` | `test_erp_commercial::test_pricing_config_defaults_and_settings` |
| `test_contract_values_and_gantt_rounding` | unit test `erp_commercial::tests::contract_values_and_gantt_rounding` (`src/erp_commercial.rs`) |
| `test_earned_value_bands_and_edge_cases` | unit test `erp_commercial::tests::earned_value_bands_and_edge_cases` (`src/erp_commercial.rs`) |
| `test_pbd_government_cost_reference` | `test_erp_commercial::test_pbd_government_cost_reference` |
| `test_expected_credit_loss_provision_matrix` | unit test `erp_commercial::tests::expected_credit_loss_provision_matrix` (`src/erp_commercial.rs`) |
