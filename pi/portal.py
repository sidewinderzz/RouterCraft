#!/usr/bin/env python3
"""
Setup page and Wi-Fi fallback hotspot for the RouterCraft machine server (Raspberry Pi).

Python standard library plus NetworkManager (nmcli), both on Raspberry Pi OS Lite, so
it works on the very first boot with no network at all.

  - Port 80: Wi-Fi networks, RouterCraft server status and links, restart/rebuild buttons.
  - When the Pi has had no network for a while it starts its own hotspot so a phone
    can join and pick a new network. While nobody uses the hotspot it drops it every
    few minutes to retry the saved networks, so the Pi recovers by itself.

Who may open the page: anyone on the setup hotspot (they needed its password). From
any other network the browser asks for a login: any user name, and the setup
password (or, until one is set, the hotspot password). Five wrong passwords from one
address lock it out for 30 seconds, and each further round doubles that.

The page is plain http, like the RouterCraft server: keep both on a network you trust.
"""
import base64
import glob
import hashlib
import hmac
import html
import ipaddress
import json
import os
import secrets
import subprocess
import threading
import time
import urllib.request
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import parse_qs, urlparse

CONFIG_PATH = os.environ.get('GANTRY_PI_CONFIG', '/etc/routercraft/config.json')
APP_DIR = os.environ.get('GANTRY_APP_DIR', '/opt/routercraft')
STATE_DIR = '/var/lib/routercraft-setup'
PORT = int(os.environ.get('PORTAL_PORT', '80'))
HOTSPOT_CON = 'routercraft-setup'
HOTSPOT_IP = '10.42.0.1'
WIFI_IF = os.environ.get('PORTAL_WIFI_IF', 'wlan0')
GANTRY_PORT = 8095
PENDANT_PORT = 8096

OFFLINE_BEFORE_HOTSPOT = 45     # seconds with no connection before the hotspot starts
HOTSPOT_RETRY_EVERY = 300       # while the hotspot is idle, retry saved Wi-Fi this often
HOTSPOT_RETRY_WINDOW = 40       # how long a retry waits for a saved network
BUSY_GRACE = 600                # someone used the page this recently: leave the hotspot up
HASH_ROUNDS = 600_000

config_lock = threading.Lock()
login_lock = threading.Lock()   # one password check at a time, whoever asks
fails = {}                      # address: [wrong passwords, time of the last one, locked until]
state = {'hotspot': False, 'last_page_hit': 0.0, 'message': '', 'joining': False}


# --------------------------------------------------------------------- helpers
def run(cmd, timeout=60):
    """Run a command. Returns (exit code, stdout, stderr); never raises."""
    try:
        r = subprocess.run(cmd, capture_output=True, text=True, timeout=timeout)
        return r.returncode, r.stdout.strip(), r.stderr.strip()
    except Exception as e:  # missing binary, timeout
        return 1, '', str(e)


def load_config():
    try:
        with open(CONFIG_PATH, 'r', encoding='utf-8') as fh:
            data = json.load(fh)
            return data if isinstance(data, dict) else {}
    except (OSError, ValueError):
        return {}


