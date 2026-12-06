#!/usr/bin/env bash
set -euo pipefail

probe_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
if [[ ${1:-} != isolated ]]; then
    work=$(mktemp -d)
    trap 'printf "Probe logs and captures: %s\n" "$work"' EXIT
    mkdir -m 700 "$work/runtime"
    XDG_RUNTIME_DIR="$work/runtime" timeout --signal=TERM --kill-after=3s 45s dbus-run-session -- \
        bash "$probe_dir/run.sh" isolated "$work" "${1:-48000}"
    exit
fi

work=$2
rate=$3
[[ $rate == 44100 || $rate == 48000 ]]
pids=()
trap 'for pid in "${pids[@]}"; do kill "$pid" 2>/dev/null || true; done; wait' EXIT
export XDG_RUNTIME_DIR="$work/runtime" XDG_CONFIG_HOME="$work/config"
export XDG_STATE_HOME="$work/state" XDG_CACHE_HOME="$work/cache"
export XDG_CONFIG_DIRS="$work/system-config"
export PIPEWIRE_RUNTIME_DIR="$XDG_RUNTIME_DIR" PIPEWIRE_REMOTE=pipewire-0
export PULSE_RUNTIME_PATH="$XDG_RUNTIME_DIR/pulse"
export PULSE_SERVER="unix:$PULSE_RUNTIME_PATH/native"
unset PIPEWIRE_CONFIG_DIR PIPEWIRE_CONFIG_PREFIX PIPEWIRE_CONFIG_NAME WIREPLUMBER_CONFIG_DIR
mkdir -p -m 700 "$XDG_RUNTIME_DIR"
mkdir -p "$XDG_CONFIG_HOME/pipewire/pipewire.conf.d"

cat > "$XDG_CONFIG_HOME/pipewire/pipewire.conf.d/90-probe.conf" <<CONFIG
context.properties = {
    default.clock.rate = $rate
    default.clock.quantum = 256
    module.rt = false
    module.jackdbus-detect = false
}
context.objects = [
    { factory = adapter
      args = {
          factory.name = support.null-audio-sink
          node.name = aq-source
          media.class = Audio/Source/Virtual
          audio.position = [ MONO ]
          monitor.passthrough = true
          adapter.auto-port-config = {
              mode = dsp
              monitor = true
              position = preserve
          }
      }
    }
]
CONFIG

wait_for() {
    for ((attempt=0; attempt<50; attempt++)); do
        if "$@"; then return; fi
        sleep 0.1
    done
    printf 'Timed out waiting for %s\n' "$*" >&2
    return 1
}

cc -Wall -Wextra -Werror "$probe_dir/probe.c" \
    $(pkg-config --cflags --libs libpipewire-0.3) -o "$work/probe"
pipewire >"$work/pipewire.log" 2>&1 & pids+=("$!")
wait_for test -S "$XDG_RUNTIME_DIR/pipewire-0"
wireplumber --profile=policy >"$work/wireplumber.log" 2>&1 & pids+=("$!")
pipewire-pulse >"$work/pulse.log" 2>&1 & pids+=("$!")
wait_for test -S "$XDG_RUNTIME_DIR/pulse/native"
"$work/probe" >"$work/probe.log" 2>&1 & pids+=("$!")

sink() {
    pactl load-module module-null-sink sink_name="$1" channels="$2" \
        channel_map="$3" rate="$rate"
}

sink aq-sink 2 front-left,front-right
sink aq-mic 1 mono
sink aq-out-a 2 front-left,front-right
out_b=$(sink aq-out-b 2 front-left,front-right)

has_ports() {
    local outputs inputs
    outputs=$(pw-link -o)
    inputs=$(pw-link -i)
    [[ $outputs == *aq-probe:out-left* && $outputs == *aq-mic:monitor_MONO* &&
       $outputs == *aq-sink:monitor_FL* && $inputs == *aq-source:input_MONO* ]]
}
wait_for has_ports
pw-link -w aq-mic:monitor_MONO aq-probe:mic
pw-link -w aq-sink:monitor_FL aq-probe:left
pw-link -w aq-sink:monitor_FR aq-probe:right
pw-link -w aq-probe:source aq-source:input_MONO

has_output_ports() {
    [[ $(pw-link -i) == *"$1:playback_FR"* ]]
}

link_output() {
    wait_for has_output_ports "$1"
    pw-link -w aq-probe:out-left "$1:playback_FL"
    pw-link -w aq-probe:out-right "$1:playback_FR"
}
link_output aq-out-a
link_output aq-out-b

pactl list short sinks | tee "$work/sinks.txt"
pactl list short sources | tee "$work/sources.txt"
pw-dump > "$work/initial.json"
pw-link -l > "$work/links.txt"

python "$probe_dir/signal.py" generate "$work" "$rate"
record() {
    timeout 6s parec --raw --device="$1" --rate="$rate" \
        --format=s16le --channels="$2" --latency-msec=50 >"$work/$3.raw" &
    pids+=("$!")
}
record aq-source 1 source
record aq-out-a.monitor 2 out-a
record aq-out-b.monitor 2 out-b

paplay --device=aq-mic "$work/mic.wav" & pids+=("$!")
paplay --device=aq-sink "$work/playback.wav" & pids+=("$!")
sleep 1
pw-top -b -n 2 >"$work/top.txt"
pactl unload-module "$out_b"
output_removed() { [[ $(pw-link -i) != *aq-out-b:playback_FL* ]]; }
wait_for output_removed
pw-dump >"$work/detached.json"
sink aq-out-b 2 front-left,front-right
link_output aq-out-b
record aq-out-b.monitor 2 restored
sleep 2
pw-dump >"$work/restored.json"
python "$probe_dir/signal.py" verify "$work" "$rate"
