#!/bin/bash
# Sets up a Raspberry Pi (Pi OS Lite 64-bit) as a headless RouterCraft machine server.
# Safe to run again at any time.
#
# This script needs no network: setup page, Wi-Fi fallback hotspot, the USB rule, the
# services and, if it is in the folder, the ready-built RouterCraft server. Without a
# ready-built one, build.sh (run by routercraft-build.service) installs Rust and builds it
# from source, which needs the internet; it retries until online.
#
# Expected layout next to this pi/ folder:
#   pi/                 these scripts
#   ui/                 the built web UI (ui/dist)
#   bin/routercraft-server   the server for ARM64 (gantry-dev-server --release), or
#   routercraft-src.tar.gz   its source, to build on the Pi
#   seed/config.json    optional: {"hotspot_ssid": "...", "hotspot_password": "..."}
set -u
SRC_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
APP_DIR=/opt/routercraft
CONF_DIR=/etc/routercraft
CONF="$CONF_DIR/config.json"
STATE_DIR=/var/lib/routercraft-setup

log() { echo "[routercraft-install] $*"; }
[ "$(id -u)" -eq 0 ] || { echo "Run this as root (sudo)." >&2; exit 1; }

mkdir -p "$APP_DIR" "$CONF_DIR" "$STATE_DIR"

if [ "$SRC_DIR" != "$APP_DIR" ]; then
  log "Copying setup files from $SRC_DIR"
  rm -rf "$APP_DIR/pi" "$APP_DIR/ui"
  cp -a "$SRC_DIR/pi" "$APP_DIR/pi"
  [ -d "$SRC_DIR/ui" ] && cp -a "$SRC_DIR/ui" "$APP_DIR/ui"
  rm -f "$APP_DIR/routercraft-src.tar.gz"
  [ -f "$SRC_DIR/routercraft-src.tar.gz" ] && cp "$SRC_DIR/routercraft-src.tar.gz" "$APP_DIR/routercraft-src.tar.gz"
  if [ -f "$SRC_DIR/bin/routercraft-server" ]; then
    # Put in place in one move: the old one may be running.
    install -D -m 0755 "$SRC_DIR/bin/routercraft-server" "$APP_DIR/bin/routercraft-server.new"
    mv -f "$APP_DIR/bin/routercraft-server.new" "$APP_DIR/bin/routercraft-server"
  fi
  if [ -f "$SRC_DIR/seed/config.json" ] && [ ! -f "$CONF" ]; then
    install -m 0600 "$SRC_DIR/seed/config.json" "$CONF"
  fi
  # The hotspot password does not stay on the FAT boot partition, which any PC can read.
  rm -rf "$SRC_DIR/seed" 2>/dev/null || true
