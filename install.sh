#!/bin/sh
# Install uplink for this user: the binary in ~/.local/bin, plus an icon and a desktop
# entry so it shows up in the app launcher. Run it again to update.
#
# In a release download the binary sits next to this script and is used as is; in a
# source checkout it is built with cargo first.
set -eu
cd "$(dirname "$0")"

if [ -f Cargo.toml ]; then
    cargo build --release
    binary=target/release/uplink
else
    binary=./uplink
fi

bin="$HOME/.local/bin"
data="${XDG_DATA_HOME:-$HOME/.local/share}"

install -Dm755 "$binary" "$bin/uplink"
install -Dm644 assets/uplink.svg "$data/icons/hicolor/scalable/apps/uplink.svg"
for s in 16 24 32 48 64 128 256 512; do
    install -Dm644 "assets/icons/uplink-$s.png" "$data/icons/hicolor/${s}x${s}/apps/uplink.png"
done
mkdir -p "$data/applications"
cat > "$data/applications/uplink.desktop" <<EOF
[Desktop Entry]
Type=Application
Name=Uplink
GenericName=Terminal
Comment=Client for the Rex terminal multiplexer
Exec=$bin/uplink
Icon=uplink
Terminal=false
Categories=System;TerminalEmulator;
Keywords=terminal;shell;rex;multiplexer;console;rexspace;
StartupWMClass=uplink
StartupNotify=true
EOF

# The app was called rexspace before: take away its launcher entry, icons and binary.
rm -f "$bin/rexspace" "$data/applications/rexspace.desktop" "$data/icons/hicolor/scalable/apps/rexspace.svg"
for s in 16 24 32 48 64 128 256 512; do
    rm -f "$data/icons/hicolor/${s}x${s}/apps/rexspace.png"
done

command -v update-desktop-database >/dev/null && update-desktop-database "$data/applications" || true
command -v gtk-update-icon-cache >/dev/null && gtk-update-icon-cache -q -t "$data/icons/hicolor" || true
# KDE caches icon lookups, including misses from before the icon existed.
rm -f "${XDG_CACHE_HOME:-$HOME/.cache}/icon-cache.kcache"
command -v kbuildsycoca6 >/dev/null && kbuildsycoca6 >/dev/null 2>&1 || true

echo "installed: $bin/uplink and $data/applications/uplink.desktop"
