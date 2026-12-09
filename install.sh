#!/bin/bash
# Build Harbor and install it for this user (no root needed).
set -e
cd "$(dirname "$0")"
cargo build --release
install -Dm755 target/release/harbor ~/.local/bin/harbor
install -Dm644 assets/local.chirag.Harbor.svg ~/.local/share/icons/hicolor/scalable/apps/local.chirag.Harbor.svg
# Sharp PNGs too: some menus and launchers prefer fixed sizes over SVG.
if command -v magick >/dev/null; then
  for z in 16 22 24 32 48 64 128 256 512; do
    mkdir -p ~/.local/share/icons/hicolor/${z}x${z}/apps
    magick -background none -density 600 assets/local.chirag.Harbor.svg -resize ${z}x${z} \
      ~/.local/share/icons/hicolor/${z}x${z}/apps/local.chirag.Harbor.png
  done
fi
install -Dm644 /dev/stdin ~/.local/share/applications/local.chirag.Harbor.desktop <<DESKTOP
[Desktop Entry]
Type=Application
Name=Harbor
GenericName=Claude Code sessions
Comment=Run several Claude Code sessions side by side, with git at hand
Exec=$HOME/.local/bin/harbor
Icon=$HOME/.local/share/icons/hicolor/scalable/apps/local.chirag.Harbor.svg
Terminal=false
Categories=Development;
StartupWMClass=local.chirag.Harbor
StartupNotify=true
DESKTOP
update-desktop-database ~/.local/share/applications 2>/dev/null || true
gtk-update-icon-cache -f -t ~/.local/share/icons/hicolor 2>/dev/null || true
command -v kbuildsycoca6 >/dev/null && kbuildsycoca6 >/dev/null 2>&1 || true
echo "Installed: ~/.local/bin/harbor"
