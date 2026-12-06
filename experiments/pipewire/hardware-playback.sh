#!/usr/bin/env bash
set -euo pipefail

mode=playback
case ${1:-} in
    --reconnect) mode=reconnect; shift ;;
    --sustained) mode=sustained; shift ;;
esac
if [[ $# != 2 || $1 == "$2" ]]; then
    printf 'Usage: %s [--reconnect|--sustained] <first output node> <second output node>\n' "$0" >&2
    exit 2
fi
probe_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
first=$1
second=$2
inputs=$(pw-link -i)
for output in "$@"; do
    for channel in FL FR; do
        if ! grep -Fxq -- "$output:playback_$channel" <<< "$inputs"; then
            printf 'Missing port: %s:playback_%s\n' "$output" "$channel" >&2
            exit 1
        fi
    done
done
if [[ $(pw-link -o) == *aq-probe:* ]]; then
    printf 'An aq-probe node already exists. Close the other probe first.\n' >&2
    exit 1
fi

work=$(mktemp -d)
sink="aq-stage1-hardware-$$"
module=
probe_pid=
player_pid=
cleanup() {
    for pid in "$player_pid" "$probe_pid"; do
        if [[ -n $pid ]]; then
            kill "$pid" 2>/dev/null || true
            wait "$pid" 2>/dev/null || true
        fi
    done
    if [[ -n $module ]]; then
        pactl unload-module "$module" || true
    fi
    printf 'Probe logs: %s\n' "$work"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

cc -Wall -Wextra -Werror "$probe_dir/probe.c" \
    $(pkg-config --cflags --libs libpipewire-0.3) -o "$work/probe"
case $mode in
    playback) seconds=8 ;;
    reconnect) seconds=120 ;;
    sustained) seconds=120 ;;
esac
python "$probe_dir/signal.py" generate "$work" 48000 --seconds "$seconds"
module=$(pactl load-module module-null-sink sink_name="$sink" channels=2 \
    channel_map=front-left,front-right rate=48000)
"$work/probe" >"$work/probe.log" 2>&1 & probe_pid=$!

for ((attempt=0; attempt<50; attempt++)); do
    ports=$(pw-link -o)
    if [[ $ports == *aq-probe:out-right* && $ports == *"$sink:monitor_FR"* ]]; then
        break
    fi
    sleep 0.1
done

pw-link -w "$sink:monitor_FL" aq-probe:left
pw-link -w "$sink:monitor_FR" aq-probe:right
link_output() {
    pw-link -w aq-probe:out-left "$1:playback_FL"
    pw-link -w aq-probe:out-right "$1:playback_FR"
}
link_output "$first"
link_output "$second"
printf 'Playing a %s-second tone on both outputs. Use Ctrl-C to stop.\n' "$seconds"
player="$sink-player"
paplay --device="$sink" --property="node.name=$player" --volume=32768 \
    "$work/playback.wav" & player_pid=$!
sleep 1
pw-link -l >"$work/links.txt"
pw-dump >"$work/active.json"
if [[ $mode == sustained ]]; then
    printf 'Collecting diagnostics for two minutes. Logs: %s\n' "$work"
    pw-top -b -n "$seconds" >"$work/top.txt"
else
    pw-top -b -n 3 | tee "$work/top.txt"
fi

wait_for_second() {
    local expected=$1 ports present
    for ((attempt=0; attempt<90; attempt++)); do
        kill -0 "$player_pid" 2>/dev/null || break
        ports=$(pw-link -i)
        present=false
        if grep -Fxq -- "$second:playback_FL" <<< "$ports" &&
           grep -Fxq -- "$second:playback_FR" <<< "$ports"; then
            present=true
        elif grep -Fxq -- "$second:playback_FL" <<< "$ports" ||
             grep -Fxq -- "$second:playback_FR" <<< "$ports"; then
            sleep 0.5
            continue
        fi
        if [[ $present == "$expected" ]]; then return; fi
        sleep 0.5
    done
    printf 'Timed out waiting for %s (ports present: %s).\n' "$second" "$expected" >&2
    return 1
}

if [[ $mode == reconnect ]]; then
    printf 'Disconnect the second output now. Leave the first output playing.\n'
    wait_for_second false
    pw-dump >"$work/detached.json"
    printf 'Reconnect the second output now.\n'
    wait_for_second true
    link_output "$second"
    sleep 1
    pw-dump >"$work/restored.json"
    pw-top -b -n 3 | tee "$work/top-restored.txt"
    python - "$probe_dir" "$work" "$sink" "$player" "$first" "$second" <<'PY_CHECK'
import sys
from pathlib import Path
from runpy import run_path

probe_dir, directory = map(Path, sys.argv[1:3])
node_serials = run_path(str(probe_dir / "signal.py"))["node_serials"]
sink, player, first, second = sys.argv[3:]
active, detached, restored = (
    node_serials(directory, snapshot)
    for snapshot in ("active", "detached", "restored")
)
for name in (sink, player, first, "aq-probe"):
    serial = active.get(name)
    if serial is None or serial != detached.get(name) or serial != restored.get(name):
        raise SystemExit(f"{name}: node missing or replaced")
if second not in active or second in detached or second not in restored:
    raise SystemExit(f"{second}: expected removal and reappearance")
if active[second] == restored[second]:
    raise SystemExit(f"{second}: expected a new node serial")
print("Output replaced and relinked. The player, sink, filter and first output retained their serials.")
PY_CHECK
    kill "$player_pid"
    wait "$player_pid" 2>/dev/null || true
else
    wait "$player_pid"
fi
player_pid=
