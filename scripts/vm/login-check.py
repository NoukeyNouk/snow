#!/usr/bin/env python3
"""Host-side SSH driver for the dedicated fixture VM; no host root operations."""
import argparse
import json
from pathlib import Path
import subprocess
import time

parser = argparse.ArgumentParser()
parser.add_argument('--runtime', type=Path, default=Path('target/vm'))
parser.add_argument('--port', type=int, default=22185)
args = parser.parse_args()
base = args.runtime.resolve()
ssh = ['ssh', '-F', '/dev/null', '-o', 'BatchMode=yes', '-o', 'IdentitiesOnly=yes', '-o', 'ForwardAgent=no', '-o', 'ConnectTimeout=3', '-o', 'GlobalKnownHostsFile=/dev/null', '-o', 'StrictHostKeyChecking=yes', '-o', 'UserKnownHostsFile=' + str(base/'known_hosts'), '-i', str(base/'ssh-key'), '-p', str(args.port)]
guard = '''import os,json,socket,subprocess,time,uuid
from pathlib import Path
if os.geteuid()!=0 or socket.gethostname()!='snow-d02-vm' or Path('/etc/snow-vm-fixture').read_text()!='disposable Snow Client VM only\\n' or subprocess.check_output(['systemd-detect-virt','--vm'],text=True).strip() not in {'kvm','qemu'}: raise SystemExit('Disposable VM required')
prefix=['runuser','-u','snow-test','--','snow-client']
def cli(*args): return subprocess.run(prefix+list(args),capture_output=True,cwd='/home/snow-test',timeout=90)
def status():
 r=cli('status')
 return json.loads(r.stdout)['daemon'] if r.returncode==0 else None
def wait(check,timeout=25):
 until=time.monotonic()+timeout
 while time.monotonic()<until:
  value=check()
  if value:return value
  time.sleep(.2)
 raise RuntimeError('VM lifecycle timed out')
def sessions():
 ids=subprocess.check_output(['loginctl','show-user','2000','-p','Sessions','--value'],text=True).split()
 out=[]
 for sid in ids:
  data=subprocess.check_output(['loginctl','show-session',sid,'-p','State','-p','Class','-p','User'],text=True)
  p=dict(l.split('=',1) for l in data.splitlines())
  if p.get('State') in {'active','online'} and p.get('Class')=='user' and p.get('User')=='2000':out.append(sid)
 return out
'''


def remote(code):
    r = subprocess.run(ssh + ['root@127.0.0.1', 'python3 -'], input=(guard+code).encode(), capture_output=True, timeout=120)
    if r.returncode:
        raise RuntimeError(r.stderr.decode() + r.stdout.decode())
    return json.loads(r.stdout)


def login():
    return subprocess.Popen(ssh + ['snow-test@127.0.0.1', 'sleep 600'], stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)


