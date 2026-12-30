#!/usr/bin/env bash
# Rust tests that run without the gitignored Data Pack (packs/poe2-1_0.pack). Used by
# CI on every OS, through the `no-pack` check of tools/ci/check.py. To run only this:
#   python tools/ci/check.py no-pack
#
# Pack-dependent tests fail loudly when packs/ is missing (CAP-12 parity must never silently
# skip), so CI selects the pack-free set instead of running the whole workspace:
#   * every crate's unit tests and binaries (--lib --bins), except the pob2-runtime / pob2-cli /
#     pob2-wasm unit tests below that open the pack;
#   * the integration test targets that use no pack (pob2-mods moddb, pob2-sdk parity_report
#     and phase3_compat, pob2-cli encyclopedia) and the pob2-encyclopedia doctest.
# To check the selection, move packs/ aside and run this script.
set -euo pipefail
cd "$(dirname "$0")/../.."
PYTHON=${PYTHON:-python}

# A new test that opens a pack goes into PACK_UNIT_TESTS; tools/ci/check_pack_tests.py fails until
# it does. The `pack-tests` CI job runs the whole workspace with the pack, these tests included.
PACK_UNIT_TESTS=(
  engine::tests::audit_gear_detects_dead_mods_unparsed_mods_and_sorts_weakest_first
  engine::tests::encyclopedia_rpc_matches_the_sdk_handler
  engine::tests::framing_ignores_blank_lines_and_rejects_bad_input
  engine::tests::in_process_call_uses_the_transport_dispatch
  engine::tests::komaki_ally_rage_regen_propagates_to_minions_and_squire_and_clears_padding_flag
  engine::tests::load_with_squire_gear_attaches_squire_item_set
  engine::tests::phase2_set_main_evaluate_and_config_methods
  engine::tests::rank_listings_ranks_builds_pareto_frontier_and_detects_better_but_break
  engine::tests::summary_checks_detects_zero_damage_padding_flags_and_unread_lines
  engine::tests::summary_fields_supports_all_dps_and_minion_total_dps_without_unknown_warning
  sessions::tests::edits_mutate_a_cloned_build_doc
  tests::wasm_encyclopedia_is_byte_identical_to_native
  tests::wasm_engine_full_phase6_surface
  tests::wasm_engine_phase10_combo_and_optimize
  tests::c_abi_roundtrip_and_batch
  tests::wasm_engine_realism_rpc_surface
  tests::wasm_session_replace_item_keeps_innate_group
  gems::tests::gem_table_and_rank_gems_work_on_1_0_pack
  ggg_build::tests::export_emits_additional_text_on_attribute_passives_and_sanitizes_braces
  mcp::tests::mcp_handshake_tools_list_and_calls_work_over_warm_engine
  optimize::respec_tests::protect_qol_identifies_aoe_ms_reservation_notables_and_blocks_refunding_them
  optimize::respec_tests::subtree_refund_and_multihop_bridge_stay_connected
  phase6::tests::search_auto_injects_poe1_traps_without_false_positives
  search::tests::search_spectres_domain_returns_ids_names_and_spirit_costs
  tests::wasm_engine_refuses_a_pack_without_rules
  weights::tests::all_fallback_bases_exist_in_v1_0_pack
  weights::tests::all_new_probe_mod_lines_parse_under_v1_0_parser
  weights::tests::k31_probes_and_slot_resolution_match_poe2_1_0_1
  weights::tests::squire_weapon_weights_cover_full_poe2_1_0_pool_and_block_zero_crit_bases
  weights::tests::weights_batch_all_and_jewels_share_snapshot
  weights::tests::weights_comma_separated_slot_list_returns_custom_scope
  weights::tests::weights_emit_positive_expected_roll_and_typical_score
  weights::tests::weights_relative_currency_omits_price_option
  weights::tests::weights_unique_mode_handles_jewels_and_ranged_uniques
)
skips=()
for t in "${PACK_UNIT_TESTS[@]}"; do skips+=(--skip "$t"); done

"$PYTHON" tools/ci/check_pack_tests.py --selftest
"$PYTHON" tools/ci/check_pack_tests.py
cargo test --workspace --release --locked --lib --bins -- --exact "${skips[@]}"
cargo test --release --locked -p pob2-model --test clipboard -- --skip every_fixture_base_is_in_the_pack
cargo test --release --locked -p pob2-mods --test moddb
cargo test --release --locked -p pob2-sdk --test parity_report --test phase3_compat --test phase5_compat --test phase6_compat
# Phase 9 encyclopedia: pack-free by design (embedded catalog), incl. its doctest, and the
# `pob2 encyclopedia` CLI agent-eval run from an empty directory.
cargo test --release --locked -p pob2-encyclopedia
cargo test --release --locked -p pob2-cli --test encyclopedia
