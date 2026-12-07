#!/usr/bin/env python3
"""Run only inside the prepared disposable VM, with one owner SSH login held open."""
import json
import os
from pathlib import Path
import signal
import socket
import subprocess
import time
import uuid


def require(ok, message):
    if not ok:
        raise RuntimeError(message)


require(os.geteuid() == 0 and socket.gethostname() == 'snow-d02-vm', 'disposable VM root required')
require(Path('/etc/snow-vm-fixture').read_text() == 'disposable Snow Client VM only\n', 'VM marker required')
require(subprocess.check_output(['systemd-detect-virt', '--vm'], text=True).strip() in {'kvm', 'qemu'}, 'VM required')
prefix = ['runuser', '-u', 'snow-test', '--', '/usr/local/bin/snow-client']
results = []


def cli(*args, input=None):
    return subprocess.run(prefix + list(args), input=input, capture_output=True, cwd='/home/snow-test', timeout=90)


def status():
    return json.loads(cli('status').stdout)['daemon']


def reply(*args):
    r = cli(*args)
    value = json.loads(r.stdout)
    return r.returncode, value


def wait_for(check, timeout=15):
    until = time.monotonic() + timeout
    while time.monotonic() < until:
        value = check()
        if value:
            return value
        time.sleep(0.1)
    raise RuntimeError('VM wait timed out')


def record(name, **values):
    row = {'case': name, **values}
    results.append(row)
    Path('/var/lib/snow-fixture/check-results.json').write_text(json.dumps(results, indent=2))
    print(json.dumps(row), flush=True)


def rows(path):
    try:
        return [json.loads(line) for line in path.read_text().splitlines() if line]
    except (FileNotFoundError, json.JSONDecodeError):
        return []


