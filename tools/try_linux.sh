#!/bin/bash
# Installs RouterCraft's Debian package on this computer, opens it on a pretend screen, and looks whether the
# window shows something. The pack for the Raspberry Pi is unpacked, and has to give its pages. GitHub does
# that in an empty Debian for every change (.github/workflows/installers.yml), which finds a package that
# RouterCraft needs and doesn't ask for.
#
#   sudo bash tools/try_linux.sh PACKAGE.deb [RASPBERRY-PI-PACK.tar.gz]
set -euo pipefail
NAME=RouterCraft
PROGRAM="${NAME,,}"
TMP="$(mktemp -d)"
trap 'kill $(jobs -p) 2> /dev/null || true; rm -rf "$TMP"' EXIT
export DEBIAN_FRONTEND=noninteractive DISPLAY=:97 HOME="$TMP/home"
mkdir -p "$HOME" pictures

fail() {
  echo "$1" >&2
  exit 1
}

try_package() {
  apt-get update -qq
  apt-get install -qq -y "$1" > /dev/null
  echo "Installed: $(dpkg-query -W "$(dpkg-deb -f "$1" Package)")"
  local said colors=0
  said="$("$PROGRAM" --update-now || true)"
  echo "The updater says: $said"
  # GitHub may be tired of questions from this address. That is an answer too.
  [[ "$said" =~ "newest version"|"is out"|"no release"|"is busy" ]] || fail "It can't ask GitHub."

  # Only for this check.
  apt-get install -qq -y --no-install-recommends imagemagick xdotool xvfb > /dev/null
  Xvfb "$DISPLAY" -screen 0 1600x1000x24 2> /dev/null &
  sleep 2
  "$PROGRAM" &
  timeout 60 xdotool search --sync --onlyvisible --name "^$NAME\$" > /dev/null || fail "No window comes."
  # An empty window has a handful of colors, one without letters hundreds, and the finished one thousands.
  for ((i = 0; i < 30 && colors < 1500; i++)); do
    sleep 1
    import -window root pictures/linux.png
    colors="$(identify -format %k pictures/linux.png)"
  done
  echo "The window is open and has $colors colors."
  ((colors >= 1500)) || fail "It stays empty."
  kill -0 $! || fail "It closed by itself."
}

try_raspberry_pi() {
  local pack="$TMP/routercraft-raspberry-pi"
  command -v curl > /dev/null || { apt-get update -qq && apt-get install -qq -y curl > /dev/null; }
  tar -xzf "$1" -C "$TMP"
  # As the service in pi/systemd starts it, but without a password.
  "$pack/bin/$PROGRAM-server" --port 8095 --data "$TMP/data" --ui "$pack/ui" --pendant &
  for port in 8095 8096; do
    curl --silent --show-error --fail --retry 10 --retry-connrefused --retry-delay 1 "http://127.0.0.1:$port/" | grep -o '<title>.*</title>'
  done
  echo "The Raspberry Pi server gives its page, and the phone's."
}

# The package first: it has to bring the curl that it needs by itself.
for file in "$@"; do
  if [[ "$file" == *.deb ]]; then try_package "$(realpath "$file")"; fi
done
for file in "$@"; do
  if [[ "$file" == *.tar.gz ]]; then try_raspberry_pi "$(realpath "$file")"; fi
done
