#!/usr/bin/env python3
"""Administrative cutover tooling. Production client remains Rust. Stdlib only."""
import argparse
import fcntl
import hashlib
import json
import os
from pathlib import Path
import pwd
import re
import shutil
import shlex
import signal
import stat
import subprocess
import sys
import time
import uuid

BASE = Path('/var/lib/snow-client-migration')
USER_UNIT = 'snow-client-session.service'
DAEMON = 'snow-clientd.service'
STOP_HASH = '718da623344925f115a5f2c4b97ef9e8f2319b479aba41ee4dfb69998d81b257'
UNIT_RE = re.compile(r'[A-Za-z0-9_.@-]+\.service\Z')


class Failure(Exception):
    pass


def need(condition, message):
    if not condition:
        raise Failure(message)


def valid_legacy_stop(stop):
    expected = '/usr/local/lib/mega-vpn/teardown-netns.sh'
    paths = re.findall(r'\bpath=([^ ;]+)', stop)
    argv = re.findall(r'argv\[\]=([^;]+)', stop)
    if stop.count('{') != 1 or len(paths)!=1 or len(argv)!=1: return False
    try: args = shlex.split(argv[0])
    except ValueError: return False
    return (paths[0]==expected and args==[expected]) or (paths[0] in {'/usr/bin/bash','/bin/bash'} and args==[paths[0],expected])


def durable(path, data, mode=0o600):
    temp = path.parent / ('.snow-write-' + uuid.uuid4().hex)
    fd = os.open(temp, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, mode)
    try:
        os.fchmod(fd, mode)
        with os.fdopen(fd, 'wb') as out:
            out.write(data)
            out.flush()
            os.fsync(out.fileno())
        os.replace(temp, path)
        sync_dir(path.parent)
    finally:
        temp.unlink(missing_ok=True)


def private_json(path):
    fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    with os.fdopen(fd,'rb') as stream:
        meta = os.fstat(stream.fileno())
        need(stat.S_ISREG(meta.st_mode) and meta.st_uid==os.geteuid() and stat.S_IMODE(meta.st_mode)==0o600 and meta.st_nlink==1 and meta.st_size<1024*1024, 'Небезопасный файл журнала.')
        return json.load(stream)


