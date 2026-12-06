# Implementation and acceptance

The approved MVP is described in [architecture](architecture.md). Begin the following stages only after the project owner authorizes implementation.

| Stage | Acceptance criteria |
|---|---|
| 1. PipeWire feasibility | Expose one selectable source and one selectable sink. Route a known test signal through each, fan out to multiple outputs, and check mixed device clocks, disconnect and reconnect, and WirePlumber behavior. Confirm the graph topology, available safe bindings, required FFI, and whether the monitoring path runs without an Aquatunnel audio queue. Record verified versions and reproducible commands. |
| 2. DSP and routing | Offline tests cover three-microphone summing, direct and full-mix send overlap, every mute point, gate threshold behavior, compressor bypass at 0% and increasing leveling, all mono controls, and bounded output. Exercise parameter changes and negotiated block handling. Verify finite output and no heap allocation or deallocation in tested callback paths. |
| 3. Daemon and IPC | In an isolated PipeWire session, exercise node discovery, underlying device replacement with stable virtual endpoints, route restoration, state persistence and recovery, IPC validation, state resynchronization, and restart handling. Repeated connection and disconnection must converge without accumulating owned graph links or nodes. Check that closing the GUI or dropping its connection leaves audio running. |
| 4. GUI and theme | Check that the eight cells stay in two rows and remain reachable by horizontal scrolling when resized in Hyprland tiled and scrolling layouts. Confirm first-open creation of the default palette and live application of valid edits, including replacement writes. Invalid edits retain usable colors. Confirm disabled audio controls during a daemon outage and recovery to the current state after reconnection. |
| 5. Packaging and MVP acceptance | Build and test the Arch package and quick installer. Verify installation of both binaries, the user service, application launcher, and license. Verify a fresh GUI launch creates `colors.toml` and service startup restores persisted state. Run the hardware checks below and record the results and any unresolved limitations. |

The [Stage 1 experiment](../experiments/pipewire/README.md) records the prototype topology, reproduction commands, and verification status.

## Quality checks

Run these commands from the workspace root once the workspace exists. Use the same quality gates in GitHub Actions.

```sh
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo build --locked --workspace
cargo test --locked --workspace
```

Use synthetic signals for deterministic DSP tests and virtual endpoints in a separate PipeWire session for automated integration tests. Keep host audio out of unattended tests. A missing integration environment must be reported as a skipped check with its reason. Include a sustained run at maximum channel count and repeated parameter changes, device events, and client reconnections. Check for xruns, resource growth, and inconsistent state during concurrent events.

For manual acceptance, use Wayland on Hyprland with PipeWire and WirePlumber. Exercise built-in, USB, and Bluetooth endpoints where available, including combinations of different connection types. Test the maximum intended configuration of three inputs and three outputs and the initial rate matrix of 44.1 and 48 kHz. Change or reconnect a physical mic while a client records the virtual source. Check playback on multiple outputs and verify that the individual toggles, mute controls, and mono behavior match the audio contract.

Measure wired monitoring latency against a direct PipeWire route with the same devices, rate, and block size. Record the route, device types, settings, baseline and Aquatunnel latency, and observed xruns. Report Bluetooth behavior separately. Record CPU, RSS, callback timing, and resource behavior for the sustained run. The verified initial results inform numeric thresholds and later regression checks.

## Distribution and documentation

Provide a `PKGBUILD` and a quick installation script for Arch and CachyOS. Build as the invoking user and rely on the package manager for privileged installation. Ship the desktop entry and user unit with the package. Document building from source, how to enable and start the service with `systemctl --user enable --now aquatunnel.service`, selecting virtual devices, customization via `colors.toml`, and viewing user-service logs. Preserve user configuration when running installation again. Document known platform limitations and verified versions.

Update the architecture documentation when an approved design change alters the contracts. Document public Rust interfaces where they exist and explain any FFI safety invariants at their implementation sites.

## Stage 2 offline DSP

