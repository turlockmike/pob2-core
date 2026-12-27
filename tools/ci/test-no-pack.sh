#!/usr/bin/env bash
# Rust tests that run without the gitignored Data Pack (packs/poe2-0_5.pack, parser-rules.json,
# config-rules.json). Used by .github/workflows/ci.yml on every OS; run locally the same way:
#   bash tools/ci/test-no-pack.sh
#
# Pack-dependent tests fail loudly when packs/ is missing (CAP-12 parity must never silently
# skip), so CI selects the pack-free set instead of running the whole workspace:
#   * every crate's unit tests and binaries (--lib --bins), except the pob2-runtime / pob2-cli /
#     pob2-wasm unit tests below that open the pack;
#   * the integration test targets that use no pack (pob2-mods moddb, pob2-sdk parity_report
#     and phase3_compat, pob2-cli encyclopedia) and the pob2-encyclopedia doctest.
# Verified 2026-12-26 by moving the packs aside: this set passes, and every other test target
# fails on pack.not_found except poe2_1_0_regression, whose tests return early without the 1.0 pack.
set -euo pipefail
cd "$(dirname "$0")/../.."

# A new test that opens a pack goes into PACK_UNIT_TESTS; tools/ci/check_pack_tests.py fails until
# it does. The `pack-tests` CI job runs the whole workspace with the pack, these tests included.
PACK_UNIT_TESTS=(
  engine::tests::audit_gear_detects_dead_mods_unparsed_mods_and_sorts_weakest_first
  engine::tests::encyclopedia_rpc_matches_the_sdk_handler
  engine::tests::framing_ignores_blank_lines_and_rejects_bad_input
  engine::tests::in_process_call_uses_the_transport_dispatch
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
  tests::wasm_engine_single_file_pack_uses_embedded_rules
  tests::wasm_engine_realism_rpc_surface
  tests::wasm_session_replace_item_keeps_innate_group
)
skips=()
for t in "${PACK_UNIT_TESTS[@]}"; do skips+=(--skip "$t"); done

python tools/ci/check_pack_tests.py --selftest
python tools/ci/check_pack_tests.py
cargo test --workspace --release --locked --lib --bins -- --exact "${skips[@]}"
cargo test --release --locked -p pob2-model --test clipboard -- --skip every_fixture_base_is_in_the_pack
cargo test --release --locked -p pob2-mods --test moddb
cargo test --release --locked -p pob2-sdk --test parity_report --test phase3_compat --test phase5_compat --test phase6_compat
# Phase 9 encyclopedia: pack-free by design (embedded catalog), incl. its doctest, and the
# `pob2 encyclopedia` CLI agent-eval run from an empty directory.
cargo test --release --locked -p pob2-encyclopedia
cargo test --release --locked -p pob2-cli --test encyclopedia
