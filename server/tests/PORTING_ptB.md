# Porting map (ptB)

Every test function of the pytest files below and its Rust counterpart. API tests are in
`server/tests/api/test_<file>.rs` with the same name (run with `cargo test -p soilboring-server --test api`).
Direct-call tests were already ported by the module porters as unit tests (same name without the
`test_` prefix, same inputs and expected values); they are listed with their test path
(`cargo test -p soilboring-server --lib <path>` or `--test calc_lab` / `--test calc_lab_ext`).
No test was dropped.

## `backend/tests/test_erp_lab.py` (6 tests)

| Python test | Rust |
| --- | --- |
| `test_sample_receipt_deviation_custody_retention` | API: `server/tests/api/test_erp_lab.rs` `test_erp_lab::test_sample_receipt_deviation_custody_retention` |
| `test_calibration_on_a_date` | unit test `erp_lab::tests::calibration_on_a_date` (`server/src/erp_lab.rs`) |
| `test_lab_test_equipment_check_and_failed_calibration` | API: `server/tests/api/test_erp_lab.rs` `test_erp_lab::test_lab_test_equipment_check_and_failed_calibration` |
| `test_results_authorisation_rules` | API: `server/tests/api/test_erp_lab.rs` `test_erp_lab::test_results_authorisation_rules` |
| `test_nonconformity_register_steps_and_closure` | API: `server/tests/api/test_erp_lab.rs` `test_erp_lab::test_nonconformity_register_steps_and_closure` |
| `test_laboratory_overview` | API: `server/tests/api/test_erp_lab.rs` `test_erp_lab::test_laboratory_overview` |

## `backend/tests/test_lab_ext.py` (16 tests)

| Python test | Rust |
| --- | --- |
| `test_new_sheets_are_registered_after_05_18` | API: `server/tests/api/test_lab_ext.rs` `test_lab_ext::test_new_sheets_are_registered_after_05_18` |
| `test_chemistry_example_by_hand` | `server/tests/calc_lab_ext.rs` `chemistry_example_by_hand` (`--test calc_lab_ext`) |
| `test_sulfate_classes_soil` | `server/tests/calc_lab_ext.rs` `sulfate_classes_soil` (`--test calc_lab_ext`) |
| `test_sulfate_classes_water` | `server/tests/calc_lab_ext.rs` `sulfate_classes_water` (`--test calc_lab_ext`) |
| `test_chemistry_worst_value_seawater_and_chloride` | `server/tests/calc_lab_ext.rs` `chemistry_worst_value_seawater_and_chloride` (`--test calc_lab_ext`) |
| `test_chemistry_input_checks` | `server/tests/calc_lab_ext.rs` `chemistry_input_checks` (`--test calc_lab_ext`) |
| `test_constant_head_by_hand` | `server/tests/calc_lab_ext.rs` `constant_head_by_hand` (`--test calc_lab_ext`) |
| `test_falling_head_by_hand` | `server/tests/calc_lab_ext.rs` `falling_head_by_hand` (`--test calc_lab_ext`) |
| `test_permeability_example_and_checks` | `server/tests/calc_lab_ext.rs` `permeability_example_and_checks` (`--test calc_lab_ext`) |
| `test_point_load_by_hand` | `server/tests/calc_lab_ext.rs` `point_load_by_hand` (`--test calc_lab_ext`) |
| `test_point_load_mean_drops_extremes` | `server/tests/calc_lab_ext.rs` `point_load_mean_drops_extremes` (`--test calc_lab_ext`) |
| `test_relative_density_by_hand` | `server/tests/calc_lab_ext.rs` `relative_density_by_hand` (`--test calc_lab_ext`) |
| `test_relative_density_example_trials` | `server/tests/calc_lab_ext.rs` `relative_density_example_trials` (`--test calc_lab_ext`) |
| `test_dispersivity_governing_indicator` | `server/tests/calc_lab_ext.rs` `dispersivity_governing_indicator` (`--test calc_lab_ext`) |
| `test_saved_lab_test_copies_results` | API: `server/tests/api/test_lab_ext.rs` `test_lab_ext::test_saved_lab_test_copies_results` |
| `test_pile_analysis_gets_chemistry_notes` | API: `server/tests/api/test_lab_ext.rs` `test_lab_ext::test_pile_analysis_gets_chemistry_notes` |

