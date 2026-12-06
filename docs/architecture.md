# MVP architecture

## Product and platform

Aquatunnel lets desktop applications keep their selected virtual recording or playback device while the user changes physical devices and routing in a mixer. The primary scenarios are switching microphones during a call, mixing up to three microphones, playing audio through up to three physical outputs, and directly monitoring microphones. The project is intended for GitHub publication under MIT.

The MVP uses native PipeWire and Wayland. WirePlumber continues to manage the desktop audio session. Aquatunnel manages its own nodes and connections and lists eligible endpoints exposed by PipeWire, including built-in, USB, and Bluetooth hardware. Active device profiles determine which endpoints are available. Direct ALSA, PulseAudio, and JACK backends, X11 support, and Bluetooth profile switching are outside the MVP. Validate compatibility with applications that use the installed PipeWire PulseAudio compatibility layer.

Per-application capture and automatic per-application routing are outside the current project scope. Defer Quickshell integration, a public control API, metering, additional effects, plugin hosting, recording, networking, hotkeys, and named profiles until after the MVP.

## Mixer contract

The Iced window uses this fixed arrangement, with horizontal scrolling when its width is constrained by Hyprland.

```text
[in1]  [in2]  [in3]   [virtual in]
[out1] [out2] [out3]  [virtual out]
```

| Cell | Contract |
|---|---|
| Physical input | Select a physical microphone. Provide volume, mute, a gate threshold slider, a compression slider, and independent toggles for each physical output. Its processed signal feeds the virtual microphone mix and any selected direct routes. Mute silences all contributions from that cell. |
| `virtual in` | Expose a mono source for recording applications. Mix the processed physical inputs and apply the virtual strip's gate, compressor, volume, and mute. Independent output toggles send this processed full mix to physical outputs. Mute silences the virtual source and its full-mix monitoring routes. Direct routes from other input cells retain their settings. |
| `virtual out` | Expose a stereo sink for playback applications. Apply volume, mute, and mono before distributing its signal to every assigned physical output. |
| Physical output | Select a physical output. Sum virtual playback and all selected mic contributions, then apply the output's volume, mute, and mono. A direct microphone route and a full-mix route to the same output add together even if both include that microphone. |

Place the mono control under the volume slider on every output cell. Convert stereo to mono with normalized summation and present the result on both output channels for stereo endpoints. Physical and virtual microphone strips apply gate, compression, volume, and mute in that order. Compression at 0% preserves the signal's dynamics. At 100% it provides the strongest leveling in the configured range. Determine the gate threshold mapping, compressor curve and time constants, and gain headroom during DSP validation.

```mermaid
flowchart LR
    M["Physical microphones"] --> I["Individual gate, compressor, volume and mute"]
    I --> S["Sum microphones"]
    I --> D["Direct mic sends"]
    S --> V["Virtual mic gate, compressor, volume and mute"]
    V --> R["Virtual source for recording"]
    V --> F["Full-mix sends"]
    A["Playback applications"] --> P["Virtual sink volume, mute and mono"]
    P --> X["Independent mix per physical output"]
    D --> X
    F --> X
    X --> O["Physical output volume, mute and mono"]
    O --> H["Physical endpoints"]
```

## Components and technology

```mermaid
flowchart LR
    GUI["Iced GUI"] <-->|"Unix socket"| Control["Daemon control plane"]
    GUI --- Theme["colors.toml"]
    Control --- Store["Versioned mixer state"]
    Control <--> Graph["PipeWire adapter"]
    Control --> DSP["Rust DSP"]
    Graph <--> PW["PipeWire graph"]
    Graph <--> DSP
```

| Workspace member | Responsibility |
|---|---|
| `crates/aquatunnel-daemon` | User service binary. Own the device inventory, desired state, effective routes, IPC server, persistence, PipeWire connection, and DSP. Keep these responsibilities in modules. |
| `crates/aquatunnel-gui` | Iced Wayland application. Present the mixer, forward commands, display effective status, reconnect, and manage the palette. |
| `crates/aquatunnel-protocol` | Shared types for commands, responses, snapshots, and events. Keep it independent of PipeWire, Iced, and audio buffers. |