The workspace starts with the library target of `aquatunnel-daemon`.
The DSP module uses the standard library, has no project-owned Rust
`unsafe`, and accepts borrowed planar buffers. A control-plane writer
publishes a validated set of parameters into preallocated atomic storage.
The mixer takes at most one snapshot per block and retains its previous
settings if a write overlaps the read. The DSP adds no audio queue or
lookahead.

The gate detects peaks at or above the threshold and holds open for
40 ms after the last qualifying peak. Linear gain ramps of 2 ms on
opening and 80 ms on closing preserve the waveform between peaks.
A zero threshold disables gating. The GUI displays the threshold in
dBFS and stores it as linear amplitude. The compressor starts leveling above 0.25 amplitude
(about −12 dBFS), with a static slope interpolated from unity at 0%
to 1/8 at 100%. Compression applies a smoothed gain reduction with
5 ms attack and 80 ms release coefficients derived from the graph rate.
Bypass clears the gain reduction. All strip gains are linear from 0 to 2.
Nonfinite input becomes silence and finite input is constrained to
normalized PCM. Sums retain internal floating-point headroom through
both stages, and delivery clips to [−1, 1].

Offline tests cover 44.1 and 48 kHz, negotiated blocks from 0 through
8192 frames, and the 2048-frame quantum seen in Stage 1. Missing or short
inputs contribute silence. Missing or short destinations are skipped.
Blocks above 8192 frames return an error before writing audio or changing
mixer state. The PipeWire adapter will need to handle this result when
selecting and processing supported quantums.

Run the workspace quality checks above and the x86-64 GNU/Linux glibc
allocator audit:

```sh
bash experiments/dsp/check-allocations.sh
```

The audit interposes glibc allocation and free entry points used by the
Rust system allocator and fails on a heap operation in the marked
section. The release-mode test exercises full routing, compression,
bypass, changed parameters and graph rates, missing capture, and
oversized-block rejection. The regular test suite also processes 4096
blocks with all input and output slots populated during concurrent
settings publication.

Rust and Cargo 1.99.0 were verified locally. Older toolchains, minimum
system versions, and GitHub Actions execution remain unverified. These
offline results do not measure PipeWire callback timing, xruns, RSS,
latency, or hardware clock behavior. Those checks require the graph
adapter and physical-device acceptance runs.

## Stage 3 control and IPC iteration

The `aquatunnel-protocol` crate defines the internal JSON messages, mixer
parameters and a four-byte big-endian frame length. Payloads are limited
to 64 KiB. Clients receive a complete snapshot when they connect, can
request it again, and receive updated snapshots when the revision changes.
Malformed frames end the connection. Valid commands with invalid
settings receive typed errors. An assignment command must include a
device key or explicitly clear the slot with a JSON null.

The daemon library supplies a nonblocking listener at
`$XDG_RUNTIME_DIR/aquatunnel/control.sock` when passed the user's runtime
directory. Its directory has mode 0700, an advisory lock excludes a
second listener, and bounded client and output queues limit resource use.
Disconnecting a client leaves the control state and DSP parameters intact.
The control plane resolves capture and playback assignments by node name
and, when saved, device serial. Missing or ambiguous matches preserve
the assignment. A resolved ID identifies an inventory node. Effective
link status will come from the PipeWire adapter.

The state file contains versioned desired settings. Changes are validated
and written through a same-directory temporary file, synchronized and
atomically replaced before publishing the settings to DSP. Failure
before replacement leaves the old settings active. Corrupt or
unsupported state is reported and preserved for recovery. Transient
PipeWire IDs are excluded from the saved state.

Serde and serde_json provide typed serialization and strict field
validation. Tempfile provides exclusive creation and atomic replacement
in the state directory. All three are maintained upstream and available
under MIT or Apache-2.0. Serde uses its derive feature. The lockfile
records the versions verified with Rust 1.99.0.

Run the quality checks above. To require the pathname socket test on
a host that permits Unix listeners, use:

