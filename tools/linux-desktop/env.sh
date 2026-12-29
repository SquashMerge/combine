#!/bin/sh
# A Linux desktop in a container, seen in a browser: Ubuntu 24.04 with GNOME on Wayland. See README.md.
#
#   image            make the images (once, and after a change in this folder)
#   build            compile this checkout's Combine for it, also while it is up; wrap it in heavy-medium.sh
#   up | down        start it, end it
#   scale N [WxH]    start GNOME again at scale 1, 1.25 or 2 (WxH: the screen in pixels)
#   put FILE         a .deb is installed, anything else goes to the desktop's home folder
#   in CMD...        run a command in the desktop, as its user
#   picture FILE     save the screen as a PNG
#   memory           what the pages, Combine and the whole desktop take
#   remove           down, and delete the images
#
# It touches only what has both a name from here and the label it gives to all it makes, and never prunes.
set -eu
here=$(cd "$(dirname "$0")" && pwd -P)
root=$(cd "$here/../.." && pwd -P)
desk=combine-lx-desk door=combine-lx-door host=combine-lx-host net=combine-lx-net builder=combine-lx-build
# Its value says what the thing is, since a container also has the labels of its image.
label=combine.linux-desktop
port=6090
# The compiled programs and the build's caches. Only its `out` is seen by the desktop, read-only.
work=${COMBINE_LX_WORK:-$root/target/linux-desktop}
# Docker takes a relative path for the name of a volume.
case $work in /*) ;; *) work=$PWD/$work ;; esac
cpus=${COMBINE_LX_CPUS:-3}

fail() { echo "env: $*" >&2; exit 1; }

# ours KIND NAME: the ID of our container, network or image, nothing if there is none. It stops at
# something of that name without our label. Call it in an assignment of its own: elsewhere the script goes on.
ours() {
  labels=.Config.Labels
  [ "$1" != network ] || labels=.Labels
  found=$(docker "$1" inspect -f "{{.Id}} {{index $labels \"$label\"}}" "$2" 2>/dev/null) || return 0
  case $found in
  *" $1") echo "${found% *}" ;;
  *) fail "the $1 $2 is there, but isn't ours: it has no label $label=$1. Nothing was done to it." ;;
  esac
}

running_desk() {
  desk_id=$(ours container "$desk")
  [ -n "$desk_id" ] || fail "it isn't up"
}
in_desk() { docker exec -i "$desk_id" "$@"; }

# GNOME's own word that it is there; it answers on its bus before it has drawn anything.
wait_for_gnome() {
  n=0
  until in_desk grep -q 'GNOME Shell started at' /tmp/session.log 2>/dev/null; do
    n=$((n + 1))
    if [ "$n" -gt 60 ]; then
      echo "env: GNOME didn't start. The ends of the last session's log and of this one's:" >&2
      in_desk sh -c 'tail -n 20 /tmp/session.last.log /tmp/session.log 2>/dev/null' >&2 || true
      return 1
    fi
    sleep 1
  done
}

down() {
  # All are looked at before the first is removed.
  door_id=$(ours container "$door")
  desk_id=$(ours container "$desk")
  host_id=$(ours container "$host")
  net_id=$(ours network "$net")
  for c in $door_id $desk_id $host_id; do docker rm -f "$c" >/dev/null; done
  for n in $net_id; do docker network rm "$n" >/dev/null; done
}

# What a failing `up` has made so far, by ID.
made=''
made_net=''
roll_back() {
  for c in $made; do docker rm -f "$c" >/dev/null || true; done
  for n in $made_net; do docker network rm "$n" >/dev/null || true; done
}

up() {
  image_id=$(ours image "$desk")
  [ -n "$image_id" ] || fail "make the images first: env.sh image"
  for c in "$desk" "$door" "$host"; do
    id=$(ours container "$c")
    [ -z "$id" ] || fail "it is up already, or partly: env.sh down"
  done
  id=$(ours network "$net")
  [ -z "$id" ] || fail "its network is there already: env.sh down"
  if nc -z 127.0.0.1 "$port" 2>/dev/null; then fail "port $port is taken"; fi
  mkdir -p "$work/out"
  trap roll_back EXIT
  trap 'exit 130' INT TERM HUP
  # Unset first: a variable the caller exported would stay exported, and docker would inherit it.
  unset password
  password=$(LC_ALL=C tr -dc 'a-km-z2-9' </dev/urandom 2>/dev/null | head -c 8)
  # No way out, and `isolated`: this machine has no address in it, nor a way to the containers' own.
  made_net=$(docker network create --label "$label=network" --internal \
    -o com.docker.network.bridge.gateway_mode_ipv4=isolated "$net")
  host_id=$(docker create --init --label "$label=container" --name "$host" --hostname "$host" --network "$made_net" \
    --network-alias api.allowed.example --network-alias api.other.example \
    --cpus 0.5 --memory 1g -v "$work/out:/combine:ro" "$image_id" sh /desk/host.sh)
  made=$host_id
  docker start "$host_id" >/dev/null
  desk_id=$(docker create --init --label "$label=container" --name "$desk" --hostname "$desk" \
    --network "$made_net" \
    --cpus "$cpus" --memory 8g --shm-size 1g -v "$work/out:/combine:ro" "$image_id" sh /desk/desk.sh)
  made="$desk_id $made"
  docker start "$desk_id" >/dev/null
  # By stdin: arguments and environments are in the list of processes. desk.sh waits for the file.
  printf '%s' "$password" | in_desk sh -c 'umask 077; cat >~/.password.new && mv ~/.password.new ~/.password'
  # Docker doesn't publish a port of an internal network, so the door is on the usual one too.
  # door.py can't tell that port from OrbStack's own name for the door; the password holds there.
  door_id=$(docker create --init --label "$label=container" --name "$door" \
    --cpus 0.5 --memory 256m -p "127.0.0.1:$port:$port" "$image_id" python3 /desk/door.py "$port" "$desk:5900")
  made="$door_id $made"
  docker network connect "$made_net" "$door_id"
  docker start "$door_id" >/dev/null
  # OrbStack starts the container also when it couldn't publish the port.
  n=0
  until curl -fs -m 2 "http://127.0.0.1:$port/vnc.html" 2>/dev/null | grep -q noVNC; do
    n=$((n + 1))
    [ "$n" -le 20 ] || fail "noVNC doesn't answer at 127.0.0.1:$port"
    sleep 1
  done
  wait_for_gnome
  trap - EXIT INT TERM HUP
  echo "Open http://127.0.0.1:$port/vnc.html, press Connect. Password: $password"
}

# make_image TARGET TAG: an image that the tag had before goes, since nothing would name it any more.
make_image() {
  old=$(ours image "$2")
  docker build --label "$label=image" --target "$1" -t "$2" "$here"
  new=$(ours image "$2")
  if [ -n "$old" ] && [ "$old" != "$new" ] && [ "$(docker image inspect -f '{{len .RepoTags}}' "$old" 2>/dev/null)" = 0 ]; then docker rmi "$old" >/dev/null; fi
}

usage() { sed -n '2,/^$/s/^# \{0,1\}//p' "$0" | sed '/^set /,$d' >&2; exit 2; }

command=${1:-}
[ $# -eq 0 ] || shift
docker version >/dev/null || fail "Docker doesn't answer"
case $command in
image)
  ours image "$desk:build" >/dev/null
  for c in "$desk" "$door" "$host" "$builder"; do
    id=$(ours container "$c")
    [ -z "$id" ] || fail "down first, and no build: $c uses the image"
  done
  make_image desk "$desk:latest"
  make_image build "$desk:build"
  ;;
build)
  image_id=$(ours image "$desk:build")
  [ -n "$image_id" ] || fail "make the images first: env.sh image"
  id=$(ours container "$builder")
  [ -z "$id" ] || fail "a build runs already"
  mkdir -p "$work"
  # COPYFILE_DISABLE: macOS's tar otherwise adds a ._ file beside each file that has attributes.
  (cd "$root" && git ls-files -z -co --exclude-standard | COPYFILE_DISABLE=1 tar --null -T - -cf -) |
    docker run --rm -i --init --label "$label=container" --name "$builder" --cpus "$cpus" --memory 8g \
      -e CARGO_BUILD_JOBS="$cpus" -v "$work:/work" "$image_id" sh /desk/build.sh
  ;;
up) up ;;
down) down ;;
scale)
  [ $# -ge 1 ] || usage
  running_desk
  # The old log goes first: its "started" isn't the new session's.
  in_desk sh -c 'echo "$*" >~/.scale; mv /tmp/session.log /tmp/session.last.log 2>/dev/null; pkill -x gnome-shell; true' sh "$@"
  wait_for_gnome
  echo "Connect again. The password is the one that up printed."
  ;;
put)
  [ $# -eq 1 ] || usage
  running_desk
  file=/home/ubuntu/$(basename "$1")
  docker cp "$1" "$desk_id:$file"
  # Docker keeps the file's mode and gives it to root.
  docker exec -u root "$desk_id" chown -R ubuntu:ubuntu "$file"
  case $1 in
  *.deb) docker exec -u root "$desk_id" apt-get install -y "$file" ;;
  *.AppImage) in_desk chmod u+x "$file" ;;
  esac
  ;;
in)
  running_desk
  in_desk "$@"
  ;;
picture)
  [ $# -eq 1 ] || usage
  running_desk
  in_desk env DISPLAY=:1 import -window root png:- >"$1"
  ;;
memory)
  running_desk
  host_id=$(ours container "$host")
  door_id=$(ours container "$door")
  in_desk python3 /desk/memory.py
  docker stats --no-stream --format '{{.Name}}: {{.MemUsage}}, processor {{.CPUPerc}}' "$desk_id" "$host_id" "$door_id"
  ;;
remove)
  # A build that still runs ends too.
  build_id=$(ours container "$builder")
  first=$(ours image "$desk:build")
  second=$(ours image "$desk:latest")
  down
  for c in $build_id; do docker rm -f "$c" >/dev/null; done
  [ -z "$first" ] || docker rmi "$desk:build" >/dev/null
  [ -z "$second" ] || docker rmi "$desk:latest" >/dev/null
  echo "The compiled programs stay in $work"
  ;;
*) usage ;;
esac