def save_config(changes):
    with config_lock:
        cfg = load_config()
        cfg.update(changes)
        tmp = CONFIG_PATH + '.tmp'
        fd = os.open(tmp, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
        with os.fdopen(fd, 'w', encoding='utf-8') as fh:
            json.dump(cfg, fh, indent=2)
            fh.write('\n')
        os.replace(tmp, CONFIG_PATH)
        return cfg


AUTH_PATH = os.environ.get('GANTRY_AUTH', '/etc/routercraft/auth.json')


def write_auth(hash_text):
    """The RouterCraft server's login password (same hash format). Readable by the routercraft user only."""
    tmp = AUTH_PATH + '.tmp'
    fd = os.open(tmp, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o640)
    with os.fdopen(fd, 'w', encoding='utf-8') as fh:
        json.dump({'hash': hash_text}, fh)
    try:
        import shutil
        shutil.chown(tmp, 'root', 'routercraft')
    except Exception:
        pass
    os.replace(tmp, AUTH_PATH)


def hash_password(password, rounds=HASH_ROUNDS):
    """Salted PBKDF2, stored as 'rounds$salt$hash', so the password itself is never on disk.
    The RouterCraft server reads the same format (crates/gantry-dev-server/src/auth.rs)."""
    salt = secrets.token_bytes(16)
    digest = hashlib.pbkdf2_hmac('sha256', password.encode('utf-8'), salt, rounds)
    return f'{rounds}${salt.hex()}${digest.hex()}'


def check_password(cfg, supplied):
    stored = str(cfg.get('setup_password_hash') or '')
    if stored:
        try:
            # Older setup pages left the rounds out: 60 000.
            rounds, salt, digest = (['60000'] + stored.split('$'))[-3:]
            salt, digest = bytes.fromhex(salt), bytes.fromhex(digest)
            got = hashlib.pbkdf2_hmac('sha256', supplied.encode('utf-8'), salt, int(rounds))
        except (ValueError, OverflowError):
            return False
        return len(digest) >= 16 and hmac.compare_digest(got, digest)
    # No setup password chosen yet: the hotspot password opens the page.
    hp = str(cfg.get('hotspot_password') or '')
    return bool(hp) and hmac.compare_digest(supplied.encode(), hp.encode())


def login(address, supplied):
    """'' when the password is right, otherwise what to tell the person."""
    with login_lock:
        now = time.monotonic()
        for a in [a for a, f in fails.items() if now - f[1] > 3600]:
            del fails[a]
        f = fails.get(address)
        if f and f[2] > now:
            return f'Too many wrong passwords. Wait {int(f[2] - now) + 1} seconds and try again.'
        if check_password(load_config(), supplied):
            fails.pop(address, None)
            return ''
        f = fails.setdefault(address, [0, now, 0.0])
        f[0], f[1] = f[0] + 1, now
        if f[0] % 5 == 0:
            f[2] = now + (30 << min(f[0] // 5 - 1, 6))  # 30 s, 1 min, 2 min ... 32 min
        return 'Wrong password.'


def host_ok(host):
    """Is this a name only this network can answer for? A web page can point a name of its own
    at the Pi after it has loaded; it can't do that with an address or a .local name."""
    host = host.strip().lower().rstrip('.')
    try:
        ipaddress.ip_address(host.strip('[]'))
        return True
    except ValueError:
        return bool(host) and ('.' not in host or host.endswith(
            ('.local', '.lan', '.home', '.home.arpa', '.internal', '.localdomain')))


def nm_split(line):
    """Split one line of `nmcli -t` output on unescaped colons."""
    out, cur, esc_next = [], '', False
    for ch in line:
        if esc_next:
            cur += ch
            esc_next = False
        elif ch == '\\':
            esc_next = True
        elif ch == ':':
            out.append(cur)
            cur = ''
        else:
            cur += ch
    out.append(cur)
    return out


# --------------------------------------------------------------------- network
def saved_networks():
    _, out, _ = run(['nmcli', '-t', '-f', 'NAME,TYPE,AUTOCONNECT-PRIORITY,ACTIVE', 'connection', 'show'])
    nets = []
    for line in out.splitlines():
        p = nm_split(line)
        if len(p) >= 4 and p[1] == '802-11-wireless' and p[0] != HOTSPOT_CON:
            try:
                prio = int(p[2])
            except ValueError:
                prio = 0
            nets.append({'name': p[0], 'priority': prio, 'active': p[3] == 'yes'})
    nets.sort(key=lambda n: (-n['priority'], n['name'].lower()))
    return nets


def all_connections():
    _, out, _ = run(['nmcli', '-t', '-f', 'NAME', 'connection', 'show'])
    return {nm_split(line)[0] for line in out.splitlines() if line}


def visible_networks():
    _, out, _ = run(['nmcli', '-t', '-f', 'SSID,SIGNAL,SECURITY', 'device', 'wifi', 'list',
                     'ifname', WIFI_IF, '--rescan', 'auto'], timeout=30)
    best = {}
    own = load_config().get('hotspot_ssid')
    for line in out.splitlines():
        p = nm_split(line)
        if len(p) < 3 or not p[0] or p[0] == own:
            continue
        try:
            sig = int(p[1])
        except ValueError:
            sig = 0
        if p[0] not in best or sig > best[p[0]]['signal']:
            best[p[0]] = {'ssid': p[0], 'signal': sig, 'open': p[2] in ('', '--')}
    return sorted(best.values(), key=lambda n: -n['signal'])


def device_states():
    _, out, _ = run(['nmcli', '-t', '-f', 'DEVICE,TYPE,STATE,CONNECTION', 'device', 'status'])
    devs = {}
    for line in out.splitlines():
        p = nm_split(line)
        if len(p) >= 4:
            devs[p[0]] = (p[1], p[2], p[3])
    return devs


def is_online():
    for _n, (kind, st, con) in device_states().items():
        if kind in ('wifi', 'ethernet') and st == 'connected' and con != HOTSPOT_CON:
            return True
    return False


def hotspot_active():
    return device_states().get(WIFI_IF, ('', '', ''))[2] == HOTSPOT_CON


def hotspot_clients():
    _, out, _ = run(['iw', 'dev', WIFI_IF, 'station', 'dump'])
    return out.count('Station ')


def ip_addresses():
    _, out, _ = run(['hostname', '-I'])
    return [a for a in out.split() if ':' not in a]


def hotspot_up():
    code, _, err = run(['nmcli', 'connection', 'up', HOTSPOT_CON], timeout=45)
    state['hotspot'] = code == 0
    print('Setup hotspot started' if code == 0 else f'Could not start the setup hotspot: {err}', flush=True)
    return code == 0


def hotspot_down():
    run(['nmcli', 'connection', 'down', HOTSPOT_CON], timeout=30)
    state['hotspot'] = False


def add_network(ssid, password, hidden=False):
    ssid = ssid.strip()
    if not ssid or len(ssid.encode()) > 32:
        return 'The network name must be 1 to 32 characters.'
    if password and not (8 <= len(password) <= 63):
        return 'A Wi-Fi password must be 8 to 63 characters (leave it empty for an open network).'
    # The network's name is also the name of its profile: replace an older one for the same
    # network, but never the Pi's hotspot or its wired connection.
    if any(n['name'] == ssid for n in saved_networks()):
        run(['nmcli', 'connection', 'delete', 'id', ssid])
    elif ssid in all_connections():
        return f'The Pi already uses the name {ssid} for something else, so it can\'t save a network called that.'
    cmd = ['nmcli', 'connection', 'add', 'type', 'wifi', 'ifname', WIFI_IF, 'con-name', ssid,
           'ssid', ssid, 'connection.autoconnect', 'yes']
    if hidden:
        cmd += ['802-11-wireless.hidden', 'yes']
    if password:
        cmd += ['wifi-sec.key-mgmt', 'wpa-psk', 'wifi-sec.psk', password]
    code, _, err = run(cmd)
    return '' if code == 0 else f'Could not save the network: {err}'


def join_in_background(ssid):
    def worker():
        state['joining'] = True
        try:
            time.sleep(3)  # let the browser receive the page first
            if hotspot_active():
                hotspot_down()
            code, _, err = run(['nmcli', 'connection', 'up', 'id', ssid], timeout=60)
            state['message'] = f'Connected to {ssid}.' if code == 0 else f'Could not connect to {ssid}: {err or "no answer"}'
            print(state['message'], flush=True)
            if code != 0 and not is_online():
                hotspot_up()
        finally:
            state['joining'] = False
    threading.Thread(target=worker, daemon=True).start()


def network_watchdog():
    offline_since = None
    last_retry = time.time()
    time.sleep(20)  # give NetworkManager time to connect after boot
    while True:
        try:
            if state['joining']:
                pass
            elif hotspot_active():
                state['hotspot'] = True
                idle = hotspot_clients() == 0 and time.time() - state['last_page_hit'] > BUSY_GRACE
                has_eth = any(k == 'ethernet' and s == 'connected' for k, s, _ in device_states().values())
                if idle and saved_networks() and time.time() - last_retry > HOTSPOT_RETRY_EVERY:
                    print('Hotspot idle: retrying saved Wi-Fi networks', flush=True)
                    hotspot_down()
                    run(['nmcli', 'device', 'wifi', 'rescan', 'ifname', WIFI_IF], timeout=20)
                    deadline = time.time() + HOTSPOT_RETRY_WINDOW
                    while time.time() < deadline and not is_online():
                        time.sleep(4)
                    last_retry = time.time()
                    if not is_online():
                        hotspot_up()
                elif has_eth and idle and time.time() - last_retry > HOTSPOT_RETRY_EVERY:
                    hotspot_down()  # wired in and nobody is on the hotspot: not needed
                    last_retry = time.time()
            else:
                state['hotspot'] = False
                if is_online():
                    offline_since = None
                else:
                    offline_since = offline_since or time.time()
                    if time.time() - offline_since > OFFLINE_BEFORE_HOTSPOT:
                        hotspot_up()
                        offline_since = None
                        last_retry = time.time()
        except Exception as e:
            print(f'watchdog error: {e}', flush=True)
        time.sleep(10)


# --------------------------------------------------------------------- routercraft
def service_state(name):
    _, out, _ = run(['systemctl', 'is-active', name], timeout=10)
    return out or 'unknown'


def read_note(name, default='nothing yet'):
    try:
        with open(os.path.join(STATE_DIR, name), 'r', encoding='utf-8') as fh:
            return fh.read().strip()[:300] or default
    except OSError:
        return default


def machine_port():
    if os.path.exists('/dev/shapeoko'):
        return os.path.realpath('/dev/shapeoko')
    return next(iter(sorted(glob.glob('/dev/ttyACM*')) + sorted(glob.glob('/dev/ttyUSB*'))), '')


def machine_busy():
    """Is a job running, or the machine moving? No answer (RouterCraft is off or stuck) counts as no."""
    try:
        with urllib.request.urlopen(f'http://127.0.0.1:{GANTRY_PORT}/status', timeout=3) as r:
            return json.load(r).get('busy') is True
    except (OSError, ValueError, AttributeError):
        return False


# --------------------------------------------------------------------- page
CSS = """
:root{color-scheme:light dark;--bg:#f4f4f2;--card:#fff;--fg:#1a1a1a;--mut:#666;--line:#ddd;--acc:#0b6bcb;--bad:#b3261e;--ok:#1b7f3b}
@media (prefers-color-scheme:dark){:root{--bg:#141414;--card:#1f1f1f;--fg:#eee;--mut:#aaa;--line:#333;--acc:#6db3ff;--bad:#ff8a80;--ok:#7bd88f}}
*{box-sizing:border-box}body{margin:0;background:var(--bg);color:var(--fg);font:16px/1.45 system-ui,-apple-system,Segoe UI,Roboto,sans-serif}
main{max-width:640px;margin:0 auto;padding:16px}h1{font-size:22px;margin:8px 0 4px}h2{font-size:17px;margin:0 0 10px}
.card{background:var(--card);border:1px solid var(--line);border-radius:12px;padding:16px;margin:14px 0}
.mut{color:var(--mut);font-size:14px}.ok{color:var(--ok)}.bad{color:var(--bad)}
label{display:block;font-size:14px;color:var(--mut);margin:10px 0 4px}
input[type=text],input[type=password],select{width:100%;padding:11px;border:1px solid var(--line);border-radius:8px;background:transparent;color:inherit;font-size:16px}
button,a.btn{display:inline-block;padding:11px 16px;border:0;border-radius:8px;background:var(--acc);color:#fff;font-size:16px;font-weight:600;margin-top:12px;cursor:pointer;text-decoration:none}
button.plain{background:transparent;color:var(--acc);border:1px solid var(--line)}button.danger{background:transparent;color:var(--bad);border:1px solid var(--line)}
button.small{padding:6px 10px;font-size:14px;margin:0}
.row{display:flex;justify-content:space-between;align-items:center;gap:10px;padding:8px 0;border-top:1px solid var(--line)}
.row:first-of-type{border-top:0}.row form{margin:0}select{margin-bottom:8px}
a.second{background:transparent;color:var(--acc);border:1px solid var(--line)}.msg{border-left:4px solid var(--acc);padding:10px 12px;background:var(--card);border-radius:6px;margin:12px 0}
code{font-family:ui-monospace,Consolas,monospace;font-size:14px;word-break:break-all}.btns{display:flex;flex-wrap:wrap;gap:10px}
"""


JS = """
document.addEventListener('change', e => { if (e.target.id === 'seen') document.getElementById('ssid').value = e.target.value; });
document.addEventListener('submit', e => { const q = e.target.dataset.ask; if (q && !confirm(q)) e.preventDefault(); });
"""
HEADERS = {
    'Content-Security-Policy':
        "default-src 'none'; style-src 'unsafe-inline'; form-action 'self'; frame-ancestors 'none'; base-uri 'none'; "
        f"script-src 'sha256-{base64.b64encode(hashlib.sha256(JS.encode()).digest()).decode()}'",
    'X-Content-Type-Options': 'nosniff',
    'X-Frame-Options': 'DENY',
    'Referrer-Policy': 'same-origin',  # not no-referrer: that takes the Origin off our own forms
    'Cache-Control': 'no-store',
}


def esc(s):
    return html.escape(str(s), quote=True)


def page(body, title='RouterCraft setup'):
    return (f'<!doctype html><html lang="en"><head><meta charset="utf-8">'
            f'<meta name="viewport" content="width=device-width,initial-scale=1">'
            f'<title>{esc(title)}</title><style>{CSS}</style></head>'
            f'<body><main>{body}</main><script>{JS}</script></body></html>')


def render_home(flash='', host_header=''):
    devs = device_states()
    online = is_online()
    hot = hotspot_active()
    saved = saved_networks()
    seen = visible_networks()
    ips = ip_addresses()
    name = os.uname().nodename
    # Link to RouterCraft by whatever name the phone used to reach this page.
    host = host_header if host_header and host_header != HOTSPOT_IP else f'{name}.local'
    if hot and not online:
        host = HOTSPOT_IP

    parts = [f'<h1>{esc(name)}</h1><div class="mut">RouterCraft machine server</div>']
    if hot:
        parts.append('<div class="msg">Setup hotspot is on. Add your Wi-Fi below and the Pi will join it. '
                     f'Afterwards open <code>http://{esc(name)}.local</code> on that network.</div>')
    if flash:
        parts.append(f'<div class="msg">{esc(flash)}</div>')

    srv = service_state('routercraft-server')
    # A Pi that came with a ready-built server has nothing to build.
    builds = os.path.exists(os.path.join(APP_DIR, 'routercraft-src.tar.gz'))
    build = f'<div class="row"><span>Build</span><span class="mut">{esc(read_note("build-status.txt"))}</span></div>' if builds else ''
    port = machine_port()
    conn = [f'{esc(c)} ({esc(d)})' for d, (k, s, c) in devs.items()
            if k in ('wifi', 'ethernet') and s == 'connected' and c != HOTSPOT_CON]
    parts.append('<div class="card"><h2>Status</h2>'
                 f'<div class="row"><span>Network</span><span class="{"ok" if online else "bad"}">{", ".join(conn) or "not connected"}</span></div>'
                 f'<div class="row"><span>Address</span><span>{esc(", ".join(ips) or "none")}</span></div>'
                 f'<div class="row"><span>RouterCraft server</span><span class="{"ok" if srv == "active" else "bad"}">{esc(srv)}</span></div>'
                 f'<div class="row"><span>Machine USB</span><span class="{"ok" if port else "mut"}">{esc(port or "not plugged in")}</span></div>'
                 f'{build}</div>')

    if srv == 'active':
        parts.append('<div class="card"><h2>Open RouterCraft</h2>'
                     f'<p class="mut">Full RouterCraft in the browser (log in with this page&#39;s password). Pick <code>{esc(port or "/dev/ttyACM0")}</code> at 115200 and Connect.</p>'
                     f'<a class="btn" href="http://{esc(host)}:{GANTRY_PORT}/">Open RouterCraft</a> '
                     f'<a class="btn second" href="http://{esc(host)}:{PENDANT_PORT}/">Phone pendant</a>'
                     '<p class="mut">The pendant asks for a 6-digit pairing code. RouterCraft shows it when you press the phone icon in its top bar.</p></div>')

    w = ['<div class="card"><h2>Wi-Fi networks</h2>']
    if saved:
        for n in saved:
            w.append(f'<div class="row"><span>{esc(n["name"])}{" <span class=ok>connected</span>" if n["active"] else ""}</span>'
                     f'<form method="post" action="/wifi/delete">'
                     f'<input type="hidden" name="name" value="{esc(n["name"])}">'
                     f'<button class="small danger">Forget</button></form></div>')
    else:
        w.append('<div class="mut">No saved networks yet.</div>')
    w.append('<form method="post" action="/wifi/add"><label for="ssid">Add a network</label>')
    if seen:
        w.append('<select id="seen">'
                 '<option value="">Networks in range...</option>')
        for n in seen[:25]:
            w.append(f'<option value="{esc(n["ssid"])}">{esc(n["ssid"])} ({n["signal"]}%{", open" if n["open"] else ""})</option>')
        w.append('</select>')
    w.append('<input type="text" id="ssid" name="ssid" placeholder="Network name" autocapitalize="none" autocomplete="off" required>'
             '<label for="pw">Password</label>'
             '<input type="password" id="pw" name="password" placeholder="Leave empty for an open network" autocomplete="off">'
             '<label><input type="checkbox" name="hidden" value="1"> Hidden network</label>'
             '<label><input type="checkbox" name="join" value="1" checked> Connect to it now</label>'
             '<button>Save network</button></form>'
             '<p class="mut">Save as many as you like (home, shop, phone hotspot). The Pi joins whichever it finds. '
             'With none in range it starts the setup hotspot again.</p></div>')
    parts.append(''.join(w))

    cfg = load_config()
    parts.append('<div class="card"><h2>Password</h2>'
                 '<p class="mut">Opens this page from your normal network (any user name) and logs in to RouterCraft '
                 '(browser, phone or the Windows app). '
                 f'{"A password is set." if cfg.get("setup_password_hash") else "None set yet: the hotspot password works until you set one."}</p>'
                 '<form method="post" action="/password"><label for="np">New password (8 or more characters)</label>'
                 '<input type="password" id="np" name="password" minlength="8" autocomplete="new-password" required>'
                 '<label for="np2">Type it again</label>'
                 '<input type="password" id="np2" name="again" minlength="8" autocomplete="new-password" required>'
                 '<button>Save password</button></form></div>')

    parts.append('<div class="card"><h2>Actions</h2><div class="btns">'
                 '<form method="post" action="/action/restart"><button class="plain">Restart RouterCraft</button></form>'
                 + ('<form method="post" action="/action/rebuild"><button class="plain">Rebuild RouterCraft</button></form>' if builds else '') +
                 '<form method="post" action="/action/reboot" data-ask="Restart the Pi?"><button class="danger">Restart the Pi</button></form>'
                 '</div></div>')
    return page(''.join(parts))


# --------------------------------------------------------------------- http
class Handler(BaseHTTPRequestHandler):
    server_version = 'RouterCraftSetup/1'
    sys_version = ''
    timeout = 30  # a request that never finishes doesn't keep its place

    def log_message(self, fmt, *args):
        pass

    def from_hotspot(self):
        """On the hotspot itself, not merely on some other network that uses the same addresses."""
        return (state['hotspot'] and self.client_address[0].startswith('10.42.0.')
                and self.connection.getsockname()[0] == HOTSPOT_IP)

    def on_the_pi(self):
        return self.client_address[0] in ('127.0.0.1', '::1')

    def authorized(self):
        """Answers the request itself when the person may not go on."""
        if self.from_hotspot() or self.on_the_pi():
            return True
        header = self.headers.get('Authorization', '')
        if header.startswith('Basic '):
            try:
                supplied = base64.b64decode(header[6:]).decode('utf-8', 'replace').split(':', 1)[1]
            except (ValueError, IndexError):
                supplied = ''
            problem = login(self.client_address[0], supplied)
            if not problem:
                return True
            if problem.startswith('Too many'):
                self.send_html(page(f'<h1>Locked</h1><p>{esc(problem)}</p>'), 429)
                return False
        self.send_response(401)
        self.send_header('WWW-Authenticate', 'Basic realm="RouterCraft setup", charset="UTF-8"')
        self.send_header('Content-Length', '0')
        self.end_headers()
        return False

    def send_html(self, text, code=200):
        data = text.encode('utf-8')
        self.send_response(code)
        self.send_header('Content-Type', 'text/html; charset=utf-8')
        self.send_header('Content-Length', str(len(data)))
        for k, v in HEADERS.items():
            self.send_header(k, v)
        self.end_headers()
        self.wfile.write(data)

    def redirect(self, where, flash=''):
        if flash:
            state['message'] = flash
        self.send_response(303)
        self.send_header('Location', where)
        self.send_header('Content-Length', '0')
        self.end_headers()

    def host(self):
        """The name in the Host header, without its port."""
        h = self.headers.get('Host') or ''
        return h if h.endswith(']') else h.rsplit(':', 1)[0] if ':' in h else h

    def do_GET(self):
        path = urlparse(self.path).path
        host = self.host()
        # On the hotspot every name resolves to the Pi, so a phone's captive-network
        # check lands here: send it to the setup page.
        if self.from_hotspot() and host not in (HOTSPOT_IP, ''):
            return self.redirect(f'http://{HOTSPOT_IP}/')
        if not self.authorized():
            return
        if path != '/':
            return self.redirect('/')
        state['last_page_hit'] = time.time()
        flash, state['message'] = state['message'], ''
        self.send_html(render_home(flash, host))

    def do_POST(self):
        if not self.authorized():
            return
        # Only from this page itself, not from some other page open in the same browser.
        origin = self.headers.get('Origin')
        if (origin and urlparse(origin).netloc != (self.headers.get('Host') or '')) or not host_ok(self.host()):
            return self.send_html(page('<h1>Refused</h1><p>That did not come from the setup page.</p>'), 403)
        try:
            length = int(self.headers.get('Content-Length') or 0)
        except ValueError:
            length = -1
        if not 0 <= length <= 65536:
            return self.send_html(page('<h1>Refused</h1><p>That request makes no sense.</p>'), 400)
        state['last_page_hit'] = time.time()
        form = {k: v[0] for k, v in parse_qs(self.rfile.read(length).decode('utf-8', 'replace'),
                                             keep_blank_values=True).items()}
        path = urlparse(self.path).path

        if path == '/wifi/add':
            ssid = form.get('ssid', '').strip()
            err = add_network(ssid, form.get('password', ''), hidden=form.get('hidden') == '1')
            if err:
                return self.redirect('/', err)
            if form.get('join') == '1':
                join_in_background(ssid)
                name = os.uname().nodename
                note = f'Saved {ssid}. Connecting now. '
                if hotspot_active():
                    note += (f'The setup hotspot switches off in a few seconds. Join {ssid} on your phone and open '
                             f'http://{name}.local . If the Pi cannot join, the hotspot comes back in about a minute.')
                return self.send_html(page(f'<h1>Connecting</h1><div class="msg">{esc(note)}</div>'))
            return self.redirect('/', f'Saved {ssid}.')

        if path == '/wifi/delete':
            name = form.get('name', '')
            if name and name != HOTSPOT_CON and any(n['name'] == name for n in saved_networks()):
                run(['nmcli', 'connection', 'delete', 'id', name])
                return self.redirect('/', f'Forgot {name}.')
            return self.redirect('/')

        if path == '/password':
            new = form.get('password', '')
            if new != form.get('again', ''):
                return self.redirect('/', 'The two passwords did not match. Nothing was changed.')
            if len(new) < 8:
                return self.redirect('/', 'The setup password must be at least 8 characters.')
            h = hash_password(new)
            save_config({'setup_password_hash': h})
            write_auth(h)
            return self.redirect('/', 'Password saved. It opens this page (any user name) and logs in to RouterCraft. '
                                      'Screens logged in with the old password have to log in again.')

        if path.startswith('/action/') and machine_busy():
            return self.redirect('/', 'The machine is running. Stop it in RouterCraft first, or wait until the job is done. Nothing was changed.')
        if path == '/action/restart':
            run(['systemctl', 'restart', 'routercraft-server'], timeout=30)
            return self.redirect('/', 'RouterCraft restarted.')
        if path == '/action/rebuild':
            try:
                os.remove(os.path.join(STATE_DIR, 'built-hash'))
            except OSError:
                pass
            run(['systemctl', 'start', '--no-block', 'routercraft-build.service'], timeout=15)
            return self.redirect('/', 'Rebuild started. It takes about 10 minutes; reload to see progress. '
                                      'If a job is running by then, the new RouterCraft starts when it is done.')
        if path == '/action/reboot':
            self.send_html(page('<h1>Restarting</h1><p>The Pi is restarting. Give it about a minute.</p>'))
            threading.Thread(target=lambda: (time.sleep(2), run(['systemctl', 'reboot'])), daemon=True).start()
            return
        self.redirect('/')


def main():
    state['hotspot'] = hotspot_active()
    threading.Thread(target=network_watchdog, daemon=True).start()
    server = ThreadingHTTPServer(('0.0.0.0', PORT), Handler)
    server.daemon_threads = True
    print(f'Setup page on port {PORT}', flush=True)
    server.serve_forever()


if __name__ == '__main__':
    main()