## `backend/tests/test_eng_wall_slope.py` (15 tests)

| Python test | Rust |
| --- | --- |
| `test_das_cantilever_wall_example` | unit test `eng::wall::tests::das_cantilever_wall_example` (`server/src/eng/wall_tests.rs`) |
| `test_without_passive_sliding_drops_to_das_value` | unit test `eng::wall::tests::without_passive_sliding_drops_to_das_value` (`server/src/eng/wall_tests.rs`) |
| `test_earth_pressure_coefficients` | unit test `eng::wall::tests::earth_pressure_coefficients` (`server/src/eng/wall_tests.rs`) |
| `test_coulomb_and_mononobe_okabe_match_trial_wedge` | unit test `eng::wall::tests::coulomb_and_mononobe_okabe_match_trial_wedge` (`server/src/eng/wall_tests.rs`) |
| `test_wall_cohesion_tension_zone_and_water` | unit test `eng::wall::tests::wall_cohesion_tension_zone_and_water` (`server/src/eng/wall_tests.rs`) |
| `test_wall_seismic_and_coulomb_and_errors` | unit test `eng::wall::tests::wall_seismic_and_coulomb_and_errors` (`server/src/eng/wall_tests.rs`) |
| `test_infinite_slope_hand_calcs` | unit test `eng::slope::tests::infinite_slope_hand_calcs` (`server/src/eng/slope_tests.rs`) |
| `test_acads_benchmark_1a_bishop` | unit test `eng::slope::tests::acads_benchmark_1a_bishop` (`server/src/eng/slope_tests.rs`) |
| `test_simple_geometry_matches_points_geometry` | unit test `eng::slope::tests::simple_geometry_matches_points_geometry` (`server/src/eng/slope_tests.rs`) |
| `test_taylor_undrained_toe_circle` | unit test `eng::slope::tests::taylor_undrained_toe_circle` (`server/src/eng/slope_tests.rs`) |
| `test_cohesionless_slope_tends_to_infinite_slope` | unit test `eng::slope::tests::cohesionless_slope_tends_to_infinite_slope` (`server/src/eng/slope_tests.rs`) |
| `test_water_surcharge_and_seismic_lower_the_fs` | unit test `eng::slope::tests::water_surcharge_and_seismic_lower_the_fs` (`server/src/eng/slope_tests.rs`) |
| `test_classification_bands` | unit test `eng::slope::tests::classification_bands` (`server/src/eng/slope_tests.rs`) |
| `test_slope_input_errors` | unit test `eng::slope::tests::slope_input_errors` (`server/src/eng/slope_tests.rs`) |
| `test_api_runs_and_saves_new_analyses` | API: `server/tests/api/test_eng_wall_slope.rs` `test_eng_wall_slope::test_api_runs_and_saves_new_analyses` |

## `backend/tests/test_field_qc.py` (12 tests)

