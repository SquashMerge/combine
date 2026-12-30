#!/bin/sh
# One GNOME session at the scale in ~/.scale. It ends when GNOME Shell does.
read -r scale mode <~/.scale
# The mode is in pixels. Unless one is given there is as much room at 2 as at 1.
[ "$scale" = 2 ] && mode=${mode:-3200x2000}
mode=${mode:-1600x1000}
screen=$mode
features="[]"
case $scale in
*.*)
  # GNOME takes a fraction only with this switch, and rounds it without. Nested, it then tells the apps the
  # scale but draws its own picture at 1, so the screen is as large as that picture.
  features="['scale-monitor-framebuffer']"
  screen=$(echo "$mode" | awk -F x -v s="$scale" '{ printf "%dx%d", $1 / s, $2 / s }')
  ;;
esac
rm -f "$XDG_RUNTIME_DIR"/wayland-* "$XDG_RUNTIME_DIR/bus" /tmp/.X1-lock /tmp/.X11-unix/X1
Xvnc :1 -geometry "$screen" -depth 24 -rfbport 5900 -SecurityTypes VncAuth -PasswordFile ~/.vncpass -AlwaysShared &
screen_pid=$!
dbus-daemon --session --address="$DBUS_SESSION_BUS_ADDRESS" --nofork --nopidfile &
bus_pid=$!
first_pid=
# Whatever ends the session, all of it ends, so desk.sh keeps the log and starts the next one.
trap 'kill $first_pid "$bus_pid" "$screen_pid"; wait' EXIT
until [ -S /tmp/.X11-unix/X1 ] && [ -S "$XDG_RUNTIME_DIR/bus" ]; do
  kill -0 "$screen_pid" && kill -0 "$bus_pid" || exit 1
  sleep 0.2
done
gsettings set org.gnome.mutter experimental-features "$features"
gsettings set org.gnome.desktop.session idle-delay 0
# An input method beside the keyboard, to pick at the top right.
gsettings set org.gnome.desktop.input-sources sources "[('xkb', 'us'), ('ibus', 'libpinyin')]"
(
  until [ -S "$XDG_RUNTIME_DIR/wayland-0" ]; do sleep 0.5; done
  sleep 3
  if [ -x /combine/combine-app ]; then exec combine-app; else exec gnome-terminal; fi
) >/tmp/first-window.log 2>&1 &
first_pid=$!
env -u WAYLAND_DISPLAY -u GDK_BACKEND DISPLAY=:1 GNOME_SHELL_SESSION_MODE=ubuntu \
  MUTTER_DEBUG_DUMMY_MODE_SPECS="$mode" MUTTER_DEBUG_DUMMY_MONITOR_SCALES="$scale" \
  gnome-shell --nested --wayland
