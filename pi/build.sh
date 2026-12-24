#!/bin/bash
# Builds the RouterCraft server on the Pi itself and starts it, for a setup folder that came
# with the source instead of a ready-built server. Run by routercraft-build.service at every
# boot (and from the setup page's Rebuild button). Does nothing when the current source
# is already built. Exits non-zero while offline so systemd retries it.
set -u
export DEBIAN_FRONTEND=noninteractive
APP_DIR=/opt/routercraft
STATE_DIR=/var/lib/routercraft-setup
TARBALL="$APP_DIR/routercraft-src.tar.gz"
NOTE="$STATE_DIR/build-status.txt"
export RUSTUP_HOME=/opt/rust/rustup CARGO_HOME=/opt/rust/cargo CARGO_TARGET_DIR=/opt/routercraft/target
mkdir -p "$STATE_DIR"

note() { echo "$(date '+%Y-%m-%d %H:%M') - $*" > "$NOTE"; echo "[routercraft-build] $*"; }

[ -f "$TARBALL" ] || { note "no RouterCraft source on the Pi"; exit 0; }
HASH="$(sha256sum "$TARBALL" | cut -c1-16)"
if [ -x "$APP_DIR/bin/routercraft-server" ] && [ "$(cat "$STATE_DIR/built-hash" 2>/dev/null)" = "$HASH" ]; then
  note "built and running (source $HASH)"
  systemctl is-active -q routercraft-server || systemctl start routercraft-server
  exit 0
fi

online() { curl -fsS --max-time 8 -o /dev/null https://static.rust-lang.org 2>/dev/null; }
for _ in $(seq 1 30); do online && break; note "waiting for the internet (join Wi-Fi on the setup page)"; sleep 10; done
online || { note "no internet yet, will retry"; exit 1; }

note "installing build tools"
if ! dpkg -s build-essential pkg-config git >/dev/null 2>&1; then
  apt-get update -q && apt-get install -y -q build-essential pkg-config git curl ca-certificates || { note "apt failed, will retry"; exit 1; }
fi
if [ ! -x "$CARGO_HOME/bin/cargo" ]; then
  note "installing Rust"
  curl -fsSL https://sh.rustup.rs | sh -s -- -y --profile minimal --default-toolchain stable --no-modify-path \
    || { note "Rust install failed, will retry"; exit 1; }
fi

# One core stays free: RouterCraft may be running a job meanwhile.
note "building RouterCraft (about 10 minutes on a Pi 5)"
rm -rf "$APP_DIR/src" && mkdir -p "$APP_DIR/src"
tar -xzf "$TARBALL" -C "$APP_DIR/src" || { note "source archive is damaged"; exit 1; }
cd "$APP_DIR/src" || exit 1
if ! "$CARGO_HOME/bin/cargo" build --release --locked --jobs "$(( $(nproc) > 1 ? $(nproc) - 1 : 1 ))" -p gantry-dev-server > "$STATE_DIR/build.log" 2>&1; then
  note "build failed, see $STATE_DIR/build.log"
  exit 1
fi
install -D -m 0755 "$CARGO_TARGET_DIR/release/gantry-dev-server" "$APP_DIR/bin/routercraft-server.new"
mv -f "$APP_DIR/bin/routercraft-server.new" "$APP_DIR/bin/routercraft-server"
echo "$HASH" > "$STATE_DIR/built-hash"
busy() { curl -fsS --max-time 3 http://127.0.0.1:8095/status 2>/dev/null | grep -q '"busy":true'; }
while busy; do note "built, starts when the machine is done with its job"; sleep 15; done
systemctl restart routercraft-server
note "built and running (source $HASH)"