| Python test | Rust |
| --- | --- |
| `test_new_sheets_are_numbered_and_their_examples_calculate` | API: `server/tests/api/test_field_qc.rs` `test_field_qc::test_new_sheets_are_numbered_and_their_examples_calculate` |
| `test_daily_report_old_record_still_valid_and_new_fields_optional` | unit test `calc::field::tests::daily_report_old_record_still_valid_and_new_fields_optional` (`server/src/calc/field/tests.rs`) |
| `test_daily_report_delays_materials_crew_and_direction` | unit test `calc::field::tests::daily_report_delays_materials_crew_and_direction` (`server/src/calc/field/tests.rs`) |
| `test_sand_cone_hand_calculation` | unit test `calc::qc::tests::sand_cone_hand_calculation` (`server/src/calc/qc/tests.rs`) |
| `test_sand_cone_cone_trials_and_small_hole` | unit test `calc::qc::tests::sand_cone_cone_trials_and_small_hole` (`server/src/calc/qc/tests.rs`) |
| `test_dcp_correlations` | unit test `calc::qc::tests::dcp_correlations` (`server/src/calc/qc/tests.rs`) |
| `test_dcp_layers_hammer_factor_and_cumulative_blows` | unit test `calc::qc::tests::dcp_layers_hammer_factor_and_cumulative_blows` (`server/src/calc/qc/tests.rs`) |
| `test_checklist_fit_to_start_rules_and_excavation_slope` | unit test `calc::qc::tests::checklist_fit_to_start_rules_and_excavation_slope` (`server/src/calc/qc/tests.rs`) |
| `test_piezometer_series_alarm_and_rate` | unit test `monitor::tests::piezometer_series_alarm_and_rate` (`server/src/monitor_tests.rs`) |
| `test_settlement_change_basis_and_rate_alert` | unit test `monitor::tests::settlement_change_basis_and_rate_alert` (`server/src/monitor_tests.rs`) |
| `test_inclinometer_incremental_profile` | unit test `monitor::tests::inclinometer_incremental_profile` (`server/src/monitor_tests.rs`) |
| `test_instruments_roles_and_api` | API: `server/tests/api/test_field_qc.rs` `test_field_qc::test_instruments_roles_and_api` |

## `backend/tests/test_engineering.py` (30 tests)

