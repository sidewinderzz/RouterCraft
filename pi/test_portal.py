#!/usr/bin/env python3
"""Tests for the setup page: python3 -m unittest discover pi

They run on any computer: nmcli, systemctl and the rest are stood in for."""
import base64
import http.client
import json
import os
import sys
import tempfile
import threading
import unittest
from unittest import mock

sys.dont_write_bytecode = True
folder = tempfile.TemporaryDirectory()
os.environ['GANTRY_PI_CONFIG'] = os.path.join(folder.name, 'config.json')
os.environ['GANTRY_AUTH'] = os.path.join(folder.name, 'auth.json')
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import portal  # noqa: E402

CONNECTIONS = ('Shop:802-11-wireless:0:yes\n'
               'routercraft-setup:802-11-wireless:0:no\n'
               'Wired connection 1:802-3-ethernet:0:yes')


class Page(unittest.TestCase):
    def setUp(self):
        self.ran = []
        self.at = None  # who asks: None is the Pi itself

        def run(cmd, timeout=60):
            self.ran.append(cmd)
            if cmd[0] == 'nmcli' and cmd[-2:] == ['connection', 'show']:
                names = 'NAME' in cmd
                return 0, '\n'.join(c.split(':')[0] for c in CONNECTIONS.split('\n')) if names else CONNECTIONS, ''
            return 0, '', ''

        for p in (mock.patch.object(portal, 'run', run),
                  mock.patch.object(portal, 'join_in_background', lambda ssid: None),
                  mock.patch.object(portal, 'machine_busy', lambda: self.busy),
                  mock.patch.object(portal.Handler, 'on_the_pi', lambda h: self.at is None)):
            p.start()
            self.addCleanup(p.stop)
        self.busy = False
        portal.fails.clear()
        portal.state.update(hotspot=False, message='')
        self.config({'hotspot_password': 'k3wd-9xpa-m2ht', 'setup_password_hash': portal.hash_password('shop-pass-1', 1000)})
        self.server = portal.ThreadingHTTPServer(('127.0.0.1', 0), portal.Handler)
        threading.Thread(target=self.server.serve_forever, args=(0.02,), daemon=True).start()
        self.addCleanup(self.server.server_close)
        self.addCleanup(self.server.shutdown)

    def config(self, cfg):
        with open(portal.CONFIG_PATH, 'w', encoding='utf-8') as fh:
            json.dump(cfg, fh)

    def ask(self, method, path, body=None, password=None, **headers):
        c = http.client.HTTPConnection('127.0.0.1', self.server.server_port, timeout=10)
        h = {k.replace('_', '-'): v for k, v in headers.items()}
        if password is not None:
            h['Authorization'] = 'Basic ' + base64.b64encode(f'me:{password}'.encode()).decode()
        c.request(method, path, body, h)
        r = c.getresponse()
        text = r.read().decode()
        c.close()
        return r, text

    def test_login_and_lockout(self):
        self.at = 'the network'
        self.assertEqual(self.ask('GET', '/')[0].status, 401)
        self.assertEqual(self.ask('GET', '/', password='shop-pass-1')[0].status, 200)
        for _ in range(5):
            self.assertEqual(self.ask('GET', '/', password='nope')[0].status, 401)
        r, text = self.ask('GET', '/', password='shop-pass-1')
        self.assertEqual(r.status, 429)
        self.assertIn('Too many', text)
        self.assertEqual(portal.login('192.168.1.9', 'shop-pass-1'), '', 'someone else guessing must not lock the owner out')

    def test_hotspot_password_works_until_one_is_set(self):
        self.config({'hotspot_password': 'k3wd-9xpa-m2ht'})
        self.assertEqual(portal.login('a', 'k3wd-9xpa-m2ht'), '')
        self.assertNotEqual(portal.login('a', ''), '')
        self.config({})
        self.assertNotEqual(portal.login('a', ''), '', 'no password at all lets nobody in')

    def test_old_password_format_still_opens(self):
        import hashlib
        salt = bytes(16)
        old = salt.hex() + '$' + hashlib.pbkdf2_hmac('sha256', b'routercraft-test', salt, 60000).hex()
        self.assertTrue(portal.check_password({'setup_password_hash': old}, 'routercraft-test'))
        self.assertFalse(portal.check_password({'setup_password_hash': old}, 'routercraft-tesT'))
        for bad in ('x', '$', '$$', '1$$', 'x$00$00'):
            self.assertFalse(portal.check_password({'setup_password_hash': bad}, ''), bad)

    def test_only_the_hotspot_itself_needs_no_login(self):
        class H(portal.Handler):
            def __init__(self, client, local):
                self.client_address = (client, 1)
                self.connection = mock.Mock(getsockname=lambda: (local, 80))
        portal.state['hotspot'] = True
        self.assertTrue(H('10.42.0.7', '10.42.0.1').from_hotspot())
        self.assertFalse(H('10.42.0.7', '192.168.1.5').from_hotspot())
        self.assertFalse(H('192.168.1.7', '192.168.1.5').from_hotspot())
        portal.state['hotspot'] = False
        self.assertFalse(H('10.42.0.7', '10.42.0.1').from_hotspot())

    def test_other_pages_cannot_press_the_buttons(self):
        body = 'name=Shop'
        for headers in ({'Origin': 'http://evil.example'}, {'Origin': 'null'},
                        {'Origin': 'http://evil.example', 'Host': 'evil.example'}):
            r, _ = self.ask('POST', '/wifi/delete', body, **headers)
            self.assertEqual(r.status, 403, headers)
        self.assertFalse([c for c in self.ran if 'delete' in c])
        host = f'routercraft.local:{self.server.server_port}'
        r, _ = self.ask('POST', '/wifi/delete', body, Origin=f'http://{host}', Host=host)
        self.assertEqual(r.status, 303)
        self.assertIn(['nmcli', 'connection', 'delete', 'id', 'Shop'], self.ran)

    def test_nonsense_length(self):
        for n in ('x', '-5', '99999999'):
            self.assertEqual(self.ask('POST', '/password', b'', Content_Length=n)[0].status, 400, n)

    def test_adding_a_network_leaves_the_others_alone(self):
        self.assertEqual(portal.add_network('Shop', 'longenough'), '')
        self.assertIn(['nmcli', 'connection', 'delete', 'id', 'Shop'], self.ran)
        self.ran.clear()
        for name in ('routercraft-setup', 'Wired connection 1'):
            self.assertIn('already uses the name', portal.add_network(name, 'longenough'))
        self.assertFalse([c for c in self.ran if 'delete' in c or 'add' in c])

    def test_nothing_restarts_under_a_running_job(self):
        self.busy = True
        for a in ('restart', 'rebuild', 'reboot'):
            self.assertEqual(self.ask('POST', f'/action/{a}')[0].status, 303)
            self.assertIn('The machine is running', portal.state['message'])
        self.assertFalse([c for c in self.ran if c[0] == 'systemctl'])
        self.busy = False
        self.ask('POST', '/action/restart')
        self.assertIn(['systemctl', 'restart', 'routercraft-server'], self.ran)

    def test_page_headers_and_names(self):
        with mock.patch.object(portal, 'saved_networks', lambda: [{'name': '<b>"x', 'priority': 0, 'active': False}]):
            r, text = self.ask('GET', '/')
        self.assertIn('&lt;b&gt;&quot;x', text)
        self.assertNotIn('<b>"x', text)
        self.assertIn("frame-ancestors 'none'", r.headers['Content-Security-Policy'])
        # The policy only lets in the page's own script, so nothing may sit in the tags.
        self.assertNotRegex(text, r'<[^>]* on[a-z]+=')
        self.assertNotRegex(text, r'<[^>]* style=')

    def test_a_new_password_reaches_the_server_too(self):
        with mock.patch.object(portal, 'HASH_ROUNDS', 1000):
            self.ask('POST', '/password', 'password=another-one&again=another-one')
        with open(portal.AUTH_PATH, encoding='utf-8') as fh:
            stored = json.load(fh)['hash']
        self.assertEqual(stored, portal.load_config()['setup_password_hash'])
        self.assertEqual(portal.login('a', 'another-one'), '')
        self.assertEqual(os.stat(portal.AUTH_PATH).st_mode & 0o007, 0, 'nobody else may read it')


if __name__ == '__main__':
    unittest.main()
