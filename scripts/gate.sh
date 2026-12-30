#!/usr/bin/env bash
# Phase 2 gate runner (on primo, under the heavy broker).
set -u
cd "$HOME/.GH/NTRanch/edging"
export PATH="$HOME/.cargo/bin:/opt/cuda/bin:$PATH"
export RUSTC_WRAPPER=
LOG="$HOME/.GH/NTRanch/edging/gate.log"
: > "$LOG"
step() { echo "=== $* ===" | tee -a "$LOG"; "$@" 2>&1 | tee -a "$LOG"; return "${PIPESTATUS[0]}"; }
rc=0
step cargo fmt --check || rc=1
step cargo clippy --all-targets -- -D warnings || rc=1
step cargo test || rc=1
step cargo build || rc=1
step ./target/debug/edging-core --check-config || rc=1
step ./target/debug/edging --check-config || rc=1
echo "GATE_RC=$rc" | tee -a "$LOG"
exit $rc