| Python test | Rust |
| --- | --- |
| `test_factors_phi_30` | unit test `eng::engineering::tests::factors_phi_30` (`server/src/eng/engineering_tests.rs`) |
| `test_factors_phi_0` | unit test `eng::engineering::tests::factors_phi_0` (`server/src/eng/engineering_tests.rs`) |
| `test_strip_undrained_surface` | unit test `eng::engineering::tests::strip_undrained_surface` (`server/src/eng/engineering_tests.rs`) |
| `test_square_footing_hand_calc` | unit test `eng::engineering::tests::square_footing_hand_calc` (`server/src/eng/engineering_tests.rs`) |
| `test_deep_footing_uses_arctan` | unit test `eng::engineering::tests::deep_footing_uses_arctan` (`server/src/eng/engineering_tests.rs`) |
| `test_groundwater_reduces_capacity` | unit test `eng::engineering::tests::groundwater_reduces_capacity` (`server/src/eng/engineering_tests.rs`) |
| `test_gamma_sat_default` | unit test `eng::engineering::tests::gamma_sat_default` (`server/src/eng/engineering_tests.rs`) |
| `test_bearing_invalid` | unit test `eng::engineering::tests::bearing_invalid` (`server/src/eng/engineering_tests.rs`) |
| `test_decourt_uniform_sand_driven` | unit test `eng::engineering::tests::decourt_uniform_sand_driven` (`server/src/eng/engineering_tests.rs`) |
| `test_decourt_uniform_clay_uses_k120` | unit test `eng::engineering::tests::decourt_uniform_clay_uses_k120` (`server/src/eng/engineering_tests.rs`) |
| `test_decourt_bored_vs_driven_ratios` | unit test `eng::engineering::tests::decourt_bored_vs_driven_ratios` (`server/src/eng/engineering_tests.rs`) |
| `test_decourt_silt_k_values` | unit test `eng::engineering::tests::decourt_silt_k_values` (`server/src/eng/engineering_tests.rs`) |
| `test_decourt_layered_hand_calc` | unit test `eng::engineering::tests::decourt_layered_hand_calc` (`server/src/eng/engineering_tests.rs`) |
| `test_decourt_shaft_n_limits_and_tip_window` | unit test `eng::engineering::tests::decourt_shaft_n_limits_and_tip_window` (`server/src/eng/engineering_tests.rs`) |
| `test_decourt_nearest_spt_when_window_empty` | unit test `eng::engineering::tests::decourt_nearest_spt_when_window_empty` (`server/src/eng/engineering_tests.rs`) |
| `test_decourt_unknown_uscs_is_clay` | unit test `eng::engineering::tests::decourt_unknown_uscs_is_clay` (`server/src/eng/engineering_tests.rs`) |
| `test_decourt_soil_class_mapping` | unit test `eng::engineering::tests::decourt_soil_class_mapping` (`server/src/eng/engineering_tests.rs`) |
| `test_decourt_errors` | unit test `eng::engineering::tests::decourt_errors` (`server/src/eng/engineering_tests.rs`) |
| `test_pile_profile` | unit test `eng::engineering::tests::pile_profile` (`server/src/eng/engineering_tests.rs`) |
| `test_consolidation_nc_hand_calc` | unit test `eng::engineering::tests::consolidation_nc_hand_calc` (`server/src/eng/engineering_tests.rs`) |
| `test_consolidation_strip_with_water_two_sublayers` | unit test `eng::engineering::tests::consolidation_strip_with_water_two_sublayers` (`server/src/eng/engineering_tests.rs`) |
| `test_consolidation_oc_less_than_nc_and_mixed_branch` | unit test `eng::engineering::tests::consolidation_oc_less_than_nc_and_mixed_branch` (`server/src/eng/engineering_tests.rs`) |
| `test_consolidation_stress_decreases_with_depth` | unit test `eng::engineering::tests::consolidation_stress_decreases_with_depth` (`server/src/eng/engineering_tests.rs`) |
| `test_consolidation_zero_load_and_errors` | unit test `eng::engineering::tests::consolidation_zero_load_and_errors` (`server/src/eng/engineering_tests.rs`) |
| `test_crr_msf_rd_values` | unit test `eng::engineering::tests::crr_msf_rd_values` (`server/src/eng/engineering_tests.rs`) |
| `test_liquefaction_loose_sand_and_hand_calc` | unit test `eng::engineering::tests::liquefaction_loose_sand_and_hand_calc` (`server/src/eng/engineering_tests.rs`) |
| `test_liquefaction_skips_and_statuses` | unit test `eng::engineering::tests::liquefaction_skips_and_statuses` (`server/src/eng/engineering_tests.rs`) |
| `test_liquefaction_fines_increase_resistance` | unit test `eng::engineering::tests::liquefaction_fines_increase_resistance` (`server/src/eng/engineering_tests.rs`) |
| `test_liquefaction_equipment_corrections` | unit test `eng::engineering::tests::liquefaction_equipment_corrections` (`server/src/eng/engineering_tests.rs`) |
| `test_liquefaction_errors` | unit test `eng::engineering::tests::liquefaction_errors` (`server/src/eng/engineering_tests.rs`) |

## `backend/tests/test_calc_field.py` (24 tests)

