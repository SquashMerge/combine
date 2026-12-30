# A Linux desktop in a container

For trying Combine's Linux app by hand without a Linux computer: Ubuntu 24.04 with GNOME 46 on Wayland, seen in a browser. It isn't in CI. It needs Docker, and runs with Docker's default rights as an ordinary user.

```sh
sh tools/linux-desktop/env.sh image    # once, and after a change in this folder: about 7 minutes, 4 GB
heavy-medium.sh sh tools/linux-desktop/env.sh build    # compile this checkout's Combine for it (AGENTS.md)
sh tools/linux-desktop/env.sh up       # prints the address and the password
sh tools/linux-desktop/env.sh down
```

Open `http://127.0.0.1:6090/vnc.html`, press **Connect** and type the password. It is new at each `up`, which alone prints it. In Combine, add the address as an app URL in a space on the machine Docker runs on. The password is never part of the address, which Combine keeps in `settings.json`. Without a build the desktop comes up with a terminal only. You can build while it is up; `down` and `up` then take the new programs.

`env.sh` lists the other commands. `COMBINE_LX_WORK` is the folder of the compiled programs and caches (`target/linux-desktop` unless set), `COMBINE_LX_CPUS` the desktop's processors (3).

## What runs

| Container | What |
|---|---|
| `combine-lx-desk` | Xvnc, in it GNOME Shell (`--nested --wayland`), in it Combine; its daemon and a herdr-core of its own |
| `combine-lx-host` | a second host for Combine, over ssh; also answers for `https://api.allowed.example` and `https://api.other.example` |
| `combine-lx-door` | noVNC, on 127.0.0.1:6090 |
| `combine-lx-build` | only while `build` runs; it alone can write to the folder of the compiled programs |

- `combine-lx-net` is internal, with Docker's `isolated` gateway mode (Docker 28 or later): the desktop and the second host reach neither the internet nor this machine, and this machine doesn't reach them. Tried on OrbStack with Docker 29.8.
- Only the door is on Docker's usual network too. It is meant for this machine: its port is published on 127.0.0.1, so other machines can't reach it. Programs and containers on this machine can knock, through that port or through the name OrbStack gives the door. What holds there is the password.
- Everything made here has the label `combine.linux-desktop`. Something with one of these names but without it is left alone, and the command stops.
- The containers see one folder of this machine, the compiled programs, read-only. What you do in the desktop is gone after `down`. `scale` keeps it, and the terminals.
- `remove` deletes the images as well. Docker's build cache is shared with everything else here, so it stays.

## For the checks

- **Page:** in a terminal in Combine, `python3 /desk/agent.py page`. It makes `page/index.html` a panel, with fields, lists, dragging, a `focus()` every second, and what its two sites answered: the allowed one says hello, the other is refused.
- **Agent:** `python3 /desk/agent.py check ID` and `act ID`, with the panel's ID, in the same terminal. A script, never a real agent.
- **App URL:** `http://127.0.0.1:5173` runs on both hosts. Change `~/project/app/index.html` and the page follows.
- **Memory:** `env.sh memory`.
- **Dark and light:** the switch in GNOME's menu at the top right.
- **Input method:** Chinese (Intelligent Pinyin), in the menu at the top right (`en`).
- **Packages:** put `combined`, `combine` and the archive's `herdr-core/herdr-core` (also linked as `hc`) into `$COMBINE_LX_WORK/out`, and no `combine-app`, before `up`. `env.sh put FILE.deb` installs the app, which then starts from GNOME's overview. `env.sh put FILE.AppImage` makes it executable; run it in the desktop with `--appimage-extract-and-run`, since there is no FUSE.

## What it doesn't show

- Graphics cards, touchpads, sound, several screens, KDE, x86_64 on an arm64 machine.
- WebKit's sandbox and AppArmor: Docker forbids the first and has no profile of ours.
- **Scale 1.25:** GNOME tells the apps 1.25, but nested it draws its own picture at 1. So it shows how an app takes such a scale, not how it looks on a screen. Scale 2 is drawn at 2.
