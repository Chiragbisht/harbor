#!/bin/bash
# Run the installed Harbor in a hidden Xvfb display (:97) with its own config and ctl socket.
# usage: devtools/run-x.sh <test-dir> [session-id-to-open]
T="${1:?test dir}"
"$(dirname "$0")/stop-x.sh"; sleep 0.4
Xvfb :97 -screen 0 1600x1000x24 -nolisten tcp >/dev/null 2>&1 &
python3 -c "import time;time.sleep(1)"
cd "$T"
HARBOR_SOCKET="$T/ctl.sock" DISPLAY=:97 GDK_BACKEND=x11 WAYLAND_DISPLAY= XDG_CONFIG_HOME="$T/cfg" HARBOR_OPEN="$2" \
  setsid dbus-run-session -- "$HOME/.local/bin/harbor" > "$T/x.log" 2>&1 &
