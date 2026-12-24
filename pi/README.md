# RouterCraft on a Raspberry Pi

A Raspberry Pi that stays at the machine and holds its USB cable. It serves RouterCraft to any browser on your
network, to the desktop program and to a phone, and a job goes on when the laptop goes to sleep.

> **Experimental.** This part has had little testing on a real Pi. Stay at the machine, and please report
> what you find.

## What you need

- A Raspberry Pi 4 or 5 with its power supply, and an SD card
- Raspberry Pi OS Lite, 64-bit (Bookworm or newer)

## Set it up

1. Write **Raspberry Pi OS Lite (64-bit)** to the card with
   [Raspberry Pi Imager](https://www.raspberrypi.com/software/). In its settings give the Pi the name
   `routercraft`, a user with a password and your Wi-Fi, and switch SSH on.
2. Start the Pi with the card, and log in from another computer: `ssh YOUR-USER@routercraft.local`.
3. Copy the address of `routercraft-raspberry-pi-arm64.tar.gz` from the project's Releases page, and on the Pi:

   ```
   curl -LO THE-ADDRESS
   tar xzf routercraft-raspberry-pi-arm64.tar.gz
   sudo bash routercraft-raspberry-pi/pi/install.sh
   ```

   At the end it shows a password. Write it down: it opens RouterCraft, the setup page and the hotspot.
4. Plug the machine into the Pi, open `http://routercraft.local:8095` in a browser and log in. **Set up your
   machine** asks the rest.

## What runs on it

- **RouterCraft** on port 8095.
- **The phone page** on port 8096. Pair a phone with the code that RouterCraft shows under the phone icon.
- **A setup page** on port 80, `http://routercraft.local`: Wi-Fi networks, the password, restart. The browser
  asks for a login. Any user name works, with the password from above.
- **A hotspot, `RouterCraftSetup`,** when no known Wi-Fi has been in range for about a minute. Join it with a
  phone and the setup page opens, or go to `http://10.42.0.1`. The setup page has no login there, because
  the hotspot already asked for the password.

Changing the password on the setup page logs everybody out of RouterCraft. The hotspot keeps its own.

Nothing of this is encrypted. Keep the Pi on a network you trust, and don't open its ports to the
internet.

## From the desktop program

Under **Connect ▾** pick **Use a RouterCraft server on the network…** and type `routercraft.local`. **Use this PC's
USB instead** goes back. Open files with **Open file**: dropping them on the window only works with the
computer's own USB.

## Updating

Download the new file and run the same commands again. Settings, jobs and passwords stay. If a job is
running, the new version starts when it is done.

## Building it yourself

On a computer with a 64-bit ARM processor, or on the Pi itself, with the tools from
[CONTRIBUTING.md](../CONTRIBUTING.md#building):

```
(cd ui && npm ci && npm run build)
cargo build --release -p gantry-dev-server
bash pi/bundle.sh target/release/gantry-dev-server
```

That makes the same `routercraft-raspberry-pi-arm64.tar.gz` as on the Releases page.

Instead of a built server, `install.sh` also takes a `routercraft-src.tar.gz` with the source beside the `pi`
folder. The Pi then installs Rust and builds the server itself, which needs the internet and takes about
ten minutes on a Pi 5. The setup page shows how far it is.