| Python test | Rust |
| --- | --- |
| `test_catalogue_and_examples_validate_and_calculate` | API: `server/tests/api/test_calc_field.rs` `test_calc_field::test_catalogue_and_examples_validate_and_calculate` |
| `test_coordinate_table_total_depth_and_conversion` | unit test `calc::field::tests::coordinate_table_total_depth_and_conversion` (`server/src/calc/field/tests.rs`) |
| `test_work_instruction_totals` | unit test `calc::field::tests::work_instruction_totals` (`server/src/calc/field/tests.rs`) |
| `test_daily_report_progress` | unit test `calc::field::tests::daily_report_progress` (`server/src/calc/field/tests.rs`) |
| `test_hse_rates_without_double_count` | unit test `calc::field::tests::hse_rates_without_double_count` (`server/src/calc/field/tests.rs`) |
| `test_gps_point_and_logsheet` | unit test `calc::field::tests::gps_point_and_logsheet` (`server/src/calc/field/tests.rs`) |
| `test_topographic_and_benchmark` | unit test `calc::field::tests::topographic_and_benchmark` (`server/src/calc/field/tests.rs`) |
| `test_traverse_closed_loop_hand_checked` | unit test `calc::field::tests::traverse_closed_loop_hand_checked` (`server/src/calc/field/tests.rs`) |
| `test_traverse_link_and_errors` | unit test `calc::field::tests::traverse_link_and_errors` (`server/src/calc/field/tests.rs`) |
| `test_levelling_rise_and_fall_hand_checked` | unit test `calc::field::tests::levelling_rise_and_fall_hand_checked` (`server/src/calc/field/tests.rs`) |
| `test_pocket_penetrometer_and_test_pit` | unit test `calc::field::tests::pocket_penetrometer_and_test_pit` (`server/src/calc/field/tests.rs`) |
| `test_spt_template_options_reproduce_template` | unit test `calc::field::tests::spt_template_options_reproduce_template` (`server/src/calc/field/tests.rs`) |
| `test_spt_default_corrections_hand_checked` | unit test `calc::field::tests::spt_default_corrections_hand_checked` (`server/src/calc/field/tests.rs`) |
| `test_fvst_against_template_and_bjerrum_cap` | unit test `calc::field::tests::fvst_against_template_and_bjerrum_cap` (`server/src/calc/field/tests.rs`) |
| `test_permeability_constant_falling_rising` | unit test `calc::field::tests::permeability_constant_falling_rising` (`server/src/calc/field/tests.rs`) |
| `test_lugeon_values_and_flow_behaviour` | unit test `calc::field::tests::lugeon_values_and_flow_behaviour` (`server/src/calc/field/tests.rs`) |
| `test_field_cbr_template_example_and_rules` | unit test `calc::field::tests::field_cbr_template_example_and_rules` (`server/src/calc/field/tests.rs`) |
| `test_plate_load_test` | unit test `calc::field::tests::plate_load_test` (`server/src/calc/field/tests.rs`) |
| `test_resistivity_1d_k_factors_and_repeat_error` | unit test `calc::field::tests::resistivity_1d_k_factors_and_repeat_error` (`server/src/calc/field/tests.rs`) |
| `test_resistivity_2d_arrays_and_pseudo_section` | unit test `calc::field::tests::resistivity_2d_arrays_and_pseudo_section` (`server/src/calc/field/tests.rs`) |
| `test_downhole_interval_velocity_and_vs30` | unit test `calc::field::tests::downhole_interval_velocity_and_vs30` (`server/src/calc/field/tests.rs`) |
| `test_crosshole_direct_and_interval` | unit test `calc::field::tests::crosshole_direct_and_interval` (`server/src/calc/field/tests.rs`) |
| `test_thermal_needle_probe` | unit test `calc::field::tests::thermal_needle_probe` (`server/src/calc/field/tests.rs`) |
| `test_field_worksheet_round_trip` | API: `server/tests/api/test_calc_field.rs` `test_calc_field::test_field_worksheet_round_trip` |

## `backend/tests/test_calc_lab.py` (24 tests)

