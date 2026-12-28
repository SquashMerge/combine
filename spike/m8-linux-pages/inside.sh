#!/bin/sh
# First process of the page's container: names, trust, a screen, a window manager, a witness for loopback.
echo "nameserver 10.77.0.2" > /etc/resolv.conf
cp /spike/work/ca.crt /usr/local/share/ca-certificates/trial.crt && update-ca-certificates >/dev/null 2>&1
mkdir -p /run/trial && chown trial /run/trial && chmod 700 /run/trial
python3 /spike/witness.py 127.0.0.1 >/tmp/witness.log 2>&1 &
Xvfb :7 -screen 0 1280x900x24 >/tmp/xvfb.log 2>&1 &
sleep 1
su trial -c 'DISPLAY=:7 openbox' >/tmp/openbox.log 2>&1 &
exec sleep infinity
