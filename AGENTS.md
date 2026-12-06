# Aquatunnel agent instructions

## Project and scope

Aquatunnel is an MIT-licensed Rust audio mixer for Linux. It exposes one virtual microphone and one virtual playback device through PipeWire. A per-user daemon keeps audio running independently of the Iced mixer window. The MVP targets CachyOS and Arch Linux with a native Wayland GUI validated on Hyprland.

Read [architecture](docs/architecture.md) and [implementation and acceptance](docs/implementation.md) before changing the project. These documents define the approved behavior, architectural boundaries, and delivery stages. Implement the authorized stage only. The current authorization covers these documents. Application implementation requires a separate user instruction.

## Development rules

- Agents MUST read applicable project instructions and inspect the existing implementation and tests before editing.
- Agents MUST follow the approved architecture and work in small, verifiable iterations. Obtain approval before substantial architectural changes or scope expansion.
- Agents MUST justify public interface changes and new dependencies. Review dependency maintenance, licensing compatibility, and the features actually needed.
- Agents MUST keep changes focused on the task. Avoid unrelated refactoring. Preserve existing behavior unless the task changes it.
- Agents MUST add or update tests appropriate to the behavior changed and keep affected documentation current.
- Agents MUST fix or report compilation and test failures. Do not replace required behavior with stubs or weaken tests to hide defects.
- Agents MUST report checks accurately, distinguishing executed checks from checks still pending.

## Rust and real-time boundaries

- Use Rust Edition 2024 and an up-to-date stable toolchain compatible with the selected dependencies. Establish the MSRV and minimum system versions by testing. Commit the workspace lockfile when the workspace exists.
- Keep the DSP and routing logic testable without a PipeWire server. Prefer safe Rust. Project-owned `unsafe` is permitted only in the isolated PipeWire FFI adapter where the safe bindings lack a required operation. Document ownership, lifetimes, threading rules, and the safety argument at each unsafe boundary.
- The real-time callback MUST use preallocated buffers and bounded work. It MUST NOT allocate or free heap memory, acquire blocking locks, wait on I/O, log, use IPC, or reconstruct the graph. Transfer parameters to it through a bounded, preallocated, nonblocking mechanism. Apply coherent parameter changes at block boundaries.
- Keep GUI, persistence, IPC, diagnostics, and graph management outside the real-time path. Follow the audio and state contracts in the architecture document.

## Verification and iteration reports

Once the workspace exists, run applicable checks from [implementation and acceptance](docs/implementation.md). A change is done when its behavior matches the approved scope, relevant tests and documentation are updated, and the results and remaining limitations are reported.

After each iteration report what was implemented, files changed, architectural decisions, checks executed and their outcomes, issues found, remaining limitations, and the proposed next implementation step.