Use the PipeWire Rust bindings for supported operations. Evaluate a multiport `pw_filter` first for DSP processing within the graph. Confirm topology and scheduling before committing to individual node and port APIs. Use low-level bindings only through the documented FFI adapter when required.

PipeWire Filter-Chain was considered for its reusable processing components. The chosen Rust DSP gives direct control over two-stage microphone processing and overlapping sends and allows offline testing. This makes DSP correctness and real-time safety project responsibilities. PipeWire remains responsible for scheduling, endpoint format negotiation, channel mapping at device boundaries, resampling, and clock adaptation.

The separate daemon keeps audio independent of the GUI lifetime. A single-process application would simplify state sharing but couple audio to window lifetime. The per-user systemd unit starts in the user's environment and does not require root or operation before login.

Iced was selected over GTK 4 and Qt to provide an application-owned visual configuration. The GUI creates a default `colors.toml` in the user's XDG configuration directory if it is absent. It observes changes, including file replacement, and applies valid palettes while running. Keep the last valid palette after invalid edits. At startup, use the built-in palette if the file is invalid. Report the configuration error without overwriting the user's file.

Use a private Unix socket under the user's runtime directory. Use bounded, framed JSON messages for the internal protocol. The daemon sends a snapshot on connection and reports command results and state changes. The GUI disables audio controls when disconnected, reconnects automatically, and requests current state. The Unix socket avoids a bus dependency while leaving framing and reconnection to the project. Keep the protocol internal in the MVP.

## Control, threading, and recovery

```mermaid
sequenceDiagram
    participant G as GUI
    participant D as Daemon control plane
    participant P as PipeWire graph
    participant R as RT callback
    G->>D: Connect and request state
    D-->>G: State snapshot
    G->>D: Change setting or route
    D->>D: Validate and update desired state
    D->>P: Reconcile links when needed
    D->>R: Publish bounded parameter snapshot
    R->>R: Apply at a block boundary
    D-->>G: Command result and effective state
    P-->>D: Device or graph event
    D->>P: Reconcile affected routes
    D-->>G: Updated device and route status
```

- Serialize control-plane state changes. Keep desired assignments and parameters separate from observed graph and routing status. Store one versioned mixer state, including mute and routing, with atomic replacement. Surface persistence and graph errors through typed results or status events and service diagnostics.
- Resolve saved devices using stable identifying properties, with PipeWire graph IDs kept as transient handles. Preserve the affected slot and settings on disconnect, show an unavailable indicator, and restore the route on an unambiguous match. Leave ambiguous assignments unresolved so the user can choose the device.
- Preserve the virtual node identities when changing or disconnecting physical devices within a running PipeWire session. Recreate owned nodes and reconcile routes on PipeWire recovery. A restart of the daemon or PipeWire can temporarily disconnect applications.
- Keep IPC and palette watching off the GUI rendering path. Start with the existing Iced and PipeWire event loops and add a separate async runtime only if justified.
- Use PipeWire's real-time callback with preallocated `f32` buffers, mono capture and stereo playback processing. Start validation at 44.1 and 48 kHz and use the negotiated graph rate and supported block sizes. Sum in floating point with headroom and bound the output at the delivery boundary. Do not add a user-facing limiter in the MVP.
- Avoid an additional Aquatunnel audio queue and DSP lookahead in the monitoring path. Handle unavailable inputs or buffers with silence on the affected path. Collect available underrun, overrun, and xrun diagnostics outside the callback using bounded, RT-safe counters or backend data. Measure before considering hand-written SIMD.
- On graceful shutdown, stop accepting commands, save pending state, and release owned links and nodes. After restart, restore saved settings and reconcile with the current device inventory.

## Open validation items

Validate the multi-output graph across different hardware clocks, device identification after profile changes and reconnects, and WirePlumber interaction. The observed reference environment is CachyOS with Hyprland, PipeWire 1.6.12, and WirePlumber 0.5.19. These are reference versions. Minimum supported system versions, dependency versions, the MSRV, supported block sizes, and numeric latency and resource limits follow from build and runtime validation. Revisit material architectural changes with the project owner.
