# Ported pytest files: reports, details, tools, AI and analytics, AGS export and import, regressions

Every test of these `backend/tests` files and where its Rust counterpart lives. API tests keep
their name in `server/tests/api/test_<file>.rs` (run with `cargo test -p soilboring-server --test
api test_<file>`). Direct-call tests are unit tests next to the module they test.

## test_reports.py → `tests/api/test_reports.rs`

| pytest | Rust |
| --- | --- |
| `test_all_data_endpoints_require_auth` | `test_reports::test_all_data_endpoints_require_auth` |
| `test_create_list_and_submitted_by` | `test_reports::test_create_list_and_submitted_by` |
| `test_duplicate_borehole_id_is_rejected_case_insensitively` | `test_reports::test_duplicate_borehole_id_is_rejected_case_insensitively` |
| `test_invalid_payloads_are_rejected` | `test_reports::test_invalid_payloads_are_rejected` |
| `test_edit_whitelists_fields` | `test_reports::test_edit_whitelists_fields` |
| `test_edit_rejects_date_inversion_against_stored_value` | `test_reports::test_edit_rejects_date_inversion_against_stored_value` |
| `test_general_user_can_only_touch_own_logs` | `test_reports::test_general_user_can_only_touch_own_logs` |
| `test_missing_report_returns_404` | `test_reports::test_missing_report_returns_404` |
| `test_concurrent_saves_do_not_lose_rows` | `test_reports::test_concurrent_saves_do_not_lose_rows` (25 threads calling `storage::save_report`) |
| `test_unknown_csv_columns_return_conflict_instead_of_crashing` | `test_reports::test_unknown_csv_columns_return_conflict_instead_of_crashing` |
| `test_older_csv_with_fewer_columns_is_migrated_on_write` | `test_reports::test_older_csv_with_fewer_columns_is_migrated_on_write` |
| `test_file_permissions_data_readable_secrets_private` | `test_reports::test_file_permissions_data_readable_secrets_private` (file mode only, like the `skipif`) |

## test_details.py → `tests/api/test_details.rs`

| pytest | Rust |
| --- | --- |
| `test_depth_data_roundtrip_and_validation` | `test_details::test_depth_data_roundtrip_and_validation` |
| `test_only_owner_or_admin_edits_depth_data_and_photos` | `test_details::test_only_owner_or_admin_edits_depth_data_and_photos` |
| `test_photos_upload_read_delete_and_cleanup` | `test_details::test_photos_upload_read_delete_and_cleanup` |
| `test_activity_log_records_changes` | `test_details::test_activity_log_records_changes` |
| `test_ai_context_includes_depth_data` | `test_details::test_ai_context_includes_depth_data` |
| `test_account_events_are_not_visible_through_a_borehole_named_like_an_email` | `test_details::test_account_events_are_not_visible_through_a_borehole_named_like_an_email` |
| `test_nan_and_tiny_or_duplicate_depths_are_rejected` | `test_details::test_nan_and_tiny_or_duplicate_depths_are_rejected` |
| `test_concurrent_edit_is_refused_instead_of_lost` | `test_details::test_concurrent_edit_is_refused_instead_of_lost` |
| `test_recreated_id_starts_without_old_depth_data` | `test_details::test_recreated_id_starts_without_old_depth_data` |
| `test_depth_overview_lists_compact_depth_data` | `test_details::test_depth_overview_lists_compact_depth_data` |

## test_tools.py → `tests/api/test_tools.rs`

