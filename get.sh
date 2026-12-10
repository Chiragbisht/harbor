#!/bin/sh
# Install or update Harbor from its latest GitHub release, for this user only.
#
#   curl -fsSL https://raw.githubusercontent.com/Chiragbisht/harbor/main/get.sh | sh
#   curl -fsSL https://raw.githubusercontent.com/Chiragbisht/harbor/main/get.sh | sh -s -- --uninstall
#
# Puts the app in ~/.local/bin, its icon and menu entry in ~/.local/share. It asks for your
# password only if the GTK 4 / VTE / GtkSourceView libraries are missing and need installing.

set -eu

REPO="Chiragbisht/harbor"
BIN="$HOME/.local/bin/harbor"
ICON="$HOME/.local/share/icons/hicolor/scalable/apps/local.chirag.Harbor.svg"
DESKTOP="$HOME/.local/share/applications/local.chirag.Harbor.desktop"

say() { printf '\033[1m%s\033[0m\n' "$*"; }
die() { printf 'Harbor: %s\n' "$*" >&2; exit 1; }

refresh_menu() {
  update-desktop-database "$HOME/.local/share/applications" 2>/dev/null || true
  gtk-update-icon-cache -f -t "$HOME/.local/share/icons/hicolor" 2>/dev/null || true
  if command -v kbuildsycoca6 >/dev/null 2>&1; then kbuildsycoca6 >/dev/null 2>&1 || true; fi
}

uninstall() {
  rm -f "$BIN" "$ICON" "$DESKTOP"
  refresh_menu
  say "Harbor removed. Your sessions and settings in ~/.config/harbor were kept."
}

# Run a command as root, asking for the password on the terminal (works under curl | sh).
as_root() {
  if [ "$(id -u)" = 0 ]; then "$@"
  elif command -v sudo >/dev/null 2>&1; then sudo "$@" </dev/tty
  else return 1
  fi
}

has_lib() { ldconfig -p 2>/dev/null | grep -q "$1" || /sbin/ldconfig -p 2>/dev/null | grep -q "$1"; }

install_libs() {
  if has_lib libgtk-4.so.1 && has_lib libvte-2.91-gtk4.so.0 && has_lib libgtksourceview-5.so.0 \
    && command -v git >/dev/null 2>&1; then
    return 0
  fi
  if command -v dnf >/dev/null 2>&1; then set -- dnf install -y gtk4 vte291-gtk4 gtksourceview5 git
  elif command -v apt-get >/dev/null 2>&1; then
    as_root apt-get update -qq || true
    set -- apt-get install -y libgtk-4-1 libvte-2.91-gtk4-0 libgtksourceview-5-0 git
  elif command -v pacman >/dev/null 2>&1; then set -- pacman -S --needed --noconfirm gtk4 vte4 gtksourceview5 git
  elif command -v zypper >/dev/null 2>&1; then set -- zypper --non-interactive install libgtk-4-1 libvte-2_91-gtk4-0 libgtksourceview-5-0 git
  else
    die "please install GTK 4, VTE (GTK 4 build), GtkSourceView 5 and git with your package manager, then run this again."
  fi
  say "Installing the libraries Harbor needs: $*"
  as_root "$@" || die "could not install them. Run this yourself, then run the installer again: sudo $*"
}

main() {
  [ "${1:-}" = "--uninstall" ] && { uninstall; return; }
  [ "$(uname -s)" = Linux ] || die "Harbor runs on Linux only."
  case "$(uname -m)" in
    x86_64 | amd64) arch=x86_64 ;;
    aarch64 | arm64) arch=aarch64 ;;
    *) die "no build for $(uname -m) yet. You can build it from source: https://github.com/$REPO" ;;
  esac
  command -v curl >/dev/null 2>&1 || die "curl is needed."
  command -v tar >/dev/null 2>&1 || die "tar is needed."

  install_libs

  tmp=$(mktemp -d)
  trap 'rm -rf "$tmp"' EXIT
  say "Downloading Harbor ($arch)"
  curl -fsSL "https://github.com/$REPO/releases/latest/download/harbor-$arch-linux.tar.gz" -o "$tmp/h.tgz" \
    || die "download failed. Check https://github.com/$REPO/releases"
  tar xzf "$tmp/h.tgz" -C "$tmp"
  src="$tmp/harbor-$arch-linux"

  # Refuse a system whose libraries are too old, before replacing anything.
  if LD_BIND_NOW=1 HARBOR_SOCKET="$tmp/none" "$src/harbor" ctl list 2>&1 | grep -q "symbol lookup error\|not found\|version .GLIBC"; then
    die "this system's GTK 4 / VTE / glibc are too old. Harbor needs GTK 4.12+, VTE 0.76+ and GtkSourceView 5 (Fedora 40+, Ubuntu 24.04+, Debian 13+, Arch)."
  fi

  mkdir -p "$(dirname "$BIN")" "$(dirname "$ICON")" "$(dirname "$DESKTOP")"
  # Install next to the old binary and rename, so a running Harbor keeps working.
  cp "$src/harbor" "$BIN.new" && chmod 755 "$BIN.new" && mv -f "$BIN.new" "$BIN"
  cp "$src/local.chirag.Harbor.svg" "$ICON"
  cat >"$DESKTOP" <<DESK
[Desktop Entry]
Type=Application
Name=Harbor
GenericName=Claude Code sessions
Comment=Run several Claude Code sessions side by side, with git at hand
Exec=$BIN
Icon=$ICON
Terminal=false
Categories=Development;
StartupWMClass=local.chirag.Harbor
StartupNotify=true
DESK
  refresh_menu

  say "Harbor is installed. Open it from your app menu, or run: harbor"
  if ! command -v claude >/dev/null 2>&1; then
    echo "Harbor runs Claude Code, which isn't installed yet: https://docs.anthropic.com/en/docs/claude-code"
  fi
  case ":$PATH:" in *":$HOME/.local/bin:"*) ;; *) echo "Tip: add ~/.local/bin to your PATH to run 'harbor' from a terminal." ;; esac
}

main "$@"
