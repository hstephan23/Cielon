"""Exercise the CLI and both sides of the proxy over real loopback sockets."""
import base64
import hashlib
import http.client
import json
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
import select
import socket
import subprocess
import sys
import threading
import time
import unittest
from urllib.parse import urlsplit

PROXY = str(Path(__file__).resolve().parents[1] / 'transport-proxy.py')
KEY = 'dGhlIHNhbXBsZSBub25jZQ=='
ACCEPT = base64.b64encode(hashlib.sha1((KEY + '258EAFA5-E914-47DA-95CA-C5AB0DC85B11').encode()).digest()).decode()


class Echo(BaseHTTPRequestHandler):
    protocol_version = 'HTTP/1.1'

    def log_message(self, *args):
        pass

    def do_GET(self):
        if self.headers.get('Upgrade') == 'websocket':
            self.send_response(101)
            self.send_header('Upgrade', 'websocket')
            self.send_header('Connection', 'Upgrade')
            self.send_header('Sec-WebSocket-Accept', ACCEPT)
            self.end_headers()
            # Only short, masked, unfragmented text frames are needed here.
            while True:
                header = self.rfile.read(2)
                if len(header) != 2:
                    return
                length = header[1] & 127
                mask = self.rfile.read(4)
                payload = self.rfile.read(length)
                self.wfile.write(bytes([0x81, length]) + bytes(b ^ mask[i % 4] for i, b in enumerate(payload)))
        else:
            self.echo(self.path.encode())

    def do_POST(self):
        self.echo(self.rfile.read(int(self.headers['Content-Length'])))

    def echo(self, data):
        self.send_response(200)
        self.send_header('Content-Length', str(len(data)))
        if self.path == '/keep-alive':
            self.send_header('Connection', 'keep-alive')
        self.send_header('X-Upstream-Host', self.headers['Host'])
        self.end_headers()
        self.wfile.write(data)