| Python test | Rust |
| --- | --- |
| `test_catalogue_examples_and_result_fields` | API: `server/tests/api/test_calc_lab.rs` `test_calc_lab::test_catalogue_examples_and_result_fields` |
| `test_out_of_range_lab_values_are_not_copied_into_results` | `server/tests/calc_lab.rs` `out_of_range_lab_values_are_not_copied_into_results` (`--test calc_lab`) |
| `test_water_content_and_density` | `server/tests/calc_lab.rs` `water_content_and_density` (`--test calc_lab`) |
| `test_specific_gravity_and_pycnometer_calibration` | `server/tests/calc_lab.rs` `specific_gravity_and_pycnometer_calibration` (`--test calc_lab`) |
| `test_grain_size_template_method_matches_the_laboratory` | `server/tests/calc_lab.rs` `grain_size_template_method_matches_the_laboratory` (`--test calc_lab`) |
| `test_grain_size_astm_method_and_classification` | `server/tests/calc_lab.rs` `grain_size_astm_method_and_classification` (`--test calc_lab`) |
| `test_uscs_symbols` | `server/tests/calc_lab.rs` `uscs_symbols` (`--test calc_lab`) |
| `test_atterberg_limits` | `server/tests/calc_lab.rs` `atterberg_limits` (`--test calc_lab`) |
| `test_proctor_compaction` | `server/tests/calc_lab.rs` `proctor_compaction` (`--test calc_lab`) |
| `test_cbr_specimens_rules_swell_and_design_value` | `server/tests/calc_lab.rs` `cbr_specimens_rules_swell_and_design_value` (`--test calc_lab`) |
| `test_cbr_origin_correction_and_errors` | `server/tests/calc_lab.rs` `cbr_origin_correction_and_errors` (`--test calc_lab`) |
| `test_unconfined_compression` | `server/tests/calc_lab.rs` `unconfined_compression` (`--test calc_lab`) |
| `test_uu_triaxial` | `server/tests/calc_lab.rs` `uu_triaxial` (`--test calc_lab`) |
| `test_cu_triaxial_needs_the_ring_factor_and_gives_total_and_effective_strength` | `server/tests/calc_lab.rs` `cu_triaxial_needs_the_ring_factor_and_gives_total_and_effective_strength` (`--test calc_lab`) |
| `test_strength_fit_edge_cases` | `server/tests/calc_lab.rs` `strength_fit_edge_cases` (`--test calc_lab`) |
| `test_direct_shear_standard_and_template_conversion` | `server/tests/calc_lab.rs` `direct_shear_standard_and_template_conversion` (`--test calc_lab`) |
| `test_consolidation` | `server/tests/calc_lab.rs` `consolidation` (`--test calc_lab`) |
| `test_time_curve_fitting` | `server/tests/calc_lab.rs` `time_curve_fitting` (`--test calc_lab`) |
| `test_swelling` | `server/tests/calc_lab.rs` `swelling` (`--test calc_lab`) |
| `test_los_angeles_abrasion` | `server/tests/calc_lab.rs` `los_angeles_abrasion` (`--test calc_lab`) |
| `test_sulfate_soundness` | `server/tests/calc_lab.rs` `sulfate_soundness` (`--test calc_lab`) |
| `test_slake_durability` | `server/tests/calc_lab.rs` `slake_durability` (`--test calc_lab`) |
| `test_saving_a_lab_test_calculates_its_results` | API: `server/tests/api/test_calc_lab.rs` `test_calc_lab::test_saving_a_lab_test_calculates_its_results` |
| `test_worksheet_preview_endpoint` | API: `server/tests/api/test_calc_lab.rs` `test_calc_lab::test_worksheet_preview_endpoint` |

## Notes

* `test_catalogue_examples_and_result_fields` (test_calc_lab) and
  `test_catalogue_and_examples_validate_and_calculate` (test_calc_field) read the worksheet catalogue
  and clean the examples with the record field rules (`records::clean_value`), so they are in the API
  test binary (they need the crate's catalogue and entity definitions, no HTTP). The narrower
  `tests/calc_lab.rs::every_example_calculates_and_fills_only_result_fields` stays as well.
* `test_pile_analysis_gets_chemistry_notes` runs the real pile analysis (`analysis_runner::run`) over a
  stored borehole and chemistry test; `tests/calc_lab_ext.rs::pile_notes_from_chemistry_tests` checks
  the note selection on its own.
* `test_calibration_on_a_date` calls `erp_lab.calibration_on` only; it is the unit test listed above.
* 127 Python tests mapped: 16 API tests ported here, the rest unit tests that already existed.
