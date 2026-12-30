# The images of the desktop in a container (env.sh). `desk` is what all three containers run,
# `build` has what building Combine needs. A changed script doesn't change `build`.
FROM ubuntu:24.04 AS base
ENV DEBIAN_FRONTEND=noninteractive LANG=C.UTF-8
# GNOME as Ubuntu ships it, an X server that is a VNC server, noVNC, what the .deb depends on, and
# an ssh server for the second host.
RUN apt-get update && apt-get install -y --no-install-recommends \
      gnome-shell gnome-shell-extension-ubuntu-dock gnome-settings-daemon ubuntu-settings \
      yaru-theme-gnome-shell yaru-theme-gtk yaru-theme-icon yaru-theme-sound \
      fonts-ubuntu fonts-dejavu-core fonts-noto-color-emoji fonts-noto-cjk librsvg2-common at-spi2-core ibus ibus-libpinyin \
      gnome-terminal gnome-text-editor nautilus \
      dbus dbus-user-session xdg-desktop-portal-gnome xdg-desktop-portal-gtk xdg-utils \
      tigervnc-standalone-server tigervnc-tools novnc websockify \
      libgl1-mesa-dri libegl-mesa0 libgles2 xwayland \
      libwebkit2gtk-4.1-0 libayatana-appindicator3-1 \
      openssh-server openssh-client openssl ca-certificates curl git file python3 procps \
      xdotool x11-utils imagemagick wl-clipboard \
  && rm -rf /var/lib/apt/lists/*
# There is no systemd. Without this folder GNOME doesn't look for its login service, and desk.sh
# starts an empty system bus as the ordinary user.
RUN rm -rf /run/systemd/seats \
  && mkdir -p -m 755 /run/dbus && chown ubuntu:ubuntu /run/dbus \
  && mkdir -p /run/user && install -d -m 700 -o ubuntu -g ubuntu /run/user/1000 \
  && mkdir -p -m 1777 /tmp/.X11-unix /tmp/.ICE-unix
# The picture fits the window it is looked at in.
RUN sed -i "s/initSetting('resize', 'off')/initSetting('resize', 'scale')/" /usr/share/novnc/app/ui.js \
  && grep -q "initSetting('resize', 'scale')" /usr/share/novnc/app/ui.js
# A made-up site, https://api.allowed.example, that the second host answers and the desktop trusts.
RUN mkdir /site && cd /site \
  && openssl req -x509 -newkey rsa:2048 -nodes -days 3650 -subj "/CN=Combine desktop test" \
       -addext basicConstraints=critical,CA:TRUE -keyout ca.key -out ca.crt 2>/dev/null \
  && openssl req -new -newkey rsa:2048 -nodes -subj "/CN=api.allowed.example" -keyout site.key -out site.csr 2>/dev/null \
  && printf 'subjectAltName=DNS:api.allowed.example,DNS:api.other.example\n' >site.ext \
  && openssl x509 -req -in site.csr -CA ca.crt -CAkey ca.key -CAcreateserial -days 800 -extfile site.ext -out site.crt 2>/dev/null \
  && cp ca.crt /usr/local/share/ca-certificates/combine-desktop-test.crt && update-ca-certificates >/dev/null \
  && rm ca.key site.csr site.ext && chown ubuntu:ubuntu site.key
USER ubuntu
WORKDIR /home/ubuntu
# The desktop reaches the second host by ssh, with keys that exist only in this image.
RUN mkdir -m 700 .ssh && ssh-keygen -q -t ed25519 -N '' -f .ssh/id_ed25519 && cp .ssh/id_ed25519.pub .ssh/authorized_keys \
  && ssh-keygen -q -t ed25519 -N '' -f .ssh/host_key \
  && printf '[combine-lx-host]:2222 %s\n' "$(cut -d' ' -f1,2 .ssh/host_key.pub)" >.ssh/known_hosts \
  && printf 'Host combine-lx-host\n  Port 2222\n' >.ssh/config
ENV XDG_RUNTIME_DIR=/run/user/1000 DBUS_SESSION_BUS_ADDRESS=unix:path=/run/user/1000/bus \
  WAYLAND_DISPLAY=wayland-0 GDK_BACKEND=wayland XDG_SESSION_TYPE=wayland XDG_CURRENT_DESKTOP=ubuntu:GNOME \
  PATH=/combine:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin

FROM base AS desk
COPY . /desk

# Compiling: Tauri's packages, and the toolchains of .github/workflows/release.yml.
FROM base AS build
USER root
ARG RUST=1.98.1 NODE=24.22.1
RUN apt-get update && apt-get install -y --no-install-recommends \
      build-essential pkg-config xz-utils libwebkit2gtk-4.1-dev librsvg2-dev libssl-dev libayatana-appindicator3-dev libxdo-dev \
  && rm -rf /var/lib/apt/lists/*
RUN case $(uname -m) in x86_64) a=x64 ;; *) a=arm64 ;; esac; f=node-v$NODE-linux-$a.tar.xz; cd /tmp \
  && curl -fsSLO "https://nodejs.org/dist/v$NODE/$f" && curl -fsSL "https://nodejs.org/dist/v$NODE/SHASUMS256.txt" | grep " $f\$" | sha256sum -c - \
  && tar -xJf "$f" -C /usr/local --strip-components 1 && rm "$f"
RUN install -d -o ubuntu -g ubuntu /src /work
USER ubuntu
RUN curl -fsSL https://sh.rustup.rs | sh -s -- -y --profile minimal --default-toolchain "$RUST" --no-modify-path
ENV PATH=/home/ubuntu/.cargo/bin:/usr/local/bin:/usr/bin:/bin
COPY build.sh /desk/build.sh