class TransportProxy(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.server = ThreadingHTTPServer(('127.0.0.1', 0), Echo)
        threading.Thread(target=cls.server.serve_forever, daemon=True).start()
        cls.addClassCleanup(cls.server.server_close)
        cls.addClassCleanup(cls.server.shutdown)

    def start(self, host='127.0.0.1', *extra):
        origin = f'http://{host}:{self.server.server_port}'
        child = subprocess.Popen([sys.executable, PROXY, '--upstream', origin, '--rate', '10000000',
                                  '--latency-ms', '0', *extra], stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        self.addCleanup(self.stop, child)
        self.assertTrue(select.select([child.stdout], [], [], 5)[0], 'proxy startup timeout')
        line = child.stdout.readline()
        if not line:
            self.fail(child.stderr.read().decode())
        self.port = urlsplit(json.loads(line)['listen']).port

    def stop(self, child):
        child.terminate()
        try:
            _, errors = child.communicate(timeout=3)
        except subprocess.TimeoutExpired:
            child.kill()
            _, errors = child.communicate()
            self.fail('proxy did not exit')
        self.assertEqual(errors, b'')

    def request(self, path, body=None):
        conn = http.client.HTTPConnection('127.0.0.1', self.port, timeout=3)
        try:
            conn.request('POST' if body is not None else 'GET', path, body)
            response = conn.getresponse()
            return response.status, response.read(), response.getheader('X-Upstream-Host')
        finally:
            conn.close()

    def control(self, action):
        status, data, _ = self.request('/__test__/' + action, b'')
        self.assertEqual(status, 200)
        return json.loads(data)

    def websocket(self):
        sock = socket.create_connection(('127.0.0.1', self.port), timeout=3)
        self.addCleanup(sock.close)
        sock.sendall(('GET /ws HTTP/1.1\r\nHost: localhost\r\nConnection: Upgrade\r\n'
                      f'Upgrade: websocket\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: {KEY}\r\n\r\n').encode())
        response = http.client.HTTPResponse(sock)
        response.begin()
        self.assertEqual(response.status, 101)
        self.assertEqual(response.getheader('Sec-WebSocket-Accept'), ACCEPT)
        response.close()
        return sock

    @staticmethod
    def send_ping(sock):
        mask = b'abcd'
        sock.sendall(b'\x81\x84' + mask + bytes(a ^ b for a, b in zip(mask, b'ping')))

    def expect_echo(self, sock):
        data = b''
        while len(data) < 6:
            chunk = sock.recv(6 - len(data))
            self.assertTrue(chunk)
            data += chunk
        self.assertEqual(data, b'\x81\x04ping')

    def test_rejects_remote_cleartext(self):
        for origin in ('http://example.com', 'http://localhost.example.com', 'http://127.0.0.1@example.com'):
            result = subprocess.run([sys.executable, PROXY, '--upstream', origin], capture_output=True, timeout=5)
            self.assertEqual(result.returncode, 2, origin)

    def test_loopback_origins(self):
        for host in ('127.0.0.1', 'localhost', '[::1]'):
            self.start(host)
            self.assertEqual(self.request('/__test__/stats')[0], 200)

    def test_http_round_trip(self):
        self.start()
        self.assertEqual(self.request('/hello?q=1'), (200, b'/hello?q=1', f'127.0.0.1:{self.server.server_port}'))
        payload = bytes(range(256)) * 50
        self.assertEqual(self.request('/echo', payload)[:2], (200, payload))

    def test_pooled_client_cannot_skip_control_api(self):
        self.start()
        conn = http.client.HTTPConnection('127.0.0.1', self.port, timeout=3)
        self.addCleanup(conn.close)
        conn.request('GET', '/keep-alive')
        response = conn.getresponse()
        self.assertEqual(response.read(), b'/keep-alive')
        self.assertTrue(response.will_close)
        conn.request('POST', '/__test__/faults?status=503')
        self.assertEqual(json.loads(conn.getresponse().read())['status'], 503)
        self.assertEqual(self.request('/echo')[0], 503)

    def test_lose_post_ack_only_once(self):
        self.start('127.0.0.1', '--lose-post-ack')
        with self.assertRaises(http.client.RemoteDisconnected):
            self.request('/chat2/chat/rows?batchId=1', b'row')
        self.assertEqual(self.request('/chat2/chat/rows?batchId=1', b'row')[:2], (200, b'row'))
        self.assertEqual(self.control('stats')['lost_post_acks'], 1)

    def test_http_faults_and_clear(self):
        self.start('localhost')
        for status in (429, 503):
            self.control(f'faults?status={status}')
            self.assertEqual(self.request('/hello')[0], status)
            self.assertEqual(self.request('/echo', b'body')[0], status)
        self.assertEqual(self.request('/__test__/faults?status=200', b'')[0], 400)
        self.assertEqual(self.request('/hello')[0], 503)
        self.control('clear')
        self.assertEqual(self.request('/hello')[:2], (200, b'/hello'))

    def test_latency(self):
        self.start()
        self.control('faults?latency_ms=100')
        start = time.monotonic()
        self.assertEqual(self.request('/echo')[0], 200)
        self.assertGreaterEqual(time.monotonic() - start, 0.19)
        self.assertEqual(self.control('clear')['latency_ms'], 0)

    def test_websocket_blackhole_drop_and_reconnect(self):
        self.start()
        sock = self.websocket()
        self.send_ping(sock)
        self.expect_echo(sock)
        self.control('faults?blackhole=1')
        self.send_ping(sock)
        self.assertFalse(select.select([sock], [], [], 0.2)[0])
        self.control('clear')
        self.expect_echo(sock)
        self.assertEqual(self.control('drop-ws')['resets'], 1)
        self.assertEqual(sock.recv(1), b'')
        other = self.websocket()
        self.send_ping(other)
        self.expect_echo(other)

    def test_blackout_resets_existing_sessions(self):
        self.start()
        sock = self.websocket()
        self.assertTrue(self.control('blackout?seconds=10')['blackhole'])
        self.assertEqual(sock.recv(1), b'')
        self.assertFalse(self.control('clear')['blackhole'])
        self.assertEqual(self.request('/hello')[0], 200)


if __name__ == '__main__':
    unittest.main()
