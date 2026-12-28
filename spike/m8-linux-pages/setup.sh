#!/bin/sh
# Runs as root inside ubuntu:24.04. What the trial's programs need; see README part of FINDINGS.md.
set -e
export DEBIAN_FRONTEND=noninteractive
apt-get update -q
apt-get install -y -q --no-install-recommends \
  build-essential file pkg-config curl ca-certificates openssl git xdg-utils \
  libwebkit2gtk-4.1-dev gir1.2-webkit2-4.1 python3-gi python3-gi-cairo libssl-dev librsvg2-dev libayatana-appindicator3-dev libxdo-dev \
  bubblewrap xdg-dbus-proxy dbus dbus-x11 dnsutils iproute2 strace procps \
  xvfb xauth openbox xdotool x11-utils imagemagick \
  sway weston grim wtype \
  fonts-dejavu-core gstreamer1.0-plugins-base gstreamer1.0-plugins-good libgl1-mesa-dri libegl1
apt-get clean
rm -rf /var/lib/apt/lists/*
# Not root: bubblewrap and WebKit then behave as they do for a user.
useradd -m -u 1001 trial
