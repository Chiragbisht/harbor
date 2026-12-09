#!/bin/bash
# Stop ONLY the test Harbor (DISPLAY=:97), never the real one.
for p in $(pgrep -x harbor); do
  tr '\0' '\n' < /proc/$p/environ 2>/dev/null | grep -qx 'DISPLAY=:97' && kill $p
done
for p in $(pgrep -x Xvfb); do grep -q ':97' /proc/$p/cmdline && kill $p; done
true
