#!/usr/bin/env bash
set -euo pipefail

root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../.." && pwd)
rate=${1:-48000}
[[ $rate == 44100 || $rate == 48000 ]]
daemon=${AQUATUNNEL_DAEMON:-}
if [[ -z $daemon ]]; then
    cargo build --locked --manifest-path "$root/Cargo.toml" --target-dir "$root/target" --bin aquatunnel-daemon
    daemon="$root/target/debug/aquatunnel-daemon"
elif [[ $daemon != /* || ! -x $daemon ]]; then
    printf 'AQUATUNNEL_DAEMON must be an absolute path to the executable.\n' >&2
    exit 2
fi

work=$(mktemp -d)
trap 'printf "Stage 3 logs and captures: %s\n" "$work"' EXIT
mkdir -m 700 "$work/runtime"
export XDG_RUNTIME_DIR="$work/runtime" XDG_CONFIG_HOME="$work/config"
export XDG_STATE_HOME="$work/state" XDG_CACHE_HOME="$work/cache"
export XDG_CONFIG_DIRS="$work/system-config"
export PIPEWIRE_RUNTIME_DIR="$XDG_RUNTIME_DIR" PIPEWIRE_REMOTE=pipewire-0
export PULSE_RUNTIME_PATH="$XDG_RUNTIME_DIR/pulse"
export PULSE_SERVER="unix:$PULSE_RUNTIME_PATH/native"
unset PIPEWIRE_CONFIG_DIR PIPEWIRE_CONFIG_PREFIX PIPEWIRE_CONFIG_NAME WIREPLUMBER_CONFIG_DIR

timeout --signal=TERM --kill-after=5s 170s dbus-run-session -- \
    python3 "$root/experiments/daemon/acceptance.py" "$work" "$rate" \
    "$daemon"