| pytest | Rust |
| --- | --- |
| `test_utm_round_trip_and_known_point` | unit test `geo::tests::utm_round_trip_and_known_point` (`src/geo.rs`) |
| `test_kml_escapes_names` | unit test `geo::tests::kml_escapes_names` (`src/geo.rs`) |
| `test_cpt_interpretation_zones_and_dissipation` | unit test `calc::cpt::tests::cpt_interpretation_zones_and_dissipation` (`src/calc/cpt.rs`) |
| `test_site_class_and_spectrum` | unit test `seismic::tests::site_class_and_spectrum` (`src/seismic.rs`) |
| `test_analyses_endpoint_new_types` | `test_tools::test_analyses_endpoint_new_types` |
| `test_coordinates_endpoint_and_kml` | `test_tools::test_coordinates_endpoint_and_kml` |
| `test_project_kml_and_sample_register` | `test_tools::test_project_kml_and_sample_register` |
| `test_rate_buildup_tiers_and_quote_price_checks` | `test_tools::test_rate_buildup_tiers_and_quote_price_checks` |
| `test_spt_correction_analysis_uses_borehole` | `test_tools::test_spt_correction_analysis_uses_borehole` |
| `test_wide_tables_name_their_key_columns` | `test_tools::test_wide_tables_name_their_key_columns` (worksheet part, via `sheets::calculate`) and unit test `calcbase::tests::table_key_must_name_a_column` (the `table(..., key=["B"])` part: Python's `ValueError` for this programming error is a panic in Rust) |

## test_ai_and_analytics.py → `tests/api/test_ai_and_analytics.rs`

| pytest | Rust |
| --- | --- |
| `test_ai_context_is_clean_csv_with_header_first` | unit test `analytics::tests::ai_context_is_clean_csv_with_header_first` (`src/analytics_tests.rs`) |
| `test_ai_context_ranks_matching_rows_first` | unit test `analytics::tests::ai_context_ranks_matching_rows_first` |
| `test_ai_context_keeps_zero_values` | unit test `analytics::tests::ai_context_keeps_zero_values` |
| `test_narrative_is_cached_and_failures_are_not` | unit test `analytics::tests::narrative_is_cached_and_failures_are_not` (the patched `ask_strict` is a closure passed to `narrative_with`) |
| `test_non_finite_numbers_are_ignored` | unit test `analytics::tests::non_finite_numbers_are_ignored` |
| `test_dashboard_and_summary_endpoints` | `test_ai_and_analytics::test_dashboard_and_summary_endpoints` |
| `test_ai_endpoint_without_ollama_returns_friendly_message` | `test_ai_and_analytics::test_ai_endpoint_without_ollama_returns_friendly_message` |
| `test_ai_endpoint_rejects_injected_system_role_and_oversized_input` | `test_ai_and_analytics::test_ai_endpoint_rejects_injected_system_role_and_oversized_input` |
| `test_ai_endpoint_sends_guard_as_system_message` | `test_ai_and_analytics::test_ai_endpoint_sends_guard_as_system_message` (`FakeAiServer`) |
| `test_ai_endpoint_reports_a_bad_ai_answer` | `test_ai_and_analytics::test_ai_endpoint_reports_a_bad_ai_answer` (`FakeAiServer`) |
| `test_summary_timestamp_uses_app_timezone` | unit test `analytics::tests::summary_timestamp_uses_app_timezone` |
| `test_ai_context_respects_max_chars` | unit test `analytics::tests::ai_context_respects_max_chars` |
| `test_without_server_ai_the_browser_gets_the_narrative_prompt` | unit test `analytics::tests::without_server_ai_the_browser_gets_the_narrative_prompt` |
| `test_prompt_endpoint_for_on_device_ai` | `test_ai_and_analytics::test_prompt_endpoint_for_on_device_ai` |
| `test_summary_and_dashboard_text_in_indonesian` | `test_ai_and_analytics::test_summary_and_dashboard_text_in_indonesian` |

## test_ags.py → `tests/api/test_ags.rs`

The pytest file runs the official AGS4 checker (`python_ags4`), which only exists for Python.
In Rust each export is read back with the server's own AGS4 reader (`ags_import::parse`, which
applies the AGS4 file rules) and must give no errors, and the tables are checked the way the
pytest file checks its dataframes. The official-checker guarantee is replaced by the
byte-identical differential test `server/tests/ags_diff.rs` (`export_is_byte_identical`): its
fixture (`server/tools/diff_ags.py`) contains these same inputs (the "jembatan", "minimal",
"cpt and hand auger", "rig and core" and "generated refs" cases), and the Python output of them
passes the official checker in the Python suite.

| pytest | Rust |
| --- | --- |
| `test_export_passes_official_checker` | `test_ags::test_export_passes_official_checker` (+ `ags_diff::export_is_byte_identical`) |
| `test_minimal_log_still_valid` | `test_ags::test_minimal_log_still_valid` (+ `ags_diff`) |
| `test_ids_that_collide_after_ascii_conversion_are_refused` | `test_ags::test_ids_that_collide_after_ascii_conversion_are_refused`; the exact message in unit test `ags::tests::ids_that_collide_after_ascii_conversion_are_refused` |
| `test_export_endpoint` | `test_ags::test_export_endpoint` |
| `test_cpt_and_hand_auger_use_standard_codes` | `test_ags::test_cpt_and_hand_auger_use_standard_codes` (+ `ags_diff`) |
| `test_rig_and_core_size` | `test_ags::test_rig_and_core_size` (+ `ags_diff`) |
| `test_old_csv_without_new_columns_still_loads` | `test_ags::test_old_csv_without_new_columns_still_loads` |
| `test_depth_groups_pass_official_checker` | `test_ags::test_depth_groups_pass_official_checker` (+ `ags_diff`) |
| `test_generated_sample_refs_never_collide_with_typed_ones` | `test_ags::test_generated_sample_refs_never_collide_with_typed_ones` (+ `ags_diff`) |

## test_ags_import.py → `tests/api/test_ags_import.rs`