def sync_dir(path):
    fd = os.open(path, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
    try:
        os.fsync(fd)
    finally:
        os.close(fd)


def secure_dir(path, mode=0o700):
    if not path.exists():
        path.mkdir(mode=mode)
    m = path.lstat()
    need(stat.S_ISDIR(m.st_mode) and m.st_uid == os.geteuid() and m.st_mode & 0o777 == mode,
         'Небезопасный каталог установки или резервных копий.')


def copy_node(source, dest):
    m = source.lstat()
    need(not source.is_mount(), 'Резервирование mount point запрещено.')
    if stat.S_ISLNK(m.st_mode):
        dest.symlink_to(os.readlink(source))
    elif stat.S_ISDIR(m.st_mode):
        dest.mkdir(mode=0o700)
        for entry in sorted(source.iterdir()):
            copy_node(entry, dest / entry.name)
    elif stat.S_ISREG(m.st_mode):
        fd = os.open(source, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
        with os.fdopen(fd, 'rb') as inp, dest.open('xb') as out:
            need(stat.S_ISREG(os.fstat(inp.fileno()).st_mode), 'Неподдерживаемый файл backup.')
            shutil.copyfileobj(inp, out)
            out.flush()
            os.fsync(out.fileno())
    else:
        raise Failure('В backup обнаружен специальный файл; переключение отменено.')
    os.chown(dest, m.st_uid, m.st_gid, follow_symlinks=False)
    shutil.copystat(source, dest, follow_symlinks=False)
    if stat.S_ISDIR(m.st_mode):
        sync_dir(dest)
    elif stat.S_ISREG(m.st_mode):
        fd = os.open(dest, os.O_RDONLY | os.O_NOFOLLOW)
        try: os.fsync(fd)
        finally: os.close(fd)


def digest_node(path):
    h = hashlib.sha256()
    def visit(node, relative):
        m = node.lstat()
        h.update(json.dumps([str(relative), stat.S_IFMT(m.st_mode), stat.S_IMODE(m.st_mode), m.st_uid, m.st_gid]).encode())
        if stat.S_ISLNK(m.st_mode):
            h.update(os.readlink(node).encode())
        elif stat.S_ISDIR(m.st_mode):
            need(not node.is_mount(), 'Mount point не поддерживается.')
            for child in sorted(node.iterdir()): visit(child, relative/child.name)
        elif stat.S_ISREG(m.st_mode):
            fd = os.open(node, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
            with os.fdopen(fd, 'rb') as stream:
                for chunk in iter(lambda: stream.read(1024*1024), b''): h.update(chunk)
        else: raise Failure('Специальный файл не поддерживается.')
    visit(path, Path('.'))
    return h.hexdigest()


def shared_dir(path):
    if not path.exists(): path.mkdir(mode=0o755)
    m = path.lstat()
    need(stat.S_ISDIR(m.st_mode) and m.st_uid == os.geteuid() and not m.st_mode & 0o022,
         'Небезопасный родитель установки.')


class System:
    def __init__(self, root=Path('/')):
        self.root = root
        self.log = None

    def path(self, absolute):
        return self.root / absolute.lstrip('/')

    def run(self, args, required=True, timeout=120, env=None):
        safe_env = {'PATH': '/usr/bin:/bin', 'LANG': 'C', **(env or {})}
        try:
            with subprocess.Popen(args, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE, env=safe_env, start_new_session=True) as child:
                try:
                    stdout, stderr = child.communicate(timeout=timeout)
                except BaseException:
                    try: os.killpg(child.pid, signal.SIGTERM)
                    except ProcessLookupError: pass
                    try: child.communicate(timeout=5)
                    except subprocess.TimeoutExpired:
                        os.killpg(child.pid, signal.SIGKILL); child.communicate()
                    raise
                result = subprocess.CompletedProcess(args, child.returncode, stdout, stderr)
        except (OSError, subprocess.TimeoutExpired) as error:
            raise Failure('Не удалось завершить административную команду.') from error
        if self.log:
            with self.log.open('ab') as log:
                log.write(result.stdout + result.stderr)
        need(not required or result.returncode == 0, 'Команда завершилась ошибкой; см. закрытый operations.log.')
        return result

    def ctl(self, *args, required=True):
        return self.run(['/usr/bin/systemctl', *args], required=required, timeout=360)

    def props(self, unit):
        result = self.ctl('show', unit, '-p', 'LoadState', '-p', 'ActiveState', '-p', 'UnitFileState',
                          '-p', 'ExecStart', '-p', 'ExecStop', '-p', 'ExecStopPost', '-p', 'KillMode', '-p', 'ControlGroup', '-p', 'Requires', '-p', 'RequiredBy',
                          '-p', 'BoundBy', '-p', 'ConsistsOf', '-p', 'MainPID', '-p', 'ControlPID')
        p = dict(line.split('=', 1) for line in result.stdout.decode().splitlines() if '=' in line)
        for k in ['ExecStart','ExecStop','ExecStopPost','KillMode','ControlGroup','Requires','RequiredBy','BoundBy','ConsistsOf','UnitFileState']: p.setdefault(k,'')
        return p

    def owner(self, manifest, args, required=True):
        return self.run(['/usr/bin/runuser', '-u', manifest['owner_name'], '--',
                         '/usr/bin/env', '-i', 'PATH=/usr/local/bin:/usr/bin:/bin',
                         'HOME=' + manifest['home'], 'USER=' + manifest['owner_name'],
                         'XDG_RUNTIME_DIR=/run/user/' + str(manifest['uid']),
                         'DBUS_SESSION_BUS_ADDRESS=unix:path=/run/user/' + str(manifest['uid']) + '/bus',
                         *args], required=required)

    def userctl(self, manifest, *args, required=True):
        return self.owner(manifest, ['/usr/bin/systemctl', '--user', *args], required)

    def client(self, manifest, *args, required=True):
        return self.owner(manifest, ['/usr/local/bin/snow-client', '--data-dir', manifest['data_dir'], *args], required)

    def confirmed_stopped(self, unit, allow_uid=None):
        p = self.props(unit)
        if p['LoadState'] == 'not-found': return True
        if not (p['ActiveState'] in {'inactive', 'failed'} and p.get('MainPID','0') == '0' and p.get('ControlPID','0') == '0'): return False
        cg = p.get('ControlGroup','')
        if not cg: return True
        if not cg.startswith('/system.slice/') or '..' in Path(cg).parts: return False
        procs = self.path('/sys/fs/cgroup' + cg + '/cgroup.procs')
        if not procs.exists(): return True
        for pid in procs.read_text().split():
            if allow_uid is None: return False
            try:
                fields = dict(l.split(':',1) for l in self.path('/proc/' + pid + '/status').read_text().splitlines() if ':' in l)
            except FileNotFoundError: continue
            if fields['Uid'].split() != [str(allow_uid)]*4 or any(int(fields[k].strip(),16) for k in ['CapEff','CapPrm','CapInh','CapAmb']): return False
        return True

    def no_jobs(self, units):
        result = self.ctl('list-jobs','--no-legend','--no-pager')
        return not any(len(l.split())>1 and l.split()[1] in units for l in result.stdout.decode().splitlines())

    def engine_account(self):
        passwd = [l.split(':') for l in self.path('/etc/passwd').read_text().splitlines() if len(l.split(':'))==7]
        account = next((p for p in passwd if p[0]=='snow-client-engine'), None)
        groups = [l.split(':') for l in self.path('/etc/group').read_text().splitlines() if len(l.split(':'))==4]
        group = next((g for g in groups if g[0]=='snow-client-engine'), None)
        return account, group, passwd, groups


class Migration:
    def __init__(self, system, base=BASE):
        self.s = system
        self.base = base
        self.directory = None
        self.m = None

    def save(self):
        durable(self.directory/'manifest.json', json.dumps(self.m, ensure_ascii=False, indent=2).encode())

    def checkpoint(self, stage):
        self.m['stage'] = stage
        self.save()

    def snapshot(self, path):
        actual = self.s.path(path)
        key = hashlib.sha256(path.encode()).hexdigest()
        exists = actual.exists() or actual.is_symlink()
        if exists:
            if self.m and path=='/etc/netns/' + self.m['namespace'] + '/resolv.conf':
                meta=actual.lstat();need(stat.S_ISREG(meta.st_mode) and meta.st_nlink==1, 'Resolver изменился перед backup.')
            copy_node(actual, self.directory/'files'/key)
        return {'path': path, 'key': key, 'exists': exists, 'digest': digest_node(self.directory/'files'/key) if exists else None}

    def mask(self, path):
        target = self.s.path(path)
        temp = target.parent / ('.snow-mask-' + uuid.uuid4().hex)
        temp.symlink_to('/dev/null')
        os.replace(temp, target)
        sync_dir(target.parent)

    def restore_file(self, item):
        target = self.s.path(item['path'])
        exists = target.exists() or target.is_symlink()
        if not item['exists'] and not exists: return
        if item['exists']:
            source = self.directory/'files'/item['key']
            need(digest_node(source) == item['digest'], 'Целостность backup не подтверждена.')
            if exists and digest_node(target) == item['digest']: return
            # Existing legacy applications may retain a bind mount of this inode.
            if item['path'] == '/etc/netns/' + self.m['namespace'] + '/resolv.conf' and exists:
                meta = source.lstat()
                need(stat.S_ISREG(meta.st_mode) and stat.S_ISREG(target.lstat().st_mode) and target.lstat().st_nlink==1, 'Unsafe resolver backup/target.')
                data = source.read_bytes()
                fd = os.open(target, os.O_WRONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
                with os.fdopen(fd, 'wb') as out:
                    need(stat.S_ISREG(os.fstat(out.fileno()).st_mode), 'Unsafe resolver restore.')
                    out.truncate(0)
                    out.write(data); out.flush(); os.fsync(out.fileno())
                    os.fchmod(out.fileno(), stat.S_IMODE(meta.st_mode)); os.fchown(out.fileno(), meta.st_uid, meta.st_gid)
                return
        if exists:
            need(not target.is_mount(), 'Нельзя восстанавливать поверх mount point.')
            retired = target.parent / ('.snow-retired-' + self.directory.name + '-' + target.name)
            if not retired.exists() and not retired.is_symlink():
                os.replace(target, retired)
            else:
                # Retry after a partially completed restore: retain the latest object too.
                os.replace(target, retired.with_name(retired.name + '-' + uuid.uuid4().hex))
        if item['exists']:
            temp = target.parent / ('.snow-restore-' + uuid.uuid4().hex)
            copy_node(self.directory/'files'/item['key'], temp)
            os.replace(temp, target)
        sync_dir(target.parent)

    def preflight(self, owner_uid, engine, namespace, data_dir, reuse=False):
        need(UNIT_RE.fullmatch(engine) and engine not in {DAEMON, 'sing-vpn.service', 'vpn-watchdog.service'},
             'Некорректный legacy engine unit.')
        need(re.fullmatch(r'[A-Za-z0-9_-]{1,63}', namespace), 'Некорректное имя legacy namespace.')
        need(type(owner_uid) is int and 0<owner_uid<2**32, 'Некорректный owner UID.')
        owner = pwd.getpwuid(owner_uid)
        need(owner_uid > 0, 'Владельцем не может быть root.')
        units = ['sing-vpn.service', 'vpn-watchdog.service', 'mega-vpn-rules.timer', 'mega-vpn-rules.service', engine]
        states = {u: self.s.props(u) for u in units}
        net = states['sing-vpn.service']
        need(net['LoadState'] == 'loaded' and '/usr/local/lib/mega-vpn/setup-netns.sh' in net['ExecStart']
             and '/usr/local/lib/mega-vpn/teardown-netns.sh' in net['ExecStop'] and '--delete' not in net['ExecStop'],
             'Старая network-служба не соответствует проверенному Mega VPN.')
        stop = net['ExecStop']
        need(valid_legacy_stop(stop), 'ExecStop должен вызывать только проверенный teardown напрямую или через bash без дополнительных аргументов.')
        for unit,p in states.items():
            if p['LoadState']=='loaded':
                need(not p['ExecStopPost'] and (unit=='sing-vpn.service' or not p['ExecStop']), 'Непроверенные Stop/Post команды старой службы.')
                need(not unit.endswith('.service') or p['KillMode'] in {'control-group','mixed'}, 'Неподдерживаемый KillMode старой службы.')
        need(engine in net['Requires'].split(), 'Указанный engine не является зависимостью старой службы.')
        need('/etc/sing-box' in states[engine]['ExecStart'] and '/usr/bin/sing-box' in states[engine]['ExecStart'],
             'Legacy engine не соответствует /etc/sing-box; общий сервис не остановлен.')
        reverse = set((states[engine]['RequiredBy'] + ' ' + states[engine]['BoundBy'] + ' ' + states[engine]['ConsistsOf']).split())
        need(reverse <= set(units), 'Engine используется другими службами; автоматическая замена запрещена.')
        need(hashlib.sha256(self.s.path('/usr/local/lib/mega-vpn/teardown-netns.sh').read_bytes()).hexdigest() == STOP_HASH,
             'Старый teardown отличается от проверенного; автоматическая остановка запрещена.')
        for unit in units:
            p = states[unit]
            need(p['ActiveState'] in {'active', 'inactive', 'failed'}, 'Старая служба находится в переходном состоянии.')
            need(p['UnitFileState'] not in {'masked', 'masked-runtime', 'linked', 'linked-runtime', 'generated', 'transient', 'alias', 'enabled-runtime'},
                 'Неподдерживаемое исходное состояние unit.')
            if unit not in {engine, 'sing-vpn.service', 'mega-vpn-rules.timer'} and p['LoadState'] == 'loaded':
                need('/usr/local/lib/mega-vpn/' in p['ExecStart'], 'Обнаружен чужой legacy helper.')
        need(self.s.path('/run/user/' + str(owner_uid) + '/bus').exists(), 'Нужна активная login-сессия владельца и user manager.')
        need(not self.s.props(DAEMON)['ActiveState'] in {'active', 'activating', 'deactivating'}, 'Новый daemon уже работает; сначала остановите его.')
        new_paths = ['/etc/snow-client','/usr/local/lib/snow-client','/usr/local/bin/snow-client',
                     '/etc/systemd/system/' + DAEMON, '/etc/systemd/system/snow-client-engine@.service',
                     '/etc/systemd/user/' + USER_UNIT, '/etc/systemd/user/' + USER_UNIT + '.d',
                     '/run/snow-client', '/etc/systemd/system/snow-client-engine@' + str(owner_uid) + '.service']
        if not reuse:
            need(self.s.props(DAEMON)['LoadState']=='not-found' and not any(self.s.path(p).exists() or self.s.path(p).is_symlink() for p in new_paths),
                 'Обнаружена существующая Snow установка без журнала этого перехода; она не изменена.')
        account, group, _, _ = self.s.engine_account()
        if not reuse: need(account is None and group is None, 'Engine account уже существует вне этого перехода.')
        elif account:
            identity = private_json(self.s.path('/etc/snow-client/engine-identity.json'))
            need(identity=={'uid':int(account[2]),'gid':int(account[3])}, 'Не подтверждена managed engine identity.')
        owner_file = self.s.path('/etc/snow-client/owner.conf')
        if owner_file.exists(): need(owner_file.read_bytes()==f'SNOW_CLIENT_OWNER_UID={owner_uid}\n'.encode(), 'Назначение owner нового клиента изменилось.')
        instance = self.s.path('/etc/systemd/system/snow-client-engine@' + str(owner_uid) + '.service')
        need(not instance.exists() or instance.is_symlink() and os.readlink(instance) == '/dev/null', 'Неизвестный instance override нового engine.')
        for program in ['/usr/bin/sing-box','/usr/bin/ip','/usr/bin/nft','/usr/bin/curl','/usr/bin/loginctl','/usr/bin/sysctl','/usr/bin/useradd']:
            need(self.s.path(program).is_file(), 'Не хватает ' + program + '; установите зависимость до замены. Пакеты автоматически не меняются.')
        version=self.s.run(['/usr/bin/sing-box','version']).stdout
        need(b'sing-box version 1.14.8\n' in version and all(tag in version for tag in [b'with_gvisor',b'with_quic',b'with_utls']),
             'Нужен проверенный sing-box 1.14.8 с gVisor/QUIC/uTLS; общий пакет не обновлён.')
        dns = self.s.path('/etc/netns/' + namespace + '/resolv.conf')
        if dns.exists() or dns.is_symlink():
            meta = dns.lstat()
            need(stat.S_ISREG(meta.st_mode) and meta.st_nlink==1, 'Legacy resolver должен быть обычным файлом без hardlink/symlink.')
        if net['ActiveState'] == 'active':
            need(self.s.path('/run/netns/' + namespace).exists(), 'Legacy namespace отсутствует; проверьте --legacy-netns.')
        m = {'schema': 1, 'uid': owner_uid, 'owner_name': owner.pw_name, 'home': owner.pw_dir,
                'engine': engine, 'namespace': namespace, 'data_dir': str(data_dir), 'states': {u: {k: p[k] for k in ['LoadState','ActiveState','UnitFileState']} for u,p in states.items()},
                'units': [u for u in units if states[u]['LoadState'] == 'loaded'], 'files': [],
                'backup_ready': False, 'control_ready': False, 'new_touched': False, 'stage': 'prepared',
                'engine_preexisted': self.s.engine_account()[0] is not None,
                'engine_group_preexisted': self.s.engine_account()[1] is not None}
        user = self.s.userctl(m, 'show', USER_UNIT, '-p', 'LoadState', '-p', 'FragmentPath', required=False)
        p = dict(l.split('=',1) for l in user.stdout.decode().splitlines() if '=' in l)
        need((not reuse and p.get('LoadState')=='not-found') or (reuse and p.get('FragmentPath','') in {'','/dev/null','/etc/systemd/user/' + USER_UNIT}),
             'Непроверенная пользовательская Snow unit; замена отменена.')
        return m


    def install(self, uid, engine, namespace, data_dir, binary, source):
        latest = self.base/'current.json'
        reuse = False
        if latest.exists():
            previous = Migration(self.s, self.base)
            previous.load()
            need(previous.m['stage']=='restored' and previous.m['uid']==uid,
                 'Есть незавершённая замена или другой owner; сначала восстановите старую систему.')
            reuse = True
        self.m = self.preflight(uid, engine, namespace, data_dir, reuse)
        for parent in ['/etc/systemd/system', '/etc/systemd/user', '/usr/local/sbin', '/usr/local/bin']:
            shared_dir(self.s.path(parent))
        self.directory = self.base/'backups'/(time.strftime('%Y%m%dT%H%M%SZ', time.gmtime()) + '-' + uuid.uuid4().hex)
        secure_dir(self.directory)
        sync_dir(self.base/'backups')
        secure_dir(self.directory/'files')
        sync_dir(self.directory)
        self.s.log = self.directory/'operations.log'
        durable(self.s.log, b'')
        # Copy trusted input into root-only storage before executing it or stopping legacy.
        staged = self.directory/'snow-client'
        fd = os.open(binary, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
        with os.fdopen(fd, 'rb') as inp:
            meta = os.fstat(inp.fileno())
            need(stat.S_ISREG(meta.st_mode) and meta.st_size <= 128*1024*1024 and meta.st_uid in {0, uid} and not meta.st_mode & 0o022, 'Некорректный binary.')
            blob = inp.read(128*1024*1024 + 1)
        need(blob.startswith(b'\x7fELF'), 'Нужен собранный Linux ELF binary.')
        durable(staged, blob, 0o700)
        self.m['binary_sha256'] = hashlib.sha256(blob).hexdigest()
        durable(self.directory/'restore.py', source)
        durable(self.base/'restore.py', source)
        public = self.s.path('/usr/local/sbin/snow-client-restore-old')
        durable(public, b'#!/bin/sh\nexec /usr/bin/python3 -I /var/lib/snow-client-migration/restore.py restore "$@"\n', 0o755)
        self.save()
        durable(latest, json.dumps({'id': self.directory.name}).encode())
        print('Резервная точка: ' + str(self.directory), flush=True)
        try:
            # Save unit objects before persistent masks; no enable links are removed.
            self.m['control_files'] = []
            for unit in self.m['units']:
                self.m['control_files'].append(self.snapshot('/etc/systemd/system/' + unit))
            sync_dir(self.directory/'files')
            self.m['control_ready'] = True
            self.checkpoint('stopping_legacy')
            for unit in self.m['units']: self.mask('/etc/systemd/system/' + unit)
            self.s.ctl('daemon-reload')
            for unit in ['vpn-watchdog.service', 'mega-vpn-rules.timer', 'mega-vpn-rules.service', 'sing-vpn.service', engine]:
                if unit in self.m['units']: self.s.ctl('stop', unit)
            # Reloaded masks + synchronous stop cancel pending watchdog restarts.
            for unit in self.m['units']:
                need(self.s.confirmed_stopped(unit), 'Не подтверждена остановка старой службы.')
            need(self.s.no_jobs(self.m['units']), 'Остались jobs старых служб; замена отменена.')
            payload = ['/etc/mega-vpn', '/etc/sing-box', '/usr/local/lib/mega-vpn',
                       '/var/lib/sing-box', '/var/lib/mega-vpn-rules', '/etc/netns/' + namespace + '/resolv.conf',
                       '/usr/local/bin/run-vpn', '/usr/local/bin/vpn-ping',
                       '/etc/NetworkManager/dispatcher.d/99-vpn-reconnect.sh',
                       '/usr/lib/systemd/system-sleep/vpn-resume.sh']
            for unit in self.m['units']:
                payload += ['/etc/systemd/system/' + unit + '.d']
            for path in payload:
                self.m['files'].append(self.snapshot(path))
            sync_dir(self.directory/'files')
            self.m['backup_ready'] = True
            self.checkpoint('backup_ready')
            self.m['new_touched'] = True
            self.checkpoint('installing_new')
            self.s.run([str(staged), 'install', '--owner-uid', str(uid)])
            override = self.s.path('/etc/systemd/user/' + USER_UNIT + '.d')
            shared_dir(override)
            quoted = str(data_dir).replace('%', '%%').replace('\\', '\\\\').replace('"', '\\"').replace('$', '$$')
            durable(override/'10-store.conf', ('[Service]\nExecStart=\nExecStart=/usr/local/lib/snow-client/snow-client --data-dir "' + quoted + '" watch-session\n').encode(), 0o644)
            instance = self.s.path('/etc/systemd/system/snow-client-engine@' + str(uid) + '.service')
            if instance.is_symlink() and os.readlink(instance) == '/dev/null': instance.unlink(); sync_dir(instance.parent)
            self.s.ctl('daemon-reload')
            self.s.userctl(self.m, 'daemon-reload')
            rules = self.s.path('/var/lib/mega-vpn-rules')
            if all((rules / (group + '-' + kind + '.srs')).is_file()
                   for group in ('block', 'proxy', 'direct') for kind in ('domain', 'ip')):
                self.s.client(self.m, 'split', 'on')
                print('Перенесено разделение трафика: используются существующие SRS-правила.', flush=True)
            self.s.ctl('start', DAEMON)
            result = self.s.client(self.m, 'connect')
            need(json.loads(result.stdout)['status']['phase'] == 'ready', 'Новый VPN не подтвердил Ready.')
            self.s.userctl(self.m, 'enable', '--now', USER_UNIT)
            self.s.ctl('enable', DAEMON)
            need(self.s.props(DAEMON)['ActiveState'] == 'active' and json.loads(self.s.client(self.m,'status').stdout)['daemon']['phase']=='ready', 'Новый daemon не остался Ready.')
            durable(self.s.path('/usr/local/bin/run-vpn'), b'#!/bin/sh\nexec /usr/local/bin/snow-client launch -- "$@"\n',0o755)
            self.checkpoint('new_active')
            print('Snow Client подключён. Старые службы замаскированы, backup сохранён.', flush=True)
        except BaseException:
            print('Замена не завершена. Выполняется автоматическое восстановление.', file=sys.stderr, flush=True)
            for sig in [signal.SIGINT, signal.SIGTERM, signal.SIGHUP]: signal.signal(sig, signal.SIG_IGN)
            self.rollback()
            raise

    def repair_new_account(self):
        if self.m['engine_preexisted']: return
        account, group, passwd, groups = self.s.engine_account()
        if account is None and group is None: return
        if account is None:
            need(not self.m['engine_group_preexisted'] and group and not group[3]
                 and not any(p[3]==group[2] for p in passwd), 'Частичная engine group требует ручного восстановления.')
            self.s.run(['/usr/bin/useradd','--system','--gid','snow-client-engine','--no-create-home','--home-dir','/nonexistent','--shell','/usr/bin/nologin','snow-client-engine'])
            account, group, passwd, groups = self.s.engine_account()
        need(account and group and int(account[2]) not in {0,self.m['uid']} and account[3]==group[2]
             and account[5]=='/nonexistent' and account[6]=='/usr/bin/nologin' and not group[3]
             and not any(p[0]!=account[0] and (p[2]==account[2] or p[3]==account[3]) for p in passwd)
             and not any(g[0]!=group[0] and account[0] in g[3].split(',') for g in groups), 'Engine account изменён; автоматическое присвоение запрещено.')
        parent = self.s.path('/etc/snow-client'); shared_dir(parent)
        identity = parent/'engine-identity.json'
        if not identity.exists():
            durable(identity,json.dumps({'uid':int(account[2]),'gid':int(account[3])}).encode())
        else:
            need(json.loads(identity.read_text())=={'uid':int(account[2]),'gid':int(account[3])}, 'Engine identity изменилась.')

    def load(self, identifier=None):
        if identifier is None:
            identifier = private_json(self.base/'current.json')['id']
        need(re.fullmatch(r'\d{8}T\d{6}Z-[0-9a-f]{32}', identifier), 'Некорректный идентификатор backup.')
        self.directory = self.base/'backups'/identifier
        secure_dir(self.directory)
        self.m = private_json(self.directory/'manifest.json')
        need(self.m['schema'] == 1, 'Неизвестный формат rollback.')
        need(type(self.m['uid']) is int and 0<self.m['uid']<2**32 and UNIT_RE.fullmatch(self.m['engine'])
             and re.fullmatch(r'[A-Za-z0-9_-]{1,63}',self.m['namespace']), 'Повреждённый журнал rollback.')
        allowed_units = {'sing-vpn.service','vpn-watchdog.service','mega-vpn-rules.service','mega-vpn-rules.timer',self.m['engine']}
        need(set(self.m['units'])<=allowed_units, 'Повреждённый список units.')
        allowed = {'/etc/mega-vpn','/etc/sing-box','/usr/local/lib/mega-vpn','/var/lib/sing-box','/var/lib/mega-vpn-rules',
                   '/etc/netns/'+self.m['namespace']+'/resolv.conf','/usr/local/bin/run-vpn','/usr/local/bin/vpn-ping',
                   '/etc/NetworkManager/dispatcher.d/99-vpn-reconnect.sh','/usr/lib/systemd/system-sleep/vpn-resume.sh'}
        allowed |= {'/etc/systemd/system/'+u+suffix for u in self.m['units'] for suffix in ['', '.d']}
        for item in self.m['files']+self.m.get('control_files',[]):
            need(item['path'] in allowed and item['key']==hashlib.sha256(item['path'].encode()).hexdigest(), 'Неизвестный путь в rollback.')

        self.s.log = self.directory/'operations.log'

    def rollback(self):
        if self.m['stage'] == 'restored':
            self.verify_legacy()
            return
        self.checkpoint('restoring')
        if self.m['new_touched']:
            # A system-wide mask prevents watcher revival even if the user bus is gone.
            self.mask('/etc/systemd/user/' + USER_UNIT)
            self.s.userctl(self.m, 'daemon-reload', required=False)
            self.s.userctl(self.m, 'disable', '--now', USER_UNIT, required=False)
            self.s.ctl('disable', DAEMON, required=False)
            for unit in [DAEMON, 'snow-client-engine@' + str(self.m['uid']) + '.service']:
                self.s.ctl('stop', unit, required=False)
                need(self.s.confirmed_stopped(unit, self.m['uid'] if unit==DAEMON else None), 'Новый процесс не остановлен; старый engine не запущен.')
            for unit in [DAEMON, 'snow-client-engine@.service', 'snow-client-engine@' + str(self.m['uid']) + '.service']:
                self.mask('/etc/systemd/system/' + unit)
            self.s.ctl('daemon-reload')
            for unit in [DAEMON,'snow-client-engine@' + str(self.m['uid']) + '.service']:
                need(self.s.confirmed_stopped(unit,self.m['uid'] if unit==DAEMON else None), 'Новые службы возобновились; старые не запущены.')
            need(self.s.no_jobs([DAEMON,'snow-client-engine@' + str(self.m['uid']) + '.service']), 'Остались jobs новых служб.')
            try: self.repair_new_account()
            except (Failure,OSError,ValueError):
                self.m['account_repair_needed']=True
                self.save()
                print('Старый VPN будет восстановлен; перед повторной установкой проверьте engine account.',file=sys.stderr)
        if self.m['backup_ready']:
            for item in self.m['files']:
                self.restore_file(item)
        if self.m['control_ready']:
            for item in self.m['control_files']: self.restore_file(item)
        self.s.ctl('daemon-reload')
        # Masks did not remove legacy enable links. Restore exactly the previous running set.
        for unit in [self.m['engine'], 'sing-vpn.service', 'mega-vpn-rules.service', 'vpn-watchdog.service', 'mega-vpn-rules.timer']:
            if unit in self.m['units'] and self.m['states'][unit]['ActiveState'] == 'active':
                self.s.ctl('start', unit)
                need(self.s.props(unit)['ActiveState'] == 'active', 'Старая служба не восстановила active.')
        # Starting engine can activate an enabled but previously manually stopped network.
        for unit in reversed(self.m['units']):
            if self.m['states'][unit]['ActiveState'] != 'active' and not self.s.confirmed_stopped(unit):
                self.s.ctl('stop', unit)
        self.checkpoint('restored')
        self.verify_legacy()

    def verify_legacy(self):
        need(self.s.no_jobs(self.m['units']), 'Остались jobs после восстановления.')
        for unit in self.m['units']:
            need(self.s.props(unit)['UnitFileState']==self.m['states'][unit]['UnitFileState'], 'Изменилось исходное enable-состояние legacy; проверьте backup.')
            if self.m['states'][unit]['ActiveState']=='active':
                need(self.s.props(unit)['ActiveState']=='active', 'Старая служба не осталась active.')
            else: need(self.s.confirmed_stopped(unit), 'Восстановлен неверный набор активных служб.')
        if self.m['states'][self.m['engine']]['ActiveState']!='active' or self.m['states']['sing-vpn.service']['ActiveState']!='active':
            print('Исходное состояние старых служб восстановлено (VPN был выключен).', flush=True)
            return
        healthy = self.s.run(['/usr/local/lib/mega-vpn/vpn-ping.sh'], required=False, timeout=20).returncode == 0
        print('Старые службы восстановлены. ' + ('VPN-проверка прошла.' if healthy else 'VPN-проверка не прошла; см. закрытый operations.log.'), flush=True)
        need(healthy, 'Службы восстановлены, но старый VPN не подтвердил соединение.')


def build_and_delegate(args):
    need(os.geteuid() != 0, 'Install запускается обычным пользователем; Cargo не выполняется от root.')
    repo = Path(__file__).resolve().parents[2]
    need(args.replace_engine is not None, 'Укажите --replace-engine sing-box.service, подтверждая замену общего движка.')
    if args.binary:
        binary = args.binary.resolve(strict=True)
    else:
        subprocess.run(['cargo', 'build', '--locked', '--release'], cwd=repo, check=True)
        binary = repo/'target/release/snow-client'
    data_dir = args.data_dir or Path(os.environ.get('XDG_DATA_HOME') or (Path.home()/'.local/share'))/'snow-client'
    data_dir = data_dir.absolute()
    need(not any(c in str(data_dir) for c in '\n\r\0'), 'Некорректный путь профилей.')
    prefix = [str(binary), '--data-dir', str(data_dir)]
    profiles = json.loads(subprocess.check_output(prefix+['profiles', 'list']))
    if not any(p['selected'] for p in profiles):
        if len(profiles) == 1:
            print('Использую единственный сохранённый профиль.', flush=True)
            selected = profiles[0]
        elif profiles:
            raise Failure('Несколько профилей: выберите нужный через profiles select или TUI и повторите.')
        else:
            print('Добавьте профиль нового клиента. Ключ вводится скрыто.', flush=True)
            imported = subprocess.run(prefix+['profiles', 'import'], stdout=subprocess.PIPE, check=True)
            selected = json.loads(imported.stdout)
        subprocess.run(prefix+['profiles', 'select', selected['id'], str(selected['revision'])], check=True)
    os.execv('/usr/bin/sudo', ['sudo', '--', '/usr/bin/python3', '-I', str(Path(__file__).resolve()), '_install',
                         '--uid', str(os.getuid()), '--replace-engine', args.replace_engine,
                         '--legacy-netns', args.legacy_netns, '--data-dir', str(data_dir), '--binary', str(binary)])


def main():
    parser = argparse.ArgumentParser(description='Установка Snow Client / восстановление Mega VPN. Никаких URI в argv.')
    sub = parser.add_subparsers(dest='action', required=True)
    for action in ['install', '_install']:
        p = sub.add_parser(action)
        p.add_argument('--replace-engine', default='sing-box.service')
        p.add_argument('--legacy-netns', default='hy2-vpn')
        p.add_argument('--binary', type=Path)
        p.add_argument('--data-dir', type=Path)
        if action == '_install':
            p.add_argument('--uid', type=int, required=True)
    sub.add_parser('restore').add_argument('--backup', help='ID резервной точки; по умолчанию последняя')
    args = parser.parse_args()
    if args.action == 'install':
        build_and_delegate(args)
        return
    need(os.geteuid() == 0, 'Нужны административные права.')
    os.umask(0o077)
    secure_dir(BASE)
    secure_dir(BASE/'backups')
    lockfd = os.open(BASE/'lock', os.O_RDWR | os.O_CREAT | os.O_NOFOLLOW | os.O_NONBLOCK, 0o600)
    with os.fdopen(lockfd, 'r+b') as lock:
        meta=os.fstat(lock.fileno())
        need(stat.S_ISREG(meta.st_mode) and meta.st_uid==os.geteuid() and meta.st_nlink==1 and stat.S_IMODE(meta.st_mode)==0o600, 'Небезопасный migration lock.')
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        migration = Migration(System())
        if args.action == '_install':
            need(args.binary is not None and args.data_dir is not None, 'Неполный запрос установки.')
            sudo_uid = os.environ.get('SUDO_UID')
            need(sudo_uid is None or int(sudo_uid) == args.uid, 'Owner UID не совпадает с вызывающим пользователем.')
            for sig in [signal.SIGTERM, signal.SIGHUP]:
                signal.signal(sig, lambda *_: (_ for _ in ()).throw(Failure('Установка прервана.')))
            migration.install(args.uid, args.replace_engine, args.legacy_netns, args.data_dir, args.binary, Path(__file__).read_bytes())
        else:
            migration.load(args.backup)
            migration.rollback()


def report_error(error, action):
    # Never echo subprocess stdout/argv, parser documents, OS filenames or URI.
    if isinstance(error, Failure):
        detail = str(error)
    elif isinstance(error, KeyboardInterrupt):
        detail = 'Ввод или установка прерваны.'
    elif isinstance(error, json.JSONDecodeError):
        detail = 'Не удалось разобрать JSON-ответ клиента.' if action == 'install' else 'Не удалось разобрать JSON на текущем этапе.'
    elif isinstance(error, subprocess.CalledProcessError):
        detail = 'Команда подготовки завершилась с ошибкой.'
    elif isinstance(error, FileNotFoundError):
        detail = 'Не найден необходимый файл или программа.'
    else:
        detail = 'Не удалось завершить текущий этап.'
    if action == 'install':
        print('Установка не начата: ' + detail + ' Старые службы этим запуском не изменялись; backup не создавался.', file=sys.stderr)
    else:
        print('Операция не завершена: ' + detail + ' Если резервная точка создана, она находится в /var/lib/snow-client-migration/backups; подробности в закрытом operations.log. Откат: sudo /usr/local/sbin/snow-client-restore-old', file=sys.stderr)


if __name__ == '__main__':
    try:
        main()
    except (Failure, OSError, ValueError, KeyError, subprocess.SubprocessError, KeyboardInterrupt) as error:
        report_error(error, sys.argv[1] if len(sys.argv)>1 else '')
        sys.exit(1)
