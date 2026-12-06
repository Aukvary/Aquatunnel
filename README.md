# Aquatunnel

Aquatunnel is a per-user PipeWire mixer for Arch Linux and CachyOS. It
creates one virtual microphone and one virtual playback device, and
routes audio through up to three physical inputs and three outputs.
The Wayland mixer window can close while the user service keeps audio
running.

## Install on Arch Linux or CachyOS

From the checkout, run as your regular user:

```sh
sudo pacman -S --needed base-devel
./install.sh
systemctl --user enable --now aquatunnel.service
```

The installer builds the package from the current checkout. It invokes
the package manager for dependency installation and package installation.
Use `./install.sh --build-only` to build the package into
`target/packages`. The current `PKGBUILD` expects the source checkout;
run `makepkg -Cs` from its root for a direct package build.

The package contains both executables, the user service, the desktop
launcher and MIT license. Installation leaves the user's mixer state
and theme in their XDG directories. After an upgrade, restart an active
service with `systemctl --user restart aquatunnel.service` when you can
interrupt the virtual audio devices.

## Route audio

Open **Aquatunnel** from the application menu. Select a physical device in
the desired input or output slot. In recording apps choose **Aquatunnel
Microphone**. In playback apps choose **Aquatunnel Playback**, then pick
the physical playback slots in the mixer. PulseAudio apps use the same
devices through `pipewire-pulse` when installed.

For direct monitoring, enable a destination button under **Monitor
sends** on the appropriate input strip. For the processed full microphone
mix, enable the destination on **virtual in**. Start at a low headphone
volume when testing either route.

On first launch the window creates
`${XDG_CONFIG_HOME:-$HOME/.config}/aquatunnel/colors.toml`.
The [default palette](crates/aquatunnel-gui/src/colors.toml) shows the
fields. Use quoted `#RRGGBB` colors. Valid saves apply live. If an edit
contains an error, the window reports it and retains the last valid theme.
Mixer settings are saved separately in
`${XDG_STATE_HOME:-$HOME/.local/state}/aquatunnel/mixer.json`.

```sh
systemctl --user status aquatunnel.service
journalctl --user -u aquatunnel.service -f
```

## Build from source

Use a stable Rust toolchain, PipeWire development files, libclang and
pkg-config. On Arch/CachyOS, the PipeWire headers ship with
`libpipewire`, libclang is available through `clang`, and `pkgconf`
provides pkg-config. The GUI also needs Wayland, libxkbcommon, Fontconfig
and an installed font.

```sh
cargo build --locked --release --workspace
cargo test --locked --workspace
```

To run an unpackaged build, launch `target/release/aquatunnel-daemon`
and `target/release/aquatunnel-gui` in your Wayland session. Stop any
existing Aquatunnel user service before launching a separate daemon
on the same user socket.

The reference system is CachyOS with Hyprland, PipeWire 1.6.12,
WirePlumber 0.5.19 and Rust 1.99.0. Minimum supported versions are
still to be established. The active Bluetooth profile determines
whether a headset's microphone and playback ports can be used
together. Aquatunnel uses the ports exposed by PipeWire and leaves
profile selection to the session manager. See the
[architecture](docs/architecture.md) and
[verification status](docs/implementation.md) for the MVP scope and
acceptance results.
