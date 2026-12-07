#!/usr/bin/env python3
"""Disposable VM only. Installs synthetic fixtures; never run on the host."""
import json
import os
from pathlib import Path
import socket
import subprocess


def run(*args, **kwargs):
    return subprocess.run(args, check=True, **kwargs)


if os.geteuid() != 0 or socket.gethostname() != 'snow-d02-vm':
    raise SystemExit('Disposable VM root required')
if Path('/etc/snow-vm-fixture').read_text() != 'disposable Snow Client VM only\n' or subprocess.check_output(['systemd-detect-virt', '--vm'], text=True).strip() not in {'kvm', 'qemu'}:
    raise SystemExit('Disposable VM marker/virtualization required')
run('pacman', '-Syu', '--noconfirm', '--needed', 'sing-box', 'nftables', 'iproute2', 'curl', 'python', 'bind', 'ca-certificates-utils', 'openssl')
fixture = Path('/var/lib/snow-fixture')
fixture.mkdir(mode=0o700, exist_ok=True)
os.chdir(fixture)
run('openssl', 'req', '-x509', '-newkey', 'rsa:2048', '-nodes', '-days', '2', '-keyout', 'ca.key', '-out', 'ca.pem', '-subj', '/CN=Snow disposable VM CA', '-addext', 'basicConstraints=critical,CA:TRUE', '-addext', 'keyUsage=critical,keyCertSign,cRLSign', stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
run('openssl', 'req', '-new', '-newkey', 'rsa:2048', '-nodes', '-keyout', 'server.key', '-out', 'server.csr', '-subj', '/CN=vless-fixture.test', stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
Path('server.ext').write_text('basicConstraints=critical,CA:FALSE\nkeyUsage=critical,digitalSignature,keyEncipherment\nextendedKeyUsage=serverAuth\nsubjectAltName=DNS:vless-fixture.test\n')
run('openssl', 'x509', '-req', '-days', '2', '-in', 'server.csr', '-CA', 'ca.pem', '-CAkey', 'ca.key', '-CAcreateserial', '-extfile', 'server.ext', '-out', 'server.pem', stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
run('install', '-m', '0644', 'ca.pem', '/etc/ca-certificates/trust-source/anchors/snow-fixture.pem')
run('update-ca-trust')
config = {'log': {'disabled': True}, 'inbounds': [{'type': 'vless', 'listen': '127.0.0.1', 'listen_port': 18443, 'users': [{'uuid': '11111111-2222-4333-8444-555555555555'}], 'tls': {'enabled': True, 'certificate_path': str(fixture/'server.pem'), 'key_path': str(fixture/'server.key')}}], 'outbounds': [{'type': 'direct', 'tag': 'direct'}], 'route': {'final': 'direct'}}
config['inbounds'].append({'type': 'hysteria2', 'listen': '127.0.0.1', 'listen_port': 18445, 'users': [{'name': 'synthetic', 'password': 'SYNTHETIC_HY2_VM_PASSWORD'}], 'tls': config['inbounds'][0]['tls']})
Path('server.json').write_text(json.dumps(config))
for path in fixture.iterdir():
    path.chmod(0o600)
run('/usr/bin/sing-box', 'check', '-c', str(fixture/'server.json'))
Path('/etc/systemd/system/snow-fixture.service').write_text('[Unit]\nDescription=Synthetic VM VLESS TLS fixture\n[Service]\nExecStart=/usr/bin/sing-box run -c /var/lib/snow-fixture/server.json\nStandardOutput=null\nStandardError=null\n')
run('systemctl', 'daemon-reload')
run('systemctl', 'start', 'snow-fixture.service')
print('BOOTSTRAP_OK', flush=True)
