# Stage 1 PipeWire feasibility

The experiment uses a stereo sink and a mono source backed by PipeWire adapters. The sink's monitor ports feed a six-port `pw_filter`. A separate virtual sink supplies a synthetic microphone through its monitor port. The filter copies the microphone signal to the virtual source and mixes it into the stereo playback signal. PipeWire links each stereo output port to two test sinks. The callback reads and writes graph buffers for the current cycle without a project-owned audio queue.

Run on CachyOS or Arch with PipeWire, pipewire-pulse, WirePlumber, PulseAudio client tools, a C compiler, pkg-config, Python, GNU timeout and dbus-run-session.

```sh
bash experiments/pipewire/run.sh 44100
bash experiments/pipewire/run.sh 48000
```

The runner uses private PipeWire, PulseAudio and D-Bus sockets. WirePlumber uses its policy profile with hardware monitors disabled. The runner requests a graph quantum of 256 frames and saves `pw-top` output to show the negotiated rate, quantum and error counters. It selects the virtual sink and source by name using PulseAudio clients. The expected recordings contain 500 Hz on the virtual source and a mix of 500 Hz with 700 Hz on the left and 900 Hz on the right at both outputs. The runner removes one test output, restores its links explicitly after recreation, and checks its audio again and the virtual nodes' serials. The printed temporary directory contains the captures, server logs and graph snapshots.

## Verification results

- CachyOS reported PipeWire and pipewire-pulse 1.6.12, WirePlumber 0.5.19, and Rust 1.99.0. The C probe built and linked against the installed PipeWire headers and library with `-Wall -Wextra -Werror`.
- The shell script passed `bash -n`. The signal checker accepted generated reference recordings with the expected channel layout and rejected a silent output at 44.1 and 48 kHz. These fixtures were generated offline.
- Both D-Bus and a standalone PipeWire server failed to bind private Unix sockets with `EPERM` under the execution sandbox. The project owner ran both checks from a local CachyOS terminal. The captures and graph snapshots were then rechecked with the same signal verifier.
- The safe Rust binding API documents loop, context, registry, and core/proxy operations for discovery and graph object creation. Its documented modules do not include a safe filter wrapper. The low-level bindings expose the `pw_filter` operations for creation, listeners, ports, and DSP buffers. A Rust build against a selected release remains pending. Scope any Rust FFI adapter to filter operations, keep its callback data and port handles alive until processing stops, and borrow buffer pointers only within their processing cycle. See the [safe API](https://pipewire.pages.freedesktop.org/pipewire-rs/pipewire/) and [raw API](https://pipewire.pages.freedesktop.org/pipewire-rs/pipewire_sys/).

| Local check | 44.1 kHz | 48 kHz |
|---|---|---|
| PulseAudio client selection of stereo sink and mono source | Passed | Passed |
| Expected source tone and stereo mix at both test outputs | Passed | Passed |
| Test output replacement, explicit relinking and stable virtual node serials | Passed | Passed |
| Active graph quantum reported by `pw-top` | 2048 frames | 2048 frames |
| Error counters in the active `pw-top` snapshot | 0 | 0 |

The active graph used 2048 frames despite the requested default of 256. WirePlumber logged `no usable format found` for `aq-probe` under the policy profile, while the explicitly linked audio paths passed. The local terminal also emitted a bus connection message after verification. Its origin is unconfirmed.

The synthetic test sinks share a single graph clock. Distinct hardware clocks, device identification after physical reconnect and profile changes, normal desktop WirePlumber policy, xrun behavior and measured monitoring latency require a separate hardware run. The two test outputs receive an identical mix. Per-output DSP, maximum channel count, and automatic route restoration remain outside this probe.

## Physical playback check

From the desktop session, pass two stereo PipeWire node names to
`bash experiments/pipewire/hardware-playback.sh FIRST_NODE SECOND_NODE`.
Use `pw-link -i` to identify nodes with `playback_FL` and `playback_FR`
ports. Set both devices to a comfortable listening level before running.
The script plays an eight-second stereo tone through the filter and saves
the live links, graph and `pw-top` output. It removes its temporary sink
and filter on exit. This check covers playback fan-out. Physical capture,
reconnection and monitoring latency require separate checks.

The project owner reported successful playback on built-in ALSA analog audio
and MAJOR V Bluetooth headphones. The saved links show both stereo channels
connected to both outputs. In both short runs, `pw-top` showed both devices
running, with MAJOR V driving the graph at 48 kHz and a quantum of 2048 frames.
The displayed error counters were zero. Long-run clock drift, physical capture
and reconnection, and monitoring latency remain unmeasured.

Pass `--reconnect` before the two node names for the reconnect trial.
The signal file lasts two minutes. Wait for the disconnect prompt, then
disconnect the second output. Reconnect it when prompted. The script
looks for the same port names, relinks both channels, and checks PipeWire
serials for the playback client, virtual sink, filter and first output
against the before, detached and restored snapshots. Listen for interruptions
on the first output and confirm sound returns on the second. The reconnect
logic has been checked with synthetic snapshots and awaits a hardware run.

The MAJOR V reconnect trial passed in the desktop session. Both built-in
output links were active in the before, detached and restored snapshots.
Both Bluetooth links were active again after explicit relinking to the
replacement node. The player, sink, filter and built-in output retained
their serials. Active `pw-top` samples before and after the event showed
48 kHz, 2048 frames and zero errors for the tested nodes. Audio continuity
during the device transition was not measured.

The project owner skipped the physical microphone recording trial in
Stage 1. The synthetic mono source check at both rates remains recorded above.

Pass `--sustained` before the two output names for a two-minute playback
run with repeated `pw-top` samples. The script writes the samples to
`top.txt` and exits after playback. This mode has passed the shell syntax
check and awaits a desktop run.

The project owner also skipped the sustained hardware run for Stage 1.
The initial feasibility iteration is closed with these two checks deferred.
The verified prototype uses separate selectable virtual source and sink
adapters and one multiport `pw_filter` with explicit graph links and no
project-owned audio queue. The short wired/Bluetooth runs establish
simultaneous playback and explicit relinking after device replacement.
Long-run clock adaptation and xruns, physical capture, monitoring latency,
and the Rust FFI build remain to be verified. Stage 2 can begin after
authorization and covers offline Rust DSP and routing.
