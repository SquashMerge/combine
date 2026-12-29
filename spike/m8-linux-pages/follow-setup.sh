#!/bin/sh
# Runs as root inside ubuntu:24.04: what follow.py needs, without a compiler.
set -e
export DEBIAN_FRONTEND=noninteractive
apt-get update -q
apt-get install -y -q --no-install-recommends ca-certificates openssl gir1.2-webkit2-4.1 python3-gi python3-gi-cairo \
  bubblewrap xdg-dbus-proxy dbus dbus-x11 iproute2 procps xvfb xauth openbox xdotool xclip x11-utils \
  sway wl-clipboard fonts-dejavu-core libgl1-mesa-dri libegl1
apt-get clean
rm -rf /var/lib/apt/lists/*
useradd -m -u 1001 trial
