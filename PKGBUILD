# Build from an Aquatunnel source checkout.
pkgname=aquatunnel
pkgver=0.1.0
pkgrel=1
pkgdesc='PipeWire microphone and playback mixer for Wayland'
arch=('x86_64')
license=('MIT')
depends=('glibc' 'gcc-libs' 'pipewire' 'wireplumber' 'wayland' 'libxkbcommon' 'fontconfig' 'ttf-font' 'systemd')
makedepends=('cargo' 'clang' 'pkgconf')
optdepends=('pipewire-pulse: select Aquatunnel endpoints in PulseAudio applications')

prepare() {
    # The source checkout replaces a release archive until there is a release.
    local checkout="$srcdir/$pkgname"
    rm -rf -- "$checkout"
    mkdir -p -- "$checkout"
    cp -a -- "$startdir"/{Cargo.toml,Cargo.lock,crates,packaging,LICENSE,README.md} "$checkout/"
    cd "$checkout"
    cargo fetch --locked --target "$CARCH-unknown-linux-gnu"
}

build() {
    cd "$srcdir/$pkgname"
    export CARGO_TARGET_DIR="$srcdir/$pkgname/target"
    cargo build --frozen --release --workspace --target "$CARCH-unknown-linux-gnu"
}

check() {
    cd "$srcdir/$pkgname"
    export CARGO_TARGET_DIR="$srcdir/$pkgname/target"
    cargo test --frozen --release --workspace --target "$CARCH-unknown-linux-gnu"
}

package() {
    cd "$srcdir/$pkgname"
    local binaries="target/$CARCH-unknown-linux-gnu/release"
    install -Dm755 "$binaries/aquatunnel-daemon" "$pkgdir/usr/bin/aquatunnel-daemon"
    install -Dm755 "$binaries/aquatunnel-gui" "$pkgdir/usr/bin/aquatunnel-gui"
    install -Dm644 packaging/aquatunnel.service "$pkgdir/usr/lib/systemd/user/aquatunnel.service"
    install -Dm644 packaging/aquatunnel.desktop "$pkgdir/usr/share/applications/aquatunnel.desktop"
    install -Dm644 LICENSE "$pkgdir/usr/share/licenses/$pkgname/LICENSE"
    install -Dm644 README.md "$pkgdir/usr/share/doc/$pkgname/README.md"
}
