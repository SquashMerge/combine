#!/bin/sh
# The trial's containers, by exact name: image | up | page | in <command...> | down.
# The page's container has no way to the internet: its only network is private, and every name
# leads to the witness beside it.
set -e
cd "$(dirname "$0")"
IMG=${IMG:-combine-lx-img:noble}
NAME=${NAME:-combine-lx-page}
case "$1" in
image)
  docker run --name combine-lx-base --cpus 4 --memory 4g -v "$PWD:/spike:ro" ubuntu:24.04 sh /spike/setup.sh
  docker commit combine-lx-base combine-lx-img:noble && docker rm combine-lx-base ;;
up)
  mkdir -p work
  docker network inspect combine-lx-net >/dev/null 2>&1 || docker network create --internal --subnet 10.77.0.0/24 combine-lx-net
  docker run --rm --name combine-lx-cert -v "$PWD:/spike" --entrypoint sh combine-lx-img:noble /spike/cert.sh
  docker run -d --name combine-lx-witness --network combine-lx-net --ip 10.77.0.2 --cpus 1 --memory 512m -v "$PWD:/spike:ro" \
    combine-lx-img:noble python3 /spike/witness.py 10.77.0.2 dns
  sh env.sh page ;;
page)
  # SECCOMP=seccomp.json and PROC=1 are for WebKit's own sandbox (FINDINGS, sandbox).
  docker run -d --init --name "$NAME" --network combine-lx-net --ip "${IP:-10.77.0.3}" --cpus 4 --memory 5g --shm-size 1g \
    --sysctl net.ipv6.conf.all.disable_ipv6=0 ${SECCOMP:+--security-opt seccomp=$SECCOMP} ${PROC:+--security-opt systempaths=unconfined} \
    -v "$PWD:/spike" -v combine-lx-rust:/rust:ro "$IMG" sh /spike/inside.sh ;;
in)
  shift; docker exec -u trial -e DISPLAY=:7 -e XDG_RUNTIME_DIR=/run/trial -e HOME=/home/trial -w /spike "$NAME" "$@" ;;
down)
  for c in combine-lx-base combine-lx-cert combine-lx-page combine-lx-box combine-lx-witness; do docker rm -f "$c" 2>/dev/null || true; done
  docker network rm combine-lx-net 2>/dev/null || true ;;
remove)   # everything the trial made
  sh env.sh down
  docker volume rm combine-lx-rust || true
  docker rmi combine-lx-img:noble || true ;;
esac
