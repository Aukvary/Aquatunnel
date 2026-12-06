#!/usr/bin/env bash
set -euo pipefail

usage() {
    printf 'Usage: %s [--build-only]\n' "${0##*/}"
}

makepkg_args=(--syncdeps --cleanbuild --force)
case ${1:-} in
    '') makepkg_args+=(--install) ;;
    --build-only) ;;
    -h|--help) usage; exit 0 ;;
    *) usage >&2; exit 2 ;;
esac
if (( $# > 1 )); then
    usage >&2
    exit 2
fi
if (( EUID == 0 )); then
    printf 'Run this script as your regular user. makepkg invokes pacman when privileges are needed.\n' >&2
    exit 1
fi
if ! command -v makepkg >/dev/null || ! command -v pacman >/dev/null; then
    printf 'This installer requires Arch Linux or CachyOS with makepkg and pacman.\n' >&2
    exit 1
fi
if ! pacman -Q base-devel >/dev/null 2>&1; then
    printf 'Install the build tools first with sudo pacman -S --needed base-devel.\n' >&2
    exit 1
fi

cd -- "$(dirname -- "${BASH_SOURCE[0]}")"
export BUILDDIR="${BUILDDIR:-$PWD/target/makepkg}"
export PKGDEST="${PKGDEST:-$PWD/target/packages}"
mkdir -p -- "$BUILDDIR" "$PKGDEST"
makepkg "${makepkg_args[@]}"

if [[ ${1:-} == --build-only ]]; then
    printf 'Package built in %s\n' "$PKGDEST"
else
    printf 'Aquatunnel installed. Start the user service with systemctl --user enable --now aquatunnel.service\n'
fi
