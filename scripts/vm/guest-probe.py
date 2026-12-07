#!/usr/bin/env python3
"""Synthetic TCP/UDP and process identity probes inside the disposable VM."""
import http.server
import json
import os
from pathlib import Path
import socket
import socketserver
import struct
import sys
import threading
import time

if socket.gethostname() != 'snow-d02-vm' or not Path('/etc/snow-vm-fixture').is_file():
    raise SystemExit('Disposable VM required')

if sys.argv[1] == 'server':
    class HTTP(http.server.BaseHTTPRequestHandler):
        def do_GET(self):
            body = ('snow-http:' + self.path).encode()
            self.send_response(200)
            self.send_header('Content-Length', str(len(body)))
            self.end_headers()
            self.wfile.write(body)
        def log_message(self, *args):
            pass
    class UDP(socketserver.BaseRequestHandler):
        def handle(self):
            data, sock = self.request
            sock.sendto(b'snow-udp:' + data, self.client_address)
    tcp = http.server.ThreadingHTTPServer(('0.0.0.0', 18080), HTTP)
    udp = socketserver.ThreadingUDPServer(('0.0.0.0', 18081), UDP)
    threading.Thread(target=tcp.serve_forever, daemon=True).start()
    udp.serve_forever()
else:
    if os.geteuid() != 2000:
        raise SystemExit('Fixture owner UID required')
    target, output, seconds = sys.argv[2], Path(sys.argv[3]), float(sys.argv[4])
    status = Path('/proc/self/status').read_text().splitlines()
    identity = {key: next(line.split(':', 1)[1].strip() for line in status if line.startswith(key + ':')) for key in ['Uid', 'Gid', 'Groups', 'CapInh', 'CapPrm', 'CapEff', 'CapBnd', 'CapAmb', 'NoNewPrivs']}
    fds = {}
    for fd in Path('/proc/self/fd').iterdir():
        try:
            fds[fd.name] = os.readlink(fd)
        except FileNotFoundError:
            pass
    resolver = os.stat('/etc/resolv.conf')
    identity['resolver'] = {'device': resolver.st_dev, 'inode': resolver.st_ino}
    try:
        identity['getaddrinfo_ok'] = bool(socket.getaddrinfo('example.com', 443))
    except OSError:
        identity['getaddrinfo_ok'] = False
    identity.update({'netns': os.readlink('/proc/self/ns/net'), 'mntns': os.readlink('/proc/self/ns/mnt'), 'fds': fds})
    def tcp():
        with socket.create_connection((target, 18080), timeout=1) as s:
            s.sendall(b'GET /synthetic HTTP/1.0\r\nHost: fixture\r\n\r\n')
            body = b''
            while part := s.recv(4096):
                body += part
            return body.endswith(b'snow-http:/synthetic')
    def udp():
        with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as s:
            s.settimeout(1)
            s.sendto(b'synthetic', (target, 18081))
            return s.recv(1024) == b'snow-udp:synthetic'
    def dns():
        ident = os.urandom(2)
        query = ident + struct.pack('!HHHHH', 0x0100, 1, 0, 0, 0) + b'\x07example\x03com\x00\x00\x01\x00\x01'
        with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as s:
            s.settimeout(2)
            s.sendto(query, ('9.9.9.9', 53))
            reply = s.recv(4096)
            return reply[:2] == ident and bool(reply[2] & 0x80) and reply[3] & 0x0f == 0
    output.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
    with output.open('w', buffering=1) as f:
        output.chmod(0o600)
        f.write(json.dumps({'identity': identity, 'mono': time.monotonic()}) + '\n')
        try:
            with socket.socket(socket.AF_INET6, socket.SOCK_STREAM) as s:
                s.settimeout(1)
                s.connect(('2606:4700:4700::1111', 443))
                ipv6 = 'connected'
        except OSError as e:
            ipv6 = 'errno:' + str(e.errno)
        f.write(json.dumps({'ipv6': ipv6, 'mono': time.monotonic()}) + '\n')
        until = time.monotonic() + seconds
        first = True
        while time.monotonic() < until:
            row = {'mono': time.monotonic()}
            for name, action in [('tcp', tcp), ('udp', udp)] + ([('dns', dns)] if first else []):
                try:
                    row[name] = action()
                except OSError:
                    row[name] = False
            row['end'] = time.monotonic()
            f.write(json.dumps(row) + '\n')
            first = False
            time.sleep(0.25)
