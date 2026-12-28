#!/bin/sh
# Inside the page's container: runs a command under a Wayland compositor (sway), started when it isn't there.
# Its screen is a window on Xvfb, so that xdotool's mouse and keyboard are its real ones.
if ! pgrep -x sway >/dev/null; then
  rm -f /run/trial/sway-ipc* /run/trial/wayland-*
  WLR_BACKENDS=x11 WLR_RENDERER=pixman setsid sway -c /spike/sway.conf >/tmp/sway.log 2>&1 &
  sleep 3
fi
SWAYSOCK=$(ls /run/trial/sway-ipc.*.sock | head -1) WAYLAND_DISPLAY=wayland-1 GDK_BACKEND=wayland exec "$@"