fi
chmod 0755 "$APP_DIR"/pi/*.sh "$APP_DIR/pi/portal.py"

# Settings: fill in whatever is missing.
python3 - "$CONF" <<'PY'
import json, os, secrets, sys
path = sys.argv[1]
try:
    cfg = json.load(open(path))
except Exception:
    cfg = {}
# It also opens the setup page and RouterCraft until another password is set, so it can't be one
# that somebody in range could guess. No letters that look like others.
letters = 'abcdefghjkmnpqrstuvwxyz23456789'
defaults = {
    'hotspot_ssid': 'RouterCraftSetup',
    'hotspot_password': '-'.join(''.join(secrets.choice(letters) for _ in range(4)) for _ in range(3)),
}
for k, v in defaults.items():
    cfg.setdefault(k, v)
fd = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
with os.fdopen(fd, 'w') as fh:
    json.dump(cfg, fh, indent=2)
    fh.write('\n')
PY

# The RouterCraft server runs as its own user and reaches the machine through group dialout.
id routercraft >/dev/null 2>&1 || useradd --system --home-dir /var/lib/routercraft --create-home --shell /usr/sbin/nologin --groups dialout routercraft
mkdir -p /var/lib/routercraft && chown routercraft:routercraft /var/lib/routercraft

# RouterCraft's login password: the setup page password, or the hotspot password until one is set.
# Only the hash is stored, readable by root and the routercraft user.
chown root:routercraft "$CONF_DIR" && chmod 0750 "$CONF_DIR"
chmod 0600 "$CONF"
if [ ! -f "$CONF_DIR/auth.json" ]; then
  python3 - "$CONF" "$CONF_DIR/auth.json" <<'PY'
import json, os, sys
sys.path.insert(0, '/opt/routercraft/pi')
sys.dont_write_bytecode = True
import portal
cfg = json.load(open(sys.argv[1]))
h = cfg.get('setup_password_hash') or portal.hash_password(cfg['hotspot_password'])
fd = os.open(sys.argv[2], os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o640)
with os.fdopen(fd, 'w') as fh:
    json.dump({'hash': h}, fh)
PY
  chown root:routercraft "$CONF_DIR/auth.json"
fi

# Shapeoko 5 Pro (Carbide 3D USB serial, VID 16d0 PID 0fa7): stable name /dev/shapeoko.
# ModemManager would otherwise probe it like a modem and send it junk. Other machines show up
# as /dev/ttyACM0 or /dev/ttyUSB0 by themselves.
cat > /etc/udev/rules.d/60-shapeoko.rules <<'EOF'
SUBSYSTEM=="tty", ATTRS{idVendor}=="16d0", ATTRS{idProduct}=="0fa7", SYMLINK+="shapeoko", GROUP="dialout", MODE="0660", ENV{ID_MM_DEVICE_IGNORE}="1"
EOF
udevadm control --reload-rules 2>/dev/null && udevadm trigger --subsystem-match=tty 2>/dev/null || true

# Fallback hotspot. NetworkManager runs its own DHCP/DNS in "shared" mode; the extra
# dnsmasq line answers every name with the Pi so phones pop up the setup page.
mkdir -p /etc/NetworkManager/dnsmasq-shared.d
echo 'address=/#/10.42.0.1' > /etc/NetworkManager/dnsmasq-shared.d/routercraft-setup.conf
SSID="$(python3 -c "import json;print(json.load(open('$CONF'))['hotspot_ssid'])")"
PSK="$(python3 -c "import json;print(json.load(open('$CONF'))['hotspot_password'])")"
rfkill unblock wifi 2>/dev/null || true
nmcli connection delete id routercraft-setup >/dev/null 2>&1 || true
nmcli connection add type wifi ifname wlan0 con-name routercraft-setup ssid "$SSID" \
  connection.autoconnect no 802-11-wireless.mode ap 802-11-wireless.band bg \
  ipv4.method shared ipv4.addresses 10.42.0.1/24 ipv6.method disabled \
  wifi-sec.key-mgmt wpa-psk wifi-sec.proto rsn wifi-sec.pairwise ccmp wifi-sec.psk "$PSK" \
  || log "Could not create the hotspot profile (is NetworkManager running?)"

install -m 0644 "$APP_DIR"/pi/systemd/*.service /etc/systemd/system/
systemctl daemon-reload
systemctl enable routercraft-portal.service routercraft-server.service
systemctl restart routercraft-portal.service
if [ -f "$APP_DIR/routercraft-src.tar.gz" ]; then
  systemctl enable routercraft-build.service
  systemctl start --no-block routercraft-build.service
fi
if [ -x "$APP_DIR/bin/routercraft-server" ]; then
  # Not under a running job: the new one starts when it is done.
  (while python3 -B -c "import sys; sys.path.insert(0, '$APP_DIR/pi'); import portal; sys.exit(not portal.machine_busy())"; do
    log "The machine is running. RouterCraft starts again when the job is done."
    sleep 15
  done)
  systemctl restart --no-block routercraft-server.service
fi
log "Done. Setup page: http://$(hostname).local   RouterCraft: http://$(hostname).local:8095"
log "Setup hotspot, when no Wi-Fi is in range: $SSID"
# Shown to the person at the keyboard, kept out of the system log.
if [ -t 1 ]; then
  echo
  echo "Password for the hotspot, the setup page and RouterCraft (change it on the setup page):"
  echo "    $PSK"
else
  log "Its password is in $CONF"
fi