```sh
AQUATUNNEL_REQUIRE_SOCKET_TEST=1 cargo test --locked -p aquatunnel-daemon --test control -- --nocapture
```

Local tests exercised fragmented frames, rejected commands, simulated node
replacement, state restoration, failed writes and malformed state. The
pathname socket test was skipped because the sandbox rejects Unix bind
with EPERM. In the project owner's CachyOS terminal, all four control
tests passed, including repeated Unix socket reconnections, rejection of
a second listener, and successful rebinding after shutdown. The logged
`Is a directory` error was the expected failed-write test fixture.
The Stage 1 isolated session runner hit the sandbox restriction when
starting D-Bus. GitHub Actions requires the pathname test. The project
owner subsequently downloaded the binding dependency tree and verified
that it builds on CachyOS.

## Stage 3 PipeWire daemon iteration

Build the binary with PipeWire development headers, libclang for bindgen,
and pkg-config installed:

```sh
cargo build --locked --bin aquatunnel-daemon
```

The daemon uses `pipewire` 0.10.1 (MIT) without optional API features.
The maintained upstream bindings handle the loop, proxy lifetime,
discovery and graph creation. The filter API has no safe wrapper in
that release. Its adapter is the sole module that uses the reexported
raw bindings. The adapter holds each dequeued buffer for one cycle,
checks its mapping and chunk bounds, and returns all dequeued buffers
before the callback exits. Its safety invariants are documented beside
the raw calls. The underlying PipeWire API was checked against the
[PipeWire 1.6.12 filter implementation](https://raw.githubusercontent.com/PipeWire/pipewire/1.6.12/src/pipewire/filter.c).

The daemon owns the `aquatunnel-microphone` and `aquatunnel-playback`
adapters, one DSP filter, and their links. It reconciles links by
node and port IDs and exposes effective link status alongside desired
assignments. Missing devices leave the corresponding settings intact.
Mono playback endpoints receive a normalized downmix. Capture uses the
mono port when available, then front-left, then the first eligible
capture port. The service keeps IPC available while retrying the graph
connection. State is read from `$XDG_STATE_HOME/aquatunnel/mixer.json`
or `$HOME/.local/state/aquatunnel/mixer.json`.

Run the isolated acceptance scenario from a terminal on CachyOS or Arch
with PipeWire, pipewire-pulse, WirePlumber, PulseAudio client tools,
Python 3, and dbus-run-session:

```sh
bash experiments/daemon/run.sh 48000
bash experiments/daemon/run.sh 44100
```

The scenario sets private bus, audio, configuration and state locations.
It exercises three capture and three playback slots, verifies reference
tones, drops and reconnects control clients during playback, and checks
for duplicate links across four output replacements. It also checks
persisted routing after a daemon restart and graph recovery in the same
daemon after a PipeWire restart. The 15-second initial run includes
repeated parameter changes. Set `AQUATUNNEL_SUSTAINED_SECONDS=60` for the
longer run. The temporary directory contains graph dumps, captures,
`pw-top` samples, process status and process logs.

The executable builds locally with Rust 1.99.0 and PipeWire 1.6.12.
The offline tests cover route selection, port order and simulated
replacement. The allocator audit covers the DSP path. The full scenario
remains pending on a host that permits Unix socket binding. The sandbox
rejects the isolated D-Bus socket before PipeWire starts. Minimum
supported system versions and SDK versions remain unverified.

The first CachyOS run at 48 kHz started the private services and timed out
while preparing synthetic capture ports, before launching the daemon.
The revised fixture uses the Stage 1 virtual source adapter topology and
discovers its unique mono connection ports by graph ID. The runner saves
`feed-ports.json` during that preparation so a failure retains the node
and port inventory. Capture selection accepts the monitor-backed output of
an eligible adapter source when it has no regular capture port.

The next CachyOS run reached virtual sink and source discovery, then
timed out waiting for the synthetic capture entries in IPC. The saved
PipeWire dump showed all six test devices and three active links joining
the virtual endpoints to the filter. The registry publishes a
subset of node properties and omits the `node.virtual` field used for
capture eligibility. Discovery now reads full node and device info via
registry-bound proxies and releases them on removal. The runner also
saves the last IPC snapshot on timeout when the daemon is reachable.
See the [PipeWire 1.6.12 node registry property list](https://raw.githubusercontent.com/PipeWire/pipewire/1.6.12/src/pipewire/impl-node.c).

The subsequent 48 kHz run discovered and assigned all six test endpoints.
Afterward IPC marked the assignments unavailable even though the graph
still contained the devices. Node and device events now update cached
properties only when their change mask includes properties. The native
protocol supplies an empty dictionary for state-only updates. The
discovery test covers preserving an existing device when a notification
has no identifying properties.

At 48 kHz on CachyOS, the source and all three outputs carried the
expected test tones before and after four output replacements. The
virtual endpoint and filter serials held through the replacements, the
signal remained available during IPC client reconnects, and a daemon
restart restored the persisted state. The same daemon also recreated all
12 mixer links after the PipeWire restart. The final PulseAudio clients
stayed suspended and the recordings were empty. PipeWire reported
attempts to change Format and PortConfig after an adapter had started.

The following iteration tried `item.features.no-format` on preconfigured
Aquatunnel endpoints and synthetic capture adapters so WirePlumber would
skip that configuration. Live stream graph dumps were added to capture
the state before recorders and players exit.
See [WirePlumber 0.5.19 audio adapter activation](https://raw.githubusercontent.com/PipeWire/wireplumber/0.5.19/modules/module-si-audio-adapter.c).

The next 48 kHz run received audio at the three outputs but captured
silence at the virtual microphone when PulseAudio clients attached.
The daemon now advertises the virtual endpoints' channel counts and
positions and waits for WirePlumber to configure their DSP ports before
linking them. Only the internal filter is excluded from WirePlumber's
session-item setup. The runner captures stream graphs before waiting
for routes to settle after client attachment and verifies the recorded
signals after the reconnect sequence.

The revised scenario passed end to end on CachyOS at 48 kHz with
PipeWire 1.6.12 and WirePlumber 0.5.19. Saved captures confirmed the
500 Hz microphone signal on the virtual source and the expected
500/700 Hz left and 500/900 Hz right mixtures on all three outputs,
including after a full PipeWire restart. The four output replacements
kept both virtual endpoint serials and the filter serial stable.
The mixer returned from 10 links while detached to 12 after
replacement, with no duplicate port pairs. The daemon also restored
the saved assignments after its own restart.

In samples from active audio, `pw-top` reported a graph quantum of 2048
frames, zero errors, and mixer BUSY values of 5.4–8.0 ms. Those values
are graph samples from the debug build. They do not measure end-to-end
latency. RSS sampled across the 15-second initial run was 9500–9512 KiB.
The daemon process used for the PipeWire restart sampled 9820–9824 KiB
during its post-restart audio round.

The 44.1 kHz scenario also passed, with a 60-second initial run at
three assigned capture and three assigned playback slots. The four
recorders each produced about 58 seconds of PCM. In addition to
the runner's signal checks, eleven 100 ms windows per recording,
spaced five seconds apart, matched the reference tones. The four
output replacements again kept virtual serials stable and returned
from 10 to 12 mixer links. Sound and saved assignments recovered
after the restart checks.

Active `pw-top` samples showed a quantum of 2048 frames, zero errors,
and mixer BUSY values of 4.4–8.2 ms across the 44.1 kHz scenario.
RSS was 9524–9536 KiB in the initial run and 9816–9820 KiB in the
post-PipeWire-restart audio round. The samples establish observed
behavior for this synthetic graph. Physical clocks, wired monitoring
latency, and platform minimums remain open for later acceptance.

## Stage 4 Iced mixer and theme

`aquatunnel-gui` uses Iced 0.14.0 (MIT) with the Wayland, tiny-skia and
thread-pool features. These provide native Wayland, a software renderer
and the task executor. The GUI adds the maintained `toml` parser with
Serde deserialization (MIT or Apache-2.0) for its palette; atomic
first-open creation reuses `tempfile`. See the
[Iced feature list](https://docs.rs/crate/iced/0.14.0/features).

The two rows share one scroll viewport. The window keeps the order
`in1 in2 in3 virtual in` and `out1 out2 out3 virtual out` as its width
changes. Use a touchpad, the horizontal scrollbar, or Shift with a mouse
wheel to move across the strips. With limited height the viewport also
scrolls vertically. The strip cards show desired device assignments
and the link state reported by the daemon. A daemon disconnect
disables device selection and all audio controls. The GUI automatically
reconnects and loads the daemon's first complete snapshot.

The GUI uses a background worker for IPC and palette I/O. Controls send
single-field edits so parallel clients can change unrelated controls
without overwriting one another. The GUI tracks pending controls until
the daemon acknowledges the revision and the matching or newer snapshot
arrives. Pending edits from an ended connection are discarded.

The GUI creates `$XDG_CONFIG_HOME/aquatunnel/colors.toml`, falling back
to `$HOME/.config/aquatunnel/colors.toml` when needed. The
[bundled palette](../crates/aquatunnel-gui/src/colors.toml) lists the nine
fields. Values are quoted `#RRGGBB` strings. Edits take effect without
restarting the GUI, including when a text editor replaces the file.
Invalid files stay on disk and the GUI displays a configuration error.
The palette remains at the last valid colors or the bundled defaults
during startup.

### Hyprland acceptance

Build both binaries and open the mixer from an ordinary Hyprland terminal.
To test first-open creation without changing an existing palette, use a
fresh configuration directory:

```sh
cargo build --locked --workspace
gui_config=$(mktemp -d)
XDG_CONFIG_HOME="$gui_config" target/debug/aquatunnel-gui &
printf '%s\n' "$gui_config/aquatunnel/colors.toml"
```

- In Hyprland's tiled and scrolling layouts, narrow the window. Reach
  every strip with horizontal scrolling and confirm each input stays
  aligned with the output beneath it.
- Confirm the printed file was created with defaults. Change `accent`
  to `"#F2C06C"` in the open window's palette and verify the active
  controls change color. Save another valid value via an atomic
  replacement. Then try an invalid value and confirm the warning and
  retained colors. Restore a valid file and verify the warning clears.
- With a daemon running from this workspace, change a control and
  confirm it survives closing and reopening the GUI. Stop the test
  daemon with the window open, verify the controls disable, then
  restart the same daemon and confirm the settings return. If using
  the desktop PipeWire session for local testing, start
  `target/debug/aquatunnel-daemon` only when there is no running
  Aquatunnel daemon. Use the same state directory across its restarts.
- With a test stream running through the daemon, close the GUI and
  confirm audio continues.

Formatting, Clippy, workspace build and tests passed under Rust 1.99.0.
Tests cover default palette creation, replacement writes, invalid
palettes, pending edits, reconnection state and validation of single-field
commands. The Cargo feature graph includes Wayland only for winit.
Launching the window in the agent sandbox fails with
`WaylandError(Connection(NoCompositor))`. The Hyprland acceptance
steps require the desktop session.

The project owner confirmed the native window launched and scrolling
worked in Hyprland, and reported that audio worked after the gate
adjustment. Separate results for tiled and scrolling layouts, live
palette edits and recovery from a daemon outage remain pending.

## Stage 5 package and final acceptance

The checkout builds the x86-64 Arch package with `PKGBUILD`.
`install.sh` builds with makepkg under the invoking user's account and
uses pacman for package installation. `--build-only` leaves the package
under `target/packages`. The current recipe snapshots the local
checkout during preparation. It pins Rust dependency resolution to
`Cargo.lock`, fetches the target's dependencies up front, and then
builds and tests with Cargo's locked offline mode. It is a local
checkout recipe.

The package installs both executables under `/usr/bin`,
`aquatunnel.desktop` under `/usr/share/applications`, the user unit
under `/usr/lib/systemd/user` and the MIT license. The installer does
not manage user settings or auto-enable the service. Start it with
`systemctl --user enable --now aquatunnel.service`. A foreground
daemon from source should be stopped first so it releases the user
socket.

### Installed-system checks

Run these in an ordinary CachyOS or Arch desktop session. If the
daemon is already in use, arrange the restart for an appropriate time.

1. Run `./install.sh` as your regular user. Check the package with
   `pacman -Q aquatunnel` and `pacman -Ql aquatunnel`.
2. Enable and start the user service, then open Aquatunnel from the
   application menu. Confirm the virtual microphone and playback
   devices are selectable. `journalctl --user -u aquatunnel.service -b`
   shows diagnostics for the current login.
3. Launch the installed GUI with a fresh configuration directory
   using `XDG_CONFIG_HOME="$(mktemp -d)" aquatunnel-gui`. Verify
   the first-open palette and follow the live-edit and layout checks
   in [Hyprland acceptance](#hyprland-acceptance).
4. Change an assignment and a parameter. Restart the user service
   with the GUI open and verify automatic reattachment and restoration
   of both values. Reinstall and verify the same settings and the
   user's theme remain present.
5. Play or record through the virtual endpoints and close the window.
   Verify audio continues. Disconnect and reconnect a selected physical
   device while recording; verify the virtual recording source keeps
   its identity and audio resumes on the restored route.

### Hardware measurements

Use the installed release build for hardware measurements. Record the
device models and active profiles, negotiated rate and quantum, and
the connected input and output slots. For wired monitoring latency,
capture a reference signal and the monitored physical output on a
shared recording clock. Use the same input, output, rate and quantum
for a direct PipeWire link and for the Aquatunnel send, with one route
active during each measurement. Compute the sample offset between
the reference and monitored transient and convert it to milliseconds.
Take several measurements for each route. Report Bluetooth behavior
separately because its transport and active profile affect the result.

For the sustained run, record the duration, active slots, parameter
changes, hotplug events and client reconnects. Save `pw-top` samples
with rate, quantum and error counters, and capture daemon CPU and RSS
during the run. The two synthetic acceptance runs establish behavior
at 44.1 and 48 kHz under the tested graph conditions. Physical-clock
behavior and end-to-end monitoring latency require these desktop
measurements.

To repeat the isolated synthetic scenario with the installed release
daemon, run from the checkout:

```sh
AQUATUNNEL_DAEMON=/usr/bin/aquatunnel-daemon bash experiments/daemon/run.sh 48000
AQUATUNNEL_DAEMON=/usr/bin/aquatunnel-daemon AQUATUNNEL_SUSTAINED_SECONDS=60 bash experiments/daemon/run.sh 44100
```

### Package verification results

On the CachyOS reference host, makepkg 7.1.0 built
`aquatunnel-0.1.0-1-x86_64.pkg.tar.zst` with Rust 1.99.0 via
`./install.sh --build-only`. The workspace's optimized tests ran in
makepkg's check phase. The pathname Unix test retained its sandbox
skip. The desktop entry passed desktop-file-validate and shell files
passed Bash syntax checks. The installer invocation checks verified
that normal mode passes `--install` to makepkg and build-only mode
omits it.

Pacman metadata and a staging install confirmed the package's two
binaries, launcher, user unit and MIT license paths. Pacman installed
and reinstalled the package into a temporary root with dependency
resolution bypassed for the empty root. The fixture palette and mixer
state stayed byte-identical across both transactions. The unprivileged
staging run emitted ownership warnings. The user unit enabled
successfully in the temporary root.

A host-wide installation and a live user-manager start remain
unverified in this environment. Systemd unit verification could not
set socket options under the sandbox. The installed-binary synthetic
runner also reached the sandbox's Unix bind restriction while starting
its private D-Bus session. The installed launch, live service checks,
and hardware measurement remain desktop verification items.
