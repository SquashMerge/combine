# Sourced by desk.sh and host.sh: a herdr-core of this container's own and Combine's daemon.
# Neither runs before env.sh build has put the programs into /combine.
if [ -x /combine/combined ]; then
  mkdir -p ~/.config/combine ~/.config/herdr-core ~/project
  [ -d ~/project/.git ] || git init -q ~/project
  cp -R /desk/page /desk/app ~/project/
  printf '{"version": 1, "herdr_core_socket": "%s/herdr-core/desk.sock"}\n' "$XDG_RUNTIME_DIR" >~/.config/combine/daemon.json
  export HC_SESSION=desk
  (cd ~/project && hc server start && hc run --bg bash) >/tmp/core.log 2>&1 || echo "herdr-core didn't start, see /tmp/core.log"
  (while :; do combined serve; sleep 2; done) >/tmp/combined.log 2>&1 &
  # The checklist's running app, on loopback as a dev server is.
  (cd ~/project/app && exec python3 serve.py) >/tmp/app.log 2>&1 &
fi
