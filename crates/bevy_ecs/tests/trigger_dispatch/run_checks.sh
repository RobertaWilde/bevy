#!/usr/bin/env bash
set -euo pipefail

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../../.." && pwd)"
cd "${repo_root}"

echo "== format =="
cargo fmt -p bevy_ecs -- --check

echo "== unit tests =="
cargo test -p bevy_ecs --lib event::trigger_dispatch

echo "== public integration tests =="
cargo test -p bevy_ecs --test trigger_dispatch

echo "== quest example =="
cargo run -p bevy_ecs --example trigger_dispatch_quest

echo "== performance example compile =="
cargo check -p bevy_ecs --example trigger_dispatch_perf

echo "All trigger-dispatch checks passed."
