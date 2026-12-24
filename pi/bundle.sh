#!/bin/bash
# Packs what a Raspberry Pi needs into routercraft-raspberry-pi-arm64.tar.gz:
#
#   bash pi/bundle.sh SERVER [FOLDER]
#
# SERVER is gantry-dev-server built for 64-bit ARM (cargo build --release -p gantry-dev-server). The
# screen has to be built already (npm run build in ui/). The file goes into FOLDER, or where you are.
set -euo pipefail
TOP="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
SERVER="${1:?Which server? Give the path of the built gantry-dev-server.}"
OUT="${2:-.}"
[ -f "$TOP/ui/dist/index.html" ] || { echo "Build the screen first: npm ci && npm run build in $TOP/ui" >&2; exit 1; }

# The processor it was built for stands in the file's first bytes.
case "$(od -An -tx1 -N4 "$SERVER" | tr -d ' ') $(od -An -tx1 -j18 -N2 "$SERVER" | tr -d ' ')" in
  "7f454c46 b700") CPU=arm64 ;;
  "7f454c46 3e00") CPU=amd64 ;;
  *) echo "$SERVER is not a Linux program for a 64-bit ARM or PC processor." >&2; exit 1 ;;
esac

TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT
D="$TMP/routercraft-raspberry-pi"
mkdir -p "$D/pi" "$D/bin"
cp -R "$TOP"/pi/{README.md,build.sh,install.sh,portal.py,systemd} "$D/pi/"
cp -R "$TOP/ui/dist" "$D/ui"
install -m 0755 "$SERVER" "$D/bin/routercraft-server"
cp "$TOP/LICENSE" "$TOP/THIRD-PARTY.md" "$D/"
# The texts of the licenses of everything built in (tools/licenses.py). A copy that goes to other
# people has to have them.
if [ -f "$TOP/THIRD-PARTY-LICENSES.txt" ]; then
  cp "$TOP/THIRD-PARTY-LICENSES.txt" "$D/"
else
  echo "Note: no THIRD-PARTY-LICENSES.txt. Make it with tools/licenses.py before you pass the file on." >&2
fi
mkdir -p "$OUT"
FILE="$OUT/routercraft-raspberry-pi-$CPU.tar.gz"
tar -C "$TMP" --owner=0 --group=0 --sort=name -czf "$FILE" routercraft-raspberry-pi
echo "$FILE"
