#!/usr/bin/env python3
"""Bounded security/ownership checks inside the dedicated VM only."""
import grp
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


require(os.geteuid() == 0 and socket.gethostname() == 'snow-d02-vm', 'VM root required')
require(Path('/etc/snow-vm-fixture').read_text() == 'disposable Snow Client VM only\n', 'VM marker required')
require(subprocess.check_output(['systemd-detect-virt', '--vm'], text=True).strip() in {'kvm', 'qemu'}, 'VM required')
prefix = ['runuser', '-u', 'snow-test', '--', 'snow-client']


def cli(*args):
    return subprocess.run(prefix + list(args), capture_output=True, cwd='/home/snow-test', timeout=90)


def wait(check):
    until = time.monotonic() + 12
    while time.monotonic() < until:
        if check():
            return
        time.sleep(.1)
    raise RuntimeError('security fixture timed out')


def record(case, **values):
    print(json.dumps({'case': case, **values}), flush=True)


require(cli('disconnect').returncode == 0, 'initial stop failed')
s = json.loads(cli('status').stdout)['daemon']
ns = s['namespace']
folder = Path('/etc/netns') / ns
folder.mkdir(mode=0o700, exist_ok=True)
trap = folder/'os-release'
trap.write_text('SNOW_SYNTHETIC_VM_TRAP=1\n')
trap.chmod(0o644)
pid = int(subprocess.check_output(['systemctl', 'show', 'snow-clientd.service', '-p', 'MainPID', '--value']))
require(pid > 1, 'invalid controller PID')
trace_path = Path('/var/lib/snow-fixture/ns-command.trace')
trace = subprocess.Popen(['strace', '-f', '-e', 'trace=mount,open_tree,move_mount', '-p', str(pid), '-o', str(trace_path)], stderr=subprocess.DEVNULL)
try:
    time.sleep(.2)
    connected = cli('connect')
    require(connected.returncode == 0, 'production connection failed')
finally:
    trace.send_signal(signal.SIGINT)
    trace.wait(timeout=4)
text = trace_path.read_text()
require('open_tree(' in text and 'move_mount(' in text, 'trace did not capture DNS mount')
require('/os-release' not in text, 'implicit /etc/netns bind returned')
record('namespace_mounts', no_implicit_os_release_bind=True, detached_dns_mount_seen=True)
engine_pid = int(subprocess.check_output(['systemctl', 'show', 'snow-client-engine@2000.service', '-p', 'MainPID', '--value']))
require(engine_pid > 1, 'invalid engine PID')
engine = dict(line.split(':', 1) for line in Path(f'/proc/{engine_pid}/status').read_text().splitlines() if ':' in line)
require(engine['Uid'].split()[0] != '0' and engine['Uid'].split()[0] != '2000', 'engine identity reused')
require(int(engine['CapEff'].strip(), 16) == 0x1000 and int(engine['CapBnd'].strip(), 16) == 0x1000, 'engine caps changed')
record('engine_identity', separate_uid=True, effective_and_bounding_net_admin_only=True)
refused = subprocess.run(['runuser', '-u', 'nobody', '--', 'python', '-c', "import socket; s=socket.socket(socket.AF_UNIX); s.connect('/run/snow-client/control.sock')"], capture_output=True)
require(refused.returncode != 0 and b'PermissionError' in refused.stderr, 'other UID connected to private socket')
root_launch = subprocess.run(['snow-client', 'launch', '--', '/usr/bin/true'], capture_output=True)
require(root_launch.returncode != 0 and b'permission_denied' in root_launch.stderr, 'root launch accepted')
record('authorization', other_uid_refused=True, root_launch_refused=True)
subprocess.run(['groupadd', 'snow-vm-extra'], check=True)
gid = grp.getgrnam('snow-vm-extra').gr_gid
try:
    subprocess.run(['usermod', '-aG', 'snow-vm-extra', 'snow-test'], check=True)
    def groups_probe():
        path = Path('/home/snow-test/.snow-vm/groups-' + str(uuid.uuid4()) + '.json')
        code = f'import os,json;open({str(path)!r},"w").write(json.dumps(os.getgroups()))'
        require(cli('launch', '--', '/usr/bin/python', '-c', code).returncode == 0, 'groups launch failed')
        wait(lambda: path.exists() and bool(path.read_text()))
        return json.loads(path.read_text())
    require(gid in groups_probe(), 'new group not reflected')
    subprocess.run(['gpasswd', '-d', 'snow-test', 'snow-vm-extra'], check=True, stdout=subprocess.DEVNULL)
    require(gid not in groups_probe(), 'revoked group retained')
    record('supplementary_groups', refreshed_without_daemon_restart=True)
finally:
    subprocess.run(['gpasswd', '-d', 'snow-test', 'snow-vm-extra'], capture_output=True)
    subprocess.run(['groupdel', 'snow-vm-extra'], check=True)
trace_file = Path('/home/snow-test/.snow-vm/nss-' + str(uuid.uuid4()) + '.trace')
require(cli('launch', '--', '/usr/bin/strace', '-e', 'trace=connect', '-o', str(trace_file), '/usr/bin/python', '-c', 'import socket;socket.getaddrinfo("example.com",443)').returncode == 0, 'NSS launch failed')
wait(lambda: trace_file.exists() and 'exited' in trace_file.read_text())
record('nss_boundary', host_resolved_unix_socket_seen='/run/systemd/resolve/io.systemd.Resolve' in trace_file.read_text())
require(cli('disconnect').returncode == 0, 'stop before conflict failed')
subprocess.run(['ip', 'tuntap', 'add', 'dev', 'sc2000t', 'mode', 'tun'], check=True)
try:
    before = json.loads(subprocess.check_output(['ip', '-j', 'link', 'show', 'dev', 'sc2000t']))[0]['ifindex']
    require(cli('connect').returncode != 0, 'colliding host TUN accepted')
    after = json.loads(subprocess.check_output(['ip', '-j', 'link', 'show', 'dev', 'sc2000t']))[0]['ifindex']
    require(before == after, 'foreign TUN changed')
    require(cli('disconnect').returncode == 0, 'stop while colliding TUN failed')
    record('tun_collision', refused=True, foreign_ifindex_preserved=True)
finally:
    subprocess.run(['ip', 'tuntap', 'del', 'dev', 'sc2000t', 'mode', 'tun'], check=True)
folder.chmod(0o777)
try:
    require(cli('connect').returncode != 0, 'unsafe resolver directory accepted')
    state = json.loads(cli('status').stdout)['daemon']
    require(state['last_error'] == 'ownership', 'unexpected unsafe resolver failure')
    require(cli('disconnect').returncode == 0, 'cleanup unsafe resolver failed')
    record('unsafe_resolver', refused=True)
finally:
    folder.chmod(0o700)
owner_file = Path('/etc/snow-client/owner.conf').read_bytes()
changed_owner = subprocess.run(['snow-client', 'install', '--owner-uid', '65534'], capture_output=True)
require(changed_owner.returncode != 0 and Path('/etc/snow-client/owner.conf').read_bytes() == owner_file, 'owner migration accepted')
record('owner_migration', refused=True, original_assignment_preserved=True)
