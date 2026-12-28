#!/bin/sh
# Runs the rules trial on another system's WebKitGTK: other.sh <image> <short name>.
# The container gets the packages first, over Docker's usual network, and is then moved to the private one.
set -e
cd "$(dirname "$0")"
N=combine-lx-$2
docker run -d --init --name "$N" --cpus 3 --memory 4g --shm-size 1g --sysctl net.ipv6.conf.all.disable_ipv6=0 -v "$PWD:/spike" "$1" sleep infinity
docker exec -e DEBIAN_FRONTEND=noninteractive "$N" sh -c 'apt-get update -q && apt-get install -y -q --no-install-recommends \
  ca-certificates python3-gi python3-gi-cairo gir1.2-webkit2-4.1 xvfb openbox gstreamer1.0-plugins-base gstreamer1.0-plugins-good fonts-dejavu-core && useradd -m -u 1001 trial' >"work/$2.log" 2>&1
docker network connect --ip "${IP:-10.77.0.5}" combine-lx-net "$N"
docker network disconnect bridge "$N"
docker exec -d "$N" sh /spike/inside.sh
sleep 5
docker exec -u trial -e DISPLAY=:7 -e XDG_RUNTIME_DIR=/run/trial -e HOME=/home/trial -w /spike "$N" sh -c "$3"
docker rm -f "$N"
