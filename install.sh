#!/bin/sh
# Install into ~/.local; root is only used for --udev.
#
# From a source checkout this builds the program; from an unpacked release archive it installs the
# included binary; piped into a shell it downloads the latest release first.
set -eu

release_url="https://github.com/single9/ma270u-control/releases/latest/download"
archive="ma270u-x86_64-linux"

die() {
    echo "$1" >&2
    exit 1
}

# Download and unpack the latest release, and change into it.
enter_release() {
    [ "$(uname -sm)" = "Linux x86_64" ] ||
        die "Release binaries are x86_64 Linux only. Clone the repository and run ./install.sh to build from source."
    tmp="$(mktemp -d)"
    trap 'rm -rf "$tmp"' EXIT
    # Exiting from a signal trap runs the EXIT trap; dash does not run it for signals by itself.
    trap 'exit 130' INT
    trap 'exit 143' TERM
    cd "$tmp"
    echo "Downloading $release_url/$archive.tar.gz"
    curl -fsSLO --proto '=https' "$release_url/$archive.tar.gz"
    curl -fsSLO --proto '=https' "$release_url/$archive.tar.gz.sha256"
    sha256sum -c --quiet "$archive.tar.gz.sha256" || die "Checksum mismatch; nothing was installed."
    tar -xzf "$archive.tar.gz"
    cd "$archive"
}

build() {
    for pkg in gtk4 libadwaita-1; do
        pkg-config --exists "$pkg" ||
            die "Missing build dependencies. Install them with: sudo apt install libgtk-4-dev libadwaita-1-dev"
    done
    cargo build --release --locked
}

# The program starts with an older libadwaita but crashes when the GUI opens, so running it is not
# enough: also look for a function that libadwaita 1.7 added.
check_runtime() {
    adw="$(ldd "$1" | awk '/libadwaita-1/ { print $3 }')"
    "$1" --version >/dev/null ||
        die "The program cannot run on this system (missing or older runtime libraries). It needs Debian 13, Ubuntu 25.04, Fedora 42 or later."
    LC_ALL=C grep -aq adw_toggle_group_get_type "$adw" 2>/dev/null ||
        die "The program cannot run on this system. It needs libadwaita 1.7 or later (Debian 13, Ubuntu 25.04, Fedora 42 or later)."
}

install_files() {
    bin="$HOME/.local/bin/ma270u"
    apps="$HOME/.local/share/applications"
    install -Dm755 "$1" "$bin"
    mkdir -p "$apps"
    sed "s|@BIN@|$bin|" data/local.ma270u.Control.desktop > "$apps/local.ma270u.Control.desktop"
    update-desktop-database "$apps" 2>/dev/null || true
    echo "Installed $bin"
    case ":$PATH:" in
        *":$HOME/.local/bin:"*) ;;
        *) echo "Add $HOME/.local/bin to PATH to run ma270u from a terminal." ;;
    esac
}

# Load i2c-dev now and at boot, and let the logged-in user access the monitor.
install_udev() {
    echo "Setting up device permissions with sudo"
    sudo install -Dm644 data/60-ma270u-i2c.rules /etc/udev/rules.d/60-ma270u-i2c.rules
    echo i2c-dev | sudo tee /etc/modules-load.d/i2c-dev.conf >/dev/null
    sudo modprobe i2c-dev
    sudo udevadm control --reload
    sudo udevadm trigger --subsystem-match=i2c-dev
}

main() {
    udev=false
    for arg in "$@"; do
        case "$arg" in
            --udev) udev=true ;;
            *) die "Usage: install.sh [--udev]    (--udev also sets up device permissions, using sudo)" ;;
        esac
    done

    # When piped into a shell, $0 is the shell's name.
    case "$0" in
        install.sh | */install.sh) cd "$(dirname "$0")" ;;
        *) enter_release ;;
    esac

    if [ -f Cargo.toml ]; then
        build
        binary="${CARGO_TARGET_DIR:-target}/release/ma270u"
    else
        binary=./ma270u
        check_runtime "$binary"
    fi
    install_files "$binary"
    if "$udev"; then
        install_udev
    fi
}

# Called last, so that a partially downloaded script does nothing.
main "$@"
