#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/../.."

skip=" codex_availability windows_native managed_install muse_account_live pi_live omp_live real_acp_lifecycle real_quiet_survey coordinator "
tests=()
for f in crates/harness/tests/*.rs crates/preview/tests/*.rs crates/doc/tests/*.rs; do
  name="$(basename "$f" .rs)"
  [[ "$skip" == *" $name "* ]] || tests+=(--test "$name")
done
for t in misc geometry session_publication restart_resume side_chats message_queue voice_runtime \
  device_routing device_room plugin_services restart_hook lifecycle registry_client store_recovery \
  contract_vectors term_link_rig host_chaos sim_oracles engine_cluster_rig worktree_pool_chaos \
  turn_quiesce update_trial_rig; do
  tests+=(--test "$t")
done

exec cargo nextest run --config-file scripts/ci/nextest.toml --locked --no-fail-fast \
  -p cielon-harness -p cielon-engine -p cielon-sync -p cielon-update -p cielon-doc -p cielon-preview \
  -p cielon-mcp -p cielon-proto -p cielon-rpc -p cielon-orb -p cielon-voice-session -p cielon-voice-media \
  -p cielon-cli -p cielon-launch -p cielon-notify -p cielon-voice \
  -p cielon-microvm-host -p cielon-plugin-guard -p cielon-preview-label -p cielon-term-link -p cielon-sim \
  --features cielon-harness/native-fixture,cielon-sync/mock-server \
  --lib --bins --example transport_live "${tests[@]}" "$@"
