#!/usr/bin/env python3
"""Loopback impairment proxy with verified TLS, or HTTP/WS on loopback only.

GET /__test__/stats reports counts and active faults. POST to /__test__/:
  faults?status=503&latency_ms=50&blackhole=1  (each optional, status 0/429/503)
  drop-ws   disconnect current WebSockets without blocking reconnection
  clear     resume stalled traffic and restore command-line settings
The blackhole stalls both directions (including existing sockets) until clear.
The legacy /__test__/blackout?seconds=30 resets all sessions then stalls new ones.

Limits apply to the sum of all connections in each direction. Counts include
HTTP/WebSocket framing, exclude TLS/TCP/IP overhead, and are not packet-loss
measurements. Never changes host routes or network interfaces.
"""
import argparse
import asyncio
import contextlib
import json
import math
import ssl
import time
from urllib.parse import urlsplit, parse_qs

class Proxy:
    def __init__(self, args):
        self.args = args
        origin = urlsplit(args.upstream)
        self.authority = origin.netloc
        self.tls = ssl.create_default_context() if origin.scheme == 'https' else None
        # Pin cleartext localhost so name resolution cannot redirect it off-host.
        self.host = '127.0.0.1' if not self.tls and origin.hostname == 'localhost' else origin.hostname
        self.port = origin.port or (443 if self.tls else 80)
        self.latency_ms = args.latency_ms
        self.status = 0
        self.resume_timer = None
        self.next_byte = [0., 0.]
        self.ready = asyncio.Event()
        self.ready.set()
        self.sessions = set()
        self.websockets = set()
        self.stats = dict(connections=0, upgrades=0, blocked_upgrades=0,
                          sent=0, received=0, lost_post_acks=0, resets=0)

    async def forward(self, reader, writer, direction, initial=b''):
        queue = asyncio.Queue(16)
        async def read():
            data = initial
            while True:
                if not data:
                    data = await reader.read(1024)
                if not data:
                    await queue.put(None)
                    return
                for offset in range(0, len(data), 1024):
                    chunk = data[offset:offset+1024]
                    now = time.monotonic()
                    finish = max(now, self.next_byte[direction]) + len(chunk) / self.args.rate
                    self.next_byte[direction] = finish
                    await queue.put((finish + self.latency_ms / 1000, chunk))
                data = b''
        async def write():
            while True:
                item = await queue.get()
                if item is None:
                    return
                at, data = item
                await asyncio.sleep(max(0, at - time.monotonic()))
                await self.ready.wait()
                writer.write(data)
                await writer.drain()
                self.stats['sent' if direction == 0 else 'received'] += len(data)
        tasks = [asyncio.create_task(read()), asyncio.create_task(write())]
        try:
            await asyncio.gather(*tasks)
        finally:
            for task in tasks:
                task.cancel()
            await asyncio.gather(*tasks, return_exceptions=True)

    async def reply(self, writer, body, status='200 OK'):
        body = json.dumps(body).encode()
        writer.write(f'HTTP/1.1 {status}\r\nContent-Length: {len(body)}\r\nConnection: close\r\nContent-Type: application/json\r\n\r\n'.encode()+body)
        await writer.drain()

    def stall(self, enabled):
        if self.resume_timer:
            self.resume_timer.cancel()
            self.resume_timer = None
        if enabled:
            self.ready.clear()
        else:
            self.ready.set()

    def drop(self, sessions):
        self.stats['resets'] += len(sessions)
        for task in sessions:
            task.cancel()

    async def control(self, writer, method, path):
        parsed = urlsplit(path)
        query = parse_qs(parsed.query, keep_blank_values=True)
        try:
            if parsed.path == '/__test__/blackout':
                seconds = float(query.get('seconds', ['30'])[0])
                if not math.isfinite(seconds) or seconds < 0:
                    raise ValueError
                self.stall(True)
                self.drop(self.sessions)
                self.resume_timer = asyncio.get_running_loop().call_later(seconds, self.ready.set)
            elif method == 'POST' and parsed.path == '/__test__/faults':
                if not query or query.keys() - {'status', 'latency_ms', 'blackhole'}:
                    raise ValueError
                status = int(query.get('status', [self.status])[0])
                latency = int(query.get('latency_ms', [self.latency_ms])[0])
                block = query.get('blackhole', [None])[0]
                if status not in (0, 429, 503) or not 0 <= latency <= 60000 or block not in (None, '0', '1'):
                    raise ValueError
                self.status, self.latency_ms = status, latency
                if block is not None:
                    self.stall(block == '1')
            elif method == 'POST' and parsed.path == '/__test__/clear':
                self.stall(False)
                self.status, self.latency_ms = 0, self.args.latency_ms
            elif method == 'POST' and parsed.path == '/__test__/drop-ws':
                self.drop(self.websockets)
            elif parsed.path != '/__test__/stats':
                return await self.reply(writer, {'error': 'unknown control'}, '404 Not Found')
        except ValueError:
            return await self.reply(writer, {'error': 'invalid fault'}, '400 Bad Request')
        await self.reply(writer, dict(self.stats, status=self.status, latency_ms=self.latency_ms,
                                      blackhole=not self.ready.is_set()))

    async def handle(self, reader, writer):
        upstream_writer = None
        current = asyncio.current_task()
        tasks = []
        try:
            header = await asyncio.wait_for(reader.readuntil(b'\r\n\r\n'), 30)
            lines = header.decode('latin1').split('\r\n')
            method, path, _ = lines[0].split(' ', 2)
            if path.startswith('/__test__/'):
                await self.control(writer, method, path)
                return
            self.stats['connections'] += 1
            upgrade = any(line.lower().startswith('upgrade:') and line.split(':', 1)[1].strip().lower() == 'websocket'
                          for line in lines)
            if upgrade:
                self.stats['upgrades'] += 1
                if self.args.block_ws:
                    self.stats['blocked_upgrades'] += 1
                    await self.reply(writer, {'error': 'test proxy blocks upgrades'}, '403 Forbidden')
                    return
                self.websockets.add(current)
            elif self.status:
                status = '503 Service Unavailable' if self.status == 503 else '429 Too Many Requests'
                await self.reply(writer, {'error': 'injected by test proxy'}, status)
                return
            self.sessions.add(current)
            await self.ready.wait()
            upstream_reader, upstream_writer = await asyncio.open_connection(
                self.host, self.port, ssl=self.tls, server_hostname=self.host if self.tls else None)
            rewritten = []
            for line in lines:
                if line.lower().startswith('host:'):
                    line = 'Host: ' + self.authority
                elif not upgrade and line.lower().startswith('connection:'):
                    continue
                if line:
                    rewritten.append(line)
            if not upgrade:
                rewritten.append('Connection: close')
            initial = ('\r\n'.join(rewritten)+'\r\n\r\n').encode('latin1')
            tasks.append(asyncio.create_task(self.forward(reader, upstream_writer, 0, initial)))
            response = await upstream_reader.readuntil(b'\r\n\r\n')
            # This is a one-request HTTP tunnel. Some dev servers still advertise
            # keep-alive despite Connection: close, letting pooled clients bypass
            # per-request controls by sending the next request down this tunnel.
            if not upgrade:
                headers = [line for line in response.split(b'\r\n')
                           if line and not line.lower().startswith((b'connection:', b'keep-alive:'))]
                response = b'\r\n'.join(headers) + b'\r\nConnection: close\r\n\r\n'
            if (self.args.lose_post_ack and not self.stats['lost_post_acks']
                and method == 'POST' and '/rows?' in path and response.startswith(b'HTTP/1.1 200')):
                self.stats['lost_post_acks'] += 1
                return
            tasks.append(asyncio.create_task(self.forward(upstream_reader, writer, 1, response)))
            await asyncio.wait(tasks, return_when=asyncio.FIRST_COMPLETED)
        except (OSError, ValueError, asyncio.IncompleteReadError, asyncio.LimitOverrunError, asyncio.TimeoutError):
            pass
        finally:
            self.sessions.discard(current)
            self.websockets.discard(current)
            for task in tasks:
                task.cancel()
            await asyncio.gather(*tasks, return_exceptions=True)
            for stream in [writer, upstream_writer]:
                if stream:
                    stream.close()
                    with contextlib.suppress(Exception):
                        await stream.wait_closed()

