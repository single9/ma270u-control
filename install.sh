#!/bin/sh
# Build and install into ~/.local; root is not required.
set -eu
cd "$(dirname "$0")"

for pkg in gtk4 libadwaita-1; do
    pkg-config --exists "$pkg" || {
        echo "Missing build dependencies. Install them with: sudo apt install libgtk-4-dev libadwaita-1-dev" >&2
        exit 1
    }
done
cargo build --release --locked

bin="$HOME/.local/bin/ma270u"
apps="$HOME/.local/share/applications"
install -Dm755 "${CARGO_TARGET_DIR:-target}/release/ma270u" "$bin"
mkdir -p "$apps"
sed "s|@BIN@|$bin|" data/local.ma270u.Control.desktop > "$apps/local.ma270u.Control.desktop"
update-desktop-database "$apps" 2>/dev/null || true
echo "Installed $bin"
