#!/bin/sh
# First program of combine-lx-desk, as an ordinary user: Xvnc, and in it GNOME Shell on Wayland.
# It starts the session again when that ends, so `env.sh scale` only writes the scale and ends it.
set -u
cp /desk/combine.desktop /tmp/ && mkdir -p ~/.local/share/applications ~/.local/share/com.squashmerge.combine
[ -x /combine/combine-app ] && mv /tmp/combine.desktop ~/.local/share/applications/
# env.sh up hands the password over in a file, which goes once Xvnc has its own.
until [ -f ~/.password ]; do sleep 0.2; done
(umask 077 && vncpasswd -f <~/.password >~/.vncpass)
rm ~/.password
[ -f ~/.scale ] || echo 1 >~/.scale
dbus-daemon --config-file=/desk/bus.conf --fork
. /desk/services.sh
hosts=~/.local/share/com.squashmerge.combine/hosts.json
[ -f "$hosts" ] || cat >"$hosts" <<EOF
{"version": 1, "hosts": [
  {"name": "desk", "socket": "$HOME/Library/Application Support/com.squashmerge.combined/combined.sock"},
  {"name": "second", "ssh": "combine-lx-host", "combined_path": "/combine/combined"}
]}
EOF
while :; do
  sh /desk/session.sh >/tmp/session.log 2>&1
  # `env.sh scale` has moved it already.
  [ ! -f /tmp/session.log ] || mv /tmp/session.log /tmp/session.last.log
  sleep 1
done