processes = []
try:
    remote("print('{}')\n")
    initial = login(); processes.append(initial)
    time.sleep(1)
    first = remote('''
connected=cli('connect')
if connected.returncode or json.loads(connected.stdout)['status']['phase']!='ready':raise RuntimeError('manual stop precondition needs ready')
stopped=cli('disconnect')
if stopped.returncode or json.loads(stopped.stdout)['status']['phase']!='idle':raise RuntimeError('manual disconnect failed')
subprocess.run(['loginctl','enable-linger','snow-test'],check=True)
subprocess.run(['runuser','-u','snow-test','--','env','XDG_RUNTIME_DIR=/run/user/2000','DBUS_SESSION_BUS_ADDRESS=unix:path=/run/user/2000/bus','systemctl','--user','daemon-reload'],check=True)
subprocess.run(['runuser','-u','snow-test','--','env','XDG_RUNTIME_DIR=/run/user/2000','DBUS_SESSION_BUS_ADDRESS=unix:path=/run/user/2000/bus','systemctl','--user','enable','--now','snow-client-session.service'],check=True)
time.sleep(6)
s=status()
if s['phase']!='idle' or not s['manual_stop']:raise RuntimeError('watcher undid explicit stop')
print(json.dumps({'case':'manual_stop_with_watcher','idle_after_seconds':6,'sessions':sessions()}))
''')
    print(json.dumps(first), flush=True)
    second = login(); processes.append(second)
    time.sleep(1)
    ready = remote('''
wait(lambda: status() and status()['phase']=='ready')
output='/home/snow-test/.snow-vm/lifecycle-'+str(uuid.uuid4())+'.jsonl'
r=cli('launch','--','/usr/bin/python','/usr/local/bin/snow-vm-probe','app','10.0.2.15',output,'180')
if r.returncode:raise RuntimeError('lifecycle launch failed')
pid=json.loads(r.stdout)['launched_pid']
print(json.dumps({'case':'new_login_autoconnect','ready':True,'sessions':sessions(),'app_pid':pid,'output':output}))
''')
    if type(ready['app_pid']) is not int or ready['app_pid'] <= 1:
        raise RuntimeError('Invalid application PID')
    print(json.dumps(ready), flush=True)
    remaining = [sid for sid in ready['sessions'] if sid not in first['sessions']]
    if not first['sessions'] or len(remaining) != 1:
        raise RuntimeError('expected one existing and one new owner session')
    print(json.dumps(remote('''
for sid in ''' + repr(first['sessions']) + ''':subprocess.run(['loginctl','terminate-session',sid],check=True)
time.sleep(4)
s=status()
if s['phase']!='ready' or set(sessions())!=set(''' + repr(remaining) + '''):raise RuntimeError('one remaining login lost VPN')
cutoff=time.monotonic()
path=Path(''' + repr(ready['output']) + ''')
wait(lambda:any(r.get('mono',0)>cutoff and r.get('tcp') and r.get('udp') for r in [json.loads(l) for l in path.read_text().splitlines()]))
print(json.dumps({'case':'two_logins','one_remaining_ready':True}))
''')), flush=True)
    print(json.dumps(remote('''
for sid in ''' + repr(remaining) + ''':subprocess.run(['loginctl','terminate-session',sid],check=True)
wait(lambda: status() and status()['phase']=='idle' and not sessions())
if subprocess.check_output(['loginctl','show-user','2000','-p','Linger','--value'],text=True).strip()!='yes':raise RuntimeError('Linger precondition absent')
os.kill(''' + str(ready['app_pid']) + ''',0)
ack=time.monotonic()
path=Path(''' + repr(ready['output']) + ''')
def samples():return [json.loads(l) for l in path.read_text().splitlines()]
wait(lambda:any(r.get('mono',0)>ack and 'tcp' in r for r in samples()))
post=[r for r in samples() if r.get('mono',0)>ack and 'tcp' in r]
if any(r['tcp'] or r['udp'] for r in post):raise RuntimeError('traffic after last logout')
active=subprocess.run(['systemctl','is-active','--quiet','user@2000.service']).returncode==0
if not active:raise RuntimeError('linger precondition absent')
print(json.dumps({'case':'last_logout_with_linger','idle':True,'user_manager_alive':True,'app_survived':True,'no_new_tcp_udp':True}))
''')), flush=True)
    third = login(); processes.append(third)
    time.sleep(1)
    print(json.dumps(remote('''
wait(lambda: status() and status()['phase']=='ready')
path=Path(''' + repr(ready['output']) + ''')
start=time.monotonic()
def samples():return [json.loads(l) for l in path.read_text().splitlines()]
wait(lambda:any(r.get('mono',0)>start and r.get('tcp') and r.get('udp') for r in samples()))
s=status();ns=s['namespace'];ino=os.stat('/run/netns/'+ns).st_ino
pid=int(subprocess.check_output(['systemctl','show','snow-clientd.service','-p','MainPID','--value']))
if pid<=1:raise RuntimeError('invalid daemon PID')
old_generation=s['generation'];old_health=s['last_health_unix']
crash=time.monotonic();os.kill(pid,9)
def new_daemon():
 now=int(subprocess.check_output(['systemctl','show','snow-clientd.service','-p','MainPID','--value']))
 return now>0 and now!=pid
wait(new_daemon)
wait(lambda:status() and status()['phase']=='ready' and status()['generation']>old_generation and status()['last_health_unix']>old_health)
ready_seconds=time.monotonic()-crash
wait(lambda:any(r.get('mono',0)>crash+12.5 and r.get('tcp') and r.get('udp') for r in samples()))
os.kill(''' + str(ready['app_pid']) + ''',0)
if os.stat('/run/netns/'+ns).st_ino!=ino:raise RuntimeError('netns inode changed after crash')
gap=any(r.get('mono',0)>crash and 'tcp' in r and not (r['tcp'] and r['udp']) for r in samples())
if not gap:raise RuntimeError('no observed failure interval during crash')
print(json.dumps({'case':'daemon_crash_with_watcher','recovered_ready':True,'same_namespace_inode':True,'app_survived':True,'fresh_tcp_udp':True,'observed_failure_samples':gap,'recovery_ready_seconds':round(ready_seconds,3),'fresh_data_after_old_lease':True}))
''')), flush=True)
finally:
    try:
        stop_probe = ''
        if 'ready' in locals() and type(ready.get('app_pid')) is int and ready['app_pid'] > 1:
            pid = ready['app_pid']
            stop_probe = f'''
path=Path('/proc/{pid}')
if path.exists():
 if path.stat().st_uid!=2000 or b'snow-vm-probe' not in (path/'cmdline').read_bytes():raise RuntimeError('unexpected probe PID identity')
 os.kill({pid},15)
'''
        remote('''
stopped=cli('disconnect')
if stopped.returncode:raise RuntimeError('cleanup disconnect failed')
subprocess.run(['runuser','-u','snow-test','--','env','XDG_RUNTIME_DIR=/run/user/2000','DBUS_SESSION_BUS_ADDRESS=unix:path=/run/user/2000/bus','systemctl','--user','disable','--now','snow-client-session.service'],check=True,stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL)
subprocess.run(['loginctl','disable-linger','snow-test'],check=True)
''' + stop_probe + "print('{}')\n")
    finally:
        for process in processes:
            process.terminate()
            try:
                process.wait(timeout=5)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait()