| pytest | Rust |
| --- | --- |
| `test_round_trip_export_import_gives_the_same_data` | `test_ags_import::test_round_trip_export_import_gives_the_same_data` |
| `test_duplicates_are_skipped_or_overwritten` | `test_ags_import::test_duplicates_are_skipped_or_overwritten` |
| `test_general_user_cannot_overwrite_someone_elses_log_and_lab_cannot_import` | `test_ags_import::test_general_user_cannot_overwrite_someone_elses_log_and_lab_cannot_import` |
| `test_validation_messages` | unit test `ags_import::tests::validation_messages` (`src/ags_import.rs`) |
| `test_not_an_ags_file` | `test_ags_import::test_not_an_ags_file` (also unit test `ags_import::tests::not_an_ags_file`) |
| `test_lab_groups_become_lab_results` | `test_ags_import::test_lab_groups_become_lab_results` |
| `test_lab_groups_can_be_left_out` | `test_ags_import::test_lab_groups_can_be_left_out` |
| `test_ags3_file` | unit test `ags_import::tests::ags3_file` (`src/ags_import.rs`) |

## test_regressions.py → `tests/api/test_regressions.rs`

Parametrized tests run their cases in a loop, each case with a fresh `TestApp`.

| pytest | Rust |
| --- | --- |
| `test_unknown_or_missing_role_is_not_admin` | `test_regressions::test_unknown_or_missing_role_is_not_admin` |
| `test_parallel_wrong_passwords_cannot_bypass_lockout` | `test_regressions::test_parallel_wrong_passwords_cannot_bypass_lockout` (20 threads) |
| `test_parallel_correct_logins_are_not_locked_out` | `test_regressions::test_parallel_correct_logins_are_not_locked_out` (8 threads) |
| `test_throttle_table_is_bounded` | unit test `auth::tests::throttle_table_is_bounded` (`src/auth.rs`; the key limit is a parameter of `live_bounded`, as the test patches `_MAX_TRACKED_KEYS`) |
| `test_legacy_dict_users_file_strips_emails` | `test_regressions::test_legacy_dict_users_file_strips_emails` |
| `test_extra_csv_column_is_409_everywhere` | `test_regressions::test_extra_csv_column_is_409_everywhere` |
| `test_csv_with_bom_is_read` | `test_regressions::test_csv_with_bom_is_read` |
| `test_put_null_cannot_blank_required_fields` | `test_regressions::test_put_null_cannot_blank_required_fields` |
| `test_put_end_before_stored_start_is_rejected` | `test_regressions::test_put_end_before_stored_start_is_rejected` |
| `test_non_ascii_bearer_token_is_401` | `test_regressions::test_non_ascii_bearer_token_is_401` (the Latin-1 byte via `header_bytes`) |
| `test_short_admin_password_does_not_crash_startup` | `test_regressions::test_short_admin_password_does_not_crash_startup` (runs `auth::bootstrap_admin_from_env`, the startup step) |
| `test_intranet_emails_can_log_in[admin@company.local]`, `[ops@intranet]` | `test_regressions::test_intranet_emails_can_log_in` |
| `test_invalid_email_is_rejected_by_cli_path` | `test_regressions::test_invalid_email_is_rejected_by_cli_path` |
| `test_unsafe_new_ids_are_rejected[BH/01]`, `[BH%01]`, `[BH?1]`, `[.]`, `[..]` | `test_regressions::test_unsafe_new_ids_are_rejected` |
| `test_legacy_id_with_slash_can_be_deleted` | `test_regressions::test_legacy_id_with_slash_can_be_deleted` |
| `test_delete_only_removes_the_checked_row` | `test_regressions::test_delete_only_removes_the_checked_row` |
| `test_ambiguous_case_only_match_is_409` | `test_regressions::test_ambiguous_case_only_match_is_409` |
| `test_old_token_rejected_after_account_recreated` | `test_regressions::test_old_token_rejected_after_account_recreated` |
| `test_summary_cache_survives_clock_minute` | `test_regressions::test_summary_cache_survives_clock_minute` (`FakeAiServer`; the clock cannot be patched in Rust, so it checks that two summaries in a row ask the AI service once, the "as_of" minute being left out of the cache key) |
| `test_summary_blank_depth_and_requested_label` | `test_regressions::test_summary_blank_depth_and_requested_label` |
| `test_malformed_ollama_reply_is_not_500` | `test_regressions::test_malformed_ollama_reply_is_not_500` (`FakeAiServer` answers `{"message": "oops"}` instead of a patched `requests.post`) |
| `test_root_written_file_keeps_data_folder_owner` | `test_regressions::test_root_written_file_keeps_data_folder_owner` (`docstore::atomic_write_file`; root only, like the `skipif`) |
| `test_control_characters_are_stripped_and_lists_rejected` | `test_regressions::test_control_characters_are_stripped_and_lists_rejected` |
| `test_negative_spt_is_rejected` | `test_regressions::test_negative_spt_is_rejected` |

## Dropped

None: every test of these files has a Rust counterpart.
