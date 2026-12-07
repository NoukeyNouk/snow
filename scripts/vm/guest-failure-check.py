#!/usr/bin/env python3
"""Real IPC deadline and engine recovery in the dedicated VM only."""
import json
import os
from pathlib import Path
import signal
import socket
import subprocess
import time
import uuid


def require(ok, reason):
    if not ok:
        raise RuntimeError(reason)


require(os.geteuid() == 0 and socket.gethostname() == 'snow-d02-vm', 'VM root required')
require(Path('/etc/snow-vm-fixture').read_text() == 'disposable Snow Client VM only\n', 'VM marker required')
require(subprocess.check_output(['systemd-detect-virt', '--vm'], text=True).strip() in {'kvm', 'qemu'}, 'VM required')
prefix = ['runuser', '-u', 'snow-test', '--']


def cli(*args):
    return subprocess.run(prefix+['snow-client', *args], capture_output=True, cwd='/home/snow-test', timeout=90)


def wait(check, timeout=30):
    until = time.monotonic()+timeout
    while time.monotonic() < until:
        if check():
            return
        time.sleep(.1)
    raise RuntimeError('VM failure case timed out')


def status():
    r = cli('status')
    return json.loads(r.stdout)['daemon'] if r.returncode == 0 else None


require(cli('connect').returncode == 0, 'connect failed')
path = Path('/home/snow-test/.snow-vm/failure-'+str(uuid.uuid4())+'.jsonl')
r = cli('launch', '--', '/usr/bin/python', '/usr/local/bin/snow-vm-probe', 'app', '10.0.2.15', str(path), '100')
require(r.returncode == 0, 'launch failed')
app_pid = json.loads(r.stdout)['launched_pid']
require(type(app_pid) is int and app_pid > 1, 'invalid PID')
slow = None
try:
    def rows():
        try:
            return [json.loads(l) for l in path.read_text().splitlines()]
        except (FileNotFoundError, json.JSONDecodeError):
            return []
    wait(lambda:any(r.get('tcp') and r.get('udp') for r in rows()))
    slow_code = '''import socket,time
s=socket.socket(socket.AF_UNIX);s.connect('/run/snow-client/control.sock')
try:
 for _ in range(100):s.sendall(b' ');time.sleep(.1)
except OSError:pass
'''
    slow = subprocess.Popen(prefix+['python', '-c', slow_code], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    time.sleep(.3)
    started = time.monotonic()
    stopped = cli('disconnect')
    elapsed = time.monotonic()-started
    require(stopped.returncode == 0 and elapsed < 6, 'slow frame held controller')
    slow.wait(timeout=4)
    print(json.dumps({'case':'slow_frame','disconnect_seconds':round(elapsed,3),'absolute_deadline_released_controller':True}), flush=True)
    require(cli('connect').returncode == 0, 'reconnect failed')
    reconnected = time.monotonic()
    wait(lambda:any(r.get('tcp') and r.get('udp') and r['mono']>reconnected for r in rows()))
    controller = int(subprocess.check_output(['systemctl','show','snow-clientd.service','-p','MainPID','--value']))
    engine = int(subprocess.check_output(['systemctl','show','snow-client-engine@2000.service','-p','MainPID','--value']))
    require(controller > 1 and engine > 1, 'invalid service PID')
    failed = time.monotonic()
    os.kill(engine, signal.SIGKILL)
    def recovered():
        new = int(subprocess.check_output(['systemctl','show','snow-client-engine@2000.service','-p','MainPID','--value']))
        s = status()
        return new>1 and new!=engine and s and s['phase']=='ready'
    wait(recovered)
    wait(lambda:any(r.get('tcp') and r.get('udp') and r['mono']>failed+3 for r in rows()))
    require(int(subprocess.check_output(['systemctl','show','snow-clientd.service','-p','MainPID','--value'])) == controller, 'controller restarted during engine test')
    require(any('tcp' in r and not(r['tcp'] and r['udp']) and r['mono']>failed for r in rows()), 'failure interval not observed')
    print(json.dumps({'case':'engine_crash','recovered_ready':True,'same_controller':True,'new_engine':True,'failure_interval_observed':True,'fresh_tcp_udp':True,'recovery_seconds':round(time.monotonic()-failed,3)}), flush=True)
finally:
    if slow and slow.poll() is None:
        slow.terminate()
        slow.wait(timeout=4)
    stopped = cli('disconnect')
    require(stopped.returncode == 0, 'cleanup disconnect failed')
    try:
        os.kill(app_pid, signal.SIGTERM)
    except ProcessLookupError:
        pass