async def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--upstream', required=True)
    parser.add_argument('--port', type=int, default=0)
    parser.add_argument('--rate', type=int, default=2048, help='bytes/s per direction, shared by all connections')
    parser.add_argument('--latency-ms', type=int, default=600, help='added one-way delay per chunk (pipelined)')
    parser.add_argument('--block-ws', action='store_true')
    parser.add_argument('--lose-post-ack', action='store_true')
    args = parser.parse_args()
    origin = urlsplit(args.upstream)
    if (not origin.hostname or origin.username is not None or origin.path not in ('', '/')
            or origin.query or origin.fragment or origin.port == 0):
        parser.error('upstream must be an origin')
    if origin.scheme != 'https' and not (
            origin.scheme == 'http' and origin.hostname in ('127.0.0.1', 'localhost', '::1')):
        parser.error('upstream must use HTTPS except on loopback')
    if args.rate <= 0 or args.latency_ms < 0:
        parser.error('rate must be positive and latency nonnegative')
    proxy = Proxy(args)
    server = await asyncio.start_server(proxy.handle, '127.0.0.1', args.port)
    print(json.dumps({'listen': f'http://127.0.0.1:{server.sockets[0].getsockname()[1]}', 'upstream': args.upstream, 'rate': args.rate, 'latency_ms': args.latency_ms}), flush=True)
    async with server:
        await server.serve_forever()

if __name__ == '__main__':
    asyncio.run(main())