code, r = reply('connect')
require(code == 0 and r['status']['phase'] == 'ready', 'production connect must reach ready')
s = r['status']
ns = s['namespace']
profile_id = s['target']['id']
record('connect', phase=s['phase'], namespace=ns)
require(b'profile_in_use' in cli('profiles', 'remove', profile_id, '1').stderr, 'active profile deletion must report busy')
record('active_pin', refused=True)
initial_ns_identity = os.stat('/run/netns/' + ns)
resolver_before = os.stat('/etc/resolv.conf')
output = Path('/home/snow-test/.snow-vm/probe-' + str(uuid.uuid4()) + '.jsonl')
code, r = reply('launch', '--', '/usr/bin/python', '/usr/local/bin/snow-vm-probe', 'app', '10.0.2.15', str(output), '180')
require(code == 0 and r['launched_pid'], 'launch must report successful exec')
app_pid = r['launched_pid']
require(type(app_pid) is int and app_pid > 1, 'invalid application PID')
try:
    wait_for(lambda: any(row.get('tcp') and row.get('udp') for row in rows(output)))
    data = rows(output)
    identity = data[0]['identity']
    require(identity['Uid'].split() == ['2000'] * 4, 'owner uid must be dropped')
    require(identity['NoNewPrivs'] == '1', 'NoNewPrivileges required')
    for cap in ['CapInh', 'CapPrm', 'CapEff', 'CapAmb']:
        require(int(identity[cap], 16) == 0, 'active capabilities must be empty')
    require(set(identity['fds']) <= {'0', '1', '2'}, 'privileged FD inherited')
    require(all(v == '/dev/null' for v in identity['fds'].values()), 'stdio must be null')
    source = os.stat('/etc/netns/' + ns + '/resolv.conf')
    require(identity['resolver'] == {'device': source.st_dev, 'inode': source.st_ino}, 'launch must mount exact verified DNS inode')
    require(identity['netns'] != os.readlink('/proc/self/ns/net'), 'application still in host netns')
    require(identity['mntns'] != os.readlink('/proc/self/ns/mnt'), 'application still in host mount ns')
    require(identity['getaddrinfo_ok'], 'system resolver failed')
    resolver_after = os.stat('/etc/resolv.conf')
    require((resolver_before.st_dev, resolver_before.st_ino) == (resolver_after.st_dev, resolver_after.st_ino), 'original resolver mount changed')
    record('launch_identity', original_resolver_unchanged=True, **identity)
    require(next(row['dns'] for row in data if 'dns' in row), 'UDP DNS failed')
    require(next(row['ipv6'] for row in data if 'ipv6' in row) != 'connected', 'IPv6 unexpectedly connected')
    record('datapath', tcp=True, udp_echo=True, udp_dns=True, ipv6=next(row['ipv6'] for row in data if 'ipv6' in row))
    started = time.monotonic()
    code, r = reply('disconnect')
    acknowledged = time.monotonic()
    require(code == 0 and r['status']['phase'] == 'idle' and not r['status']['pinned'], 'stop must confirm isolation and release pins')
    os.kill(app_pid, 0)
    time.sleep(3)
    after = [row for row in rows(output) if row.get('mono', 0) > acknowledged and 'tcp' in row]
    require(after and not any(row['tcp'] or row['udp'] for row in after), 'traffic passed after acknowledged stop')
    record('stop', milliseconds=round((acknowledged-started)*1000), app_survived=True, post_stop_samples=len(after), no_new_tcp_udp=True)
    bad_uri = b'vless://11111111-2222-4333-8444-555555555555@127.0.0.1:18444?security=tls&sni=vless-fixture.test&type=tcp#VM-bad-synthetic'
    imported = json.loads(cli('profiles', 'import', input=bad_uri).stdout)
    require(reply('connect')[0] == 0, 'reconnect A failed')
    code, r = reply('connect', imported['id'], '1')
    require(code != 0 and r['status']['phase'] == 'ready' and r['status']['rolled_back'] is True and r['status']['target']['id'] == profile_id, 'switch must roll back to A')
    record('rollback', ready=True, restored_previous=True)
    subprocess.run(['systemctl', 'restart', 'snow-clientd.service'], check=True, timeout=30)
    require(status()['namespace'] == ns, 'namespace name changed across restart')
    current_ns = os.stat('/run/netns/' + ns)
    require((current_ns.st_dev, current_ns.st_ino) == (initial_ns_identity.st_dev, initial_ns_identity.st_ino), 'namespace inode changed across restart')
    os.kill(app_pid, 0)
    require(reply('connect')[0] == 0, 'reconnect after daemon restart failed')
    reconnected = time.monotonic()
    wait_for(lambda: any(row.get('tcp') and row.get('udp') and row['mono'] > reconnected for row in rows(output)))
    require(os.stat('/proc/' + str(app_pid) + '/ns/net').st_ino == current_ns.st_ino, 'app no longer in current namespace')
    record('daemon_restart', same_namespace=True, same_namespace_inode=True, app_survived=True, reconnected=True, fresh_tcp_udp=True)
    daemon_pid = int(subprocess.check_output(['systemctl', 'show', 'snow-clientd.service', '-p', 'MainPID', '--value']))
    require(daemon_pid > 1, 'invalid daemon PID')
    os.kill(daemon_pid, signal.SIGSTOP)
    try:
        raw = subprocess.check_output(['nsenter', '--net=/run/netns/' + ns, 'nft', '-j', 'list', 'set', 'inet', 'snow_client', 'ready'])
        tree = json.loads(raw)
        def expiry(value):
            if isinstance(value, dict):
                if 'expires' in value:
                    return value['expires']
                for child in value.values():
                    found = expiry(child)
                    if found is not None:
                        return found
            if isinstance(value, list):
                for child in value:
                    found = expiry(child)
                    if found is not None:
                        return found
        expires = expiry(tree)
        require(expires is not None, 'ready lease element missing')
        # nft JSON timeout/expiry fields are seconds, not milliseconds.
        frozen = time.monotonic()
        expected_expiry = frozen + 12
        wait_for(lambda: any(row.get('mono', 0) > expected_expiry + .5 and 'tcp' in row for row in rows(output)), 20)
        expired_samples = [row for row in rows(output) if row.get('mono', 0) > expected_expiry + .5 and 'tcp' in row]
        require(expired_samples and not any(row['tcp'] or row['udp'] for row in expired_samples), 'kernel lease did not close egress')
        require(subprocess.run(['systemctl', 'is-active', '--quiet', 'snow-client-engine@2000.service']).returncode == 0, 'lease test needs live engine')
        record('lease_without_controller', nft_remaining_seconds=expires, engine_alive=True, no_new_tcp_udp=True, expired_samples=len(expired_samples), last_success_after_freeze=round(max(row['mono'] for row in rows(output) if row.get('tcp') and row.get('udp'))-frozen, 3))
    finally:
        os.kill(daemon_pid, signal.SIGCONT)
    resumed = time.monotonic()
    wait_for(lambda: status()['phase'] == 'ready', 20)
    wait_for(lambda: any(row.get('tcp') and row.get('udp') and row['mono'] > resumed for row in rows(output)), 20)
    record('controller_resumed', ready=True, fresh_tcp_udp=True)
finally:
    cli('disconnect')
    try:
        os.kill(app_pid, signal.SIGTERM)
    except ProcessLookupError:
        pass
