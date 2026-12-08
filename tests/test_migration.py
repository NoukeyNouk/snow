"""No root, no subprocesses, no live services: filesystem + fake service manager."""
import contextlib
import hashlib
import importlib.util
import io
import json
import os
import pty
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

spec = importlib.util.spec_from_file_location('migration', Path(__file__).resolve().parents[1]/'scripts/deploy/migrate.py')
m = importlib.util.module_from_spec(spec)
spec.loader.exec_module(m)


class Fake(m.System):
    def __init__(self, root):
        super().__init__(root)
        self.states = {u:'active' for u in ['sing-box.service','sing-vpn.service','vpn-watchdog.service','mega-vpn-rules.timer']}
        self.states['mega-vpn-rules.service'] = 'inactive'
        self.fail = None
        self.probe_good = True
        self.commands = []
        self.account = None
        self.group = None
        self.user_active = False

    def engine_account(self):
        return self.account, self.group, [self.account] if self.account else [], [self.group] if self.group else []

    def props(self, unit):
        loaded = unit in self.states
        source = '/usr/local/lib/mega-vpn/'
        start = source + ('setup-netns.sh' if unit=='sing-vpn.service' else 'worker.sh')
        if unit=='sing-box.service':start='/usr/bin/sing-box run -C /etc/sing-box'
        if unit==m.DAEMON:start='/usr/local/lib/snow-client/snow-client daemon'
        p={'LoadState':'loaded' if loaded else 'not-found','ActiveState':self.states.get(unit,'inactive'),
           'UnitFileState':'static' if unit=='mega-vpn-rules.service' else 'enabled', 'ExecStart':start,
           'ExecStop': '{ path='+source+'teardown-netns.sh ; argv[]='+source+'teardown-netns.sh ; ignore_errors=no ; pid=0 ; }' if unit=='sing-vpn.service' else '',
           'ExecStopPost':'','KillMode':'control-group','ControlGroup':'','Requires':'sing-box.service' if unit=='sing-vpn.service' else '',
           'RequiredBy':'sing-vpn.service' if unit=='sing-box.service' else '', 'BoundBy':'','ConsistsOf':'','MainPID':'0','ControlPID':'0'}
        return p

    def ctl(self, *args, required=True):
        self.commands.append(('ctl',args))
        action=args[0]
        if action=='stop':
            if self.fail=='stop':self.fail=None;raise m.Failure('synthetic stop failure')
            self.states[args[1]]='inactive'
        elif action=='start':
            path=self.path('/etc/systemd/system/'+args[1])
            if path.is_symlink() and os.readlink(path)=='/dev/null':raise m.Failure('masked')
            self.states[args[1]]='active'
        elif action=='list-jobs':return subprocess.CompletedProcess(args,0,b'',b'')
        return subprocess.CompletedProcess(args,0,b'',b'')

    def run(self, args, required=True, timeout=120, env=None):
        self.commands.append(('run',tuple(args)))
        if args==['/usr/bin/sing-box','version']:return subprocess.CompletedProcess(args,0,b'sing-box version 1.14.8\nTags: with_gvisor,with_quic,with_utls\n',b'')
        if 'install' in args:
            self.account=['snow-client-engine','x','900','900','','/nonexistent','/usr/bin/nologin']
            self.group=['snow-client-engine','x','900','']
            self.path('/etc/snow-client').mkdir(exist_ok=True)
            if self.fail=='install':self.fail=None;raise m.Failure('synthetic partial useradd')
            m.durable(self.path('/etc/snow-client/engine-identity.json'),b'{"uid":900,"gid":900}')
            for unit in [m.DAEMON,'snow-client-engine@.service']:
                m.durable(self.path('/etc/systemd/system/'+unit),b'new unit\n',0o644)
            m.durable(self.path('/etc/systemd/user/'+m.USER_UNIT),b'new user unit\n',0o644)
            self.states[m.DAEMON]='inactive'
        if args==['/usr/local/lib/mega-vpn/vpn-ping.sh']:
            return subprocess.CompletedProcess(args,0 if self.probe_good else 1,b'',b'')
        return subprocess.CompletedProcess(args,0,b'',b'')

    def userctl(self, manifest, *args, required=True):
        if args[0]=='show':return subprocess.CompletedProcess(args,0,b'LoadState=not-found\nFragmentPath=\n',b'')
        self.user_active=args[0]=='enable'
        return subprocess.CompletedProcess(args,0,b'',b'')

    def client(self, manifest, *args, required=True):
        if self.fail=='connect':self.fail=None;raise m.Failure('synthetic new connect failure')
        return subprocess.CompletedProcess(args,0,b'{"status":{"phase":"ready"},"daemon":{"phase":"ready"}}',b'')

    def confirmed_stopped(self, unit, allow_uid=None):
        return self.states.get(unit,'inactive') in {'inactive','failed'}


class MigrationTests(unittest.TestCase):
    def setUp(self):
        self.tmp=tempfile.TemporaryDirectory()
        self.root=Path(self.tmp.name)/'root';self.root.mkdir()
        self.base=Path(self.tmp.name)/'state';self.base.mkdir(mode=0o700)
        (self.base/'backups').mkdir(mode=0o700)
        self.sys=Fake(self.root)
        for name in ['/etc/systemd/system','/etc/systemd/user','/usr/local/sbin','/usr/local/lib/mega-vpn',
                     '/etc/mega-vpn','/etc/sing-box','/run/netns','/run/user/'+str(os.getuid()),'/usr/bin']:
            self.sys.path(name).mkdir(parents=True,exist_ok=True)
        for name in ['sing-box','ip','nft','curl','loginctl','sysctl','useradd']:
            self.sys.path('/usr/bin/'+name).write_text('dependency')
        self.sys.path('/run/netns/hy2-vpn').write_text('handle')
        self.sys.path('/run/user/'+str(os.getuid())+'/bus').write_text('mock bus')
        self.old_stop=self.sys.path('/usr/local/lib/mega-vpn/teardown-netns.sh');self.old_stop.write_text('synthetic stop')
        self.hash_before=m.STOP_HASH;m.STOP_HASH=hashlib.sha256(self.old_stop.read_bytes()).hexdigest()
        for unit in self.sys.states:self.sys.path('/etc/systemd/system/'+unit).write_text('original '+unit)
        self.secret=self.sys.path('/etc/sing-box/config.json');self.secret.write_text('SYNTHETIC_LOCAL_ONLY_SECRET')
        self.secret.chmod(0o600)
        self.binary=Path(self.tmp.name)/'binary';self.binary.write_bytes(b'\x7fELFsynthetic');self.binary.chmod(0o700)
        self.tool=m.Migration(self.sys,self.base)
        self.output=io.StringIO()
        self.redirect=contextlib.redirect_stdout(self.output);self.redirect.__enter__()
        self.stderr=contextlib.redirect_stderr(self.output);self.stderr.__enter__()

    def tearDown(self):
        self.stderr.__exit__(None,None,None);self.redirect.__exit__(None,None,None)
        m.STOP_HASH=self.hash_before;self.tmp.cleanup()

    def install(self):
        self.tool.install(os.getuid(),'sing-box.service','hy2-vpn',Path('/synthetic/catalog'),self.binary,b'# standalone synthetic')

    def test_existing_srs_enables_split_before_connect(self):
        rules = self.sys.path('/var/lib/mega-vpn-rules')
        rules.mkdir(parents=True)
        for group in ('block', 'proxy', 'direct'):
            for kind in ('domain', 'ip'):
                (rules / (group + '-' + kind + '.srs')).write_bytes(b'synthetic')
        calls = []
        original = self.sys.client
        def client(manifest, *args, **kwargs):
            calls.append(args)
            return original(manifest, *args, **kwargs)
        self.sys.client = client
        self.install()
        self.assertLess(calls.index(('split', 'on')), calls.index(('connect',)))
        self.assertEqual(self.tool.m['stage'], 'new_active')

    def test_success_and_standalone_rollback_preserve_secret_and_original_state(self):
        self.install()
        self.assertEqual(self.tool.m['stage'],'new_active')
        self.assertTrue(self.sys.path('/etc/systemd/system/sing-box.service').is_symlink())
        self.assertNotIn('SYNTHETIC_LOCAL_ONLY_SECRET',self.output.getvalue())
        self.assertEqual(self.tool.directory.stat().st_mode&0o777,0o700)
        self.assertEqual((self.tool.directory/'manifest.json').stat().st_mode&0o777,0o600)
        self.secret.write_text('changed during trial')
        restored=m.Migration(self.sys,self.base);restored.load();restored.rollback()
        self.assertEqual(self.secret.read_text(),'SYNTHETIC_LOCAL_ONLY_SECRET')
        self.assertEqual(self.sys.states['sing-box.service'],'active')
        self.assertEqual(self.sys.states['mega-vpn-rules.service'],'inactive')
        self.assertEqual(restored.m['stage'],'restored')
        self.assertTrue(self.sys.path('/etc/systemd/system/'+m.DAEMON).is_symlink())
        restored.rollback()

    def test_failed_candidate_automatically_restores_old_and_repairs_owned_identity(self):
        for failure in ['install','connect']:
            with self.subTest(failure=failure):
                self.sys.fail=failure
                with self.assertRaises(m.Failure):self.install()
                self.assertEqual(self.tool.m['stage'],'restored')
                self.assertEqual(self.sys.states['sing-box.service'],'active')
                self.assertTrue(self.sys.path('/etc/snow-client/engine-identity.json').exists())

    def test_pre_candidate_stop_failure_does_not_touch_snow(self):
        self.sys.fail='stop'
        with self.assertRaises(m.Failure):self.install()
        self.assertFalse(self.tool.m['new_touched'])
        self.assertFalse(self.sys.path('/etc/systemd/user/'+m.USER_UNIT).exists())
        self.assertFalse(self.sys.path('/etc/systemd/system/'+m.DAEMON).exists())
        self.assertEqual(self.sys.states['sing-box.service'],'active')

    def test_unknown_snow_install_is_rejected_before_old_stop(self):
        self.sys.path('/etc/systemd/user/'+m.USER_UNIT).write_text('another user unit')
        with self.assertRaises(m.Failure):self.install()
        self.assertFalse(any(c[0]=='ctl' and c[1][0]=='stop' for c in self.sys.commands))

    def test_additional_legacy_stop_post_is_rejected(self):
        original=self.sys.props
        def props(unit):
            p=original(unit)
            if unit=='sing-vpn.service':p['ExecStopPost']='unsafe extra'
            return p
        self.sys.props=props
        with self.assertRaises(m.Failure):self.install()
        self.assertEqual(self.sys.states['sing-box.service'],'active')

    def test_failed_old_health_is_rechecked_on_repeated_rollback(self):
        self.install();self.sys.probe_good=False
        with self.assertRaises(m.Failure):self.tool.rollback()
        with self.assertRaises(m.Failure):self.tool.rollback()
        self.sys.probe_good=True;self.tool.rollback()

    def test_original_inactive_engine_does_not_claim_or_require_a_connection(self):
        self.sys.states['sing-box.service']='inactive';self.sys.states['sing-vpn.service']='inactive';self.sys.probe_good=False
        self.install();self.tool.rollback()
        self.assertEqual(self.sys.states['sing-box.service'],'inactive')

    def test_resolver_symlink_rejected_without_truncating_target(self):
        parent=self.sys.path('/etc/netns/hy2-vpn');parent.mkdir(parents=True)
        target=parent/'actual';target.write_text('DNS untouched')
        (parent/'resolv.conf').symlink_to('actual')
        with self.assertRaises(m.Failure):self.install()
        self.assertEqual(target.read_text(),'DNS untouched')

    def test_resolver_restoration_keeps_existing_inode(self):
        parent=self.sys.path('/etc/netns/hy2-vpn');parent.mkdir(parents=True)
        dns=parent/'resolv.conf';dns.write_text('old DNS');inode=dns.stat().st_ino
        self.install();dns.write_text('new DNS');self.tool.rollback()
        self.assertEqual(dns.stat().st_ino,inode);self.assertEqual(dns.read_text(),'old DNS')

    def test_backup_corruption_does_not_start_old_transport(self):
        self.install()
        entry=next(x for x in self.tool.m['files'] if x['path']=='/etc/sing-box')
        (self.tool.directory/'files'/entry['key']/'config.json').write_text('corrupt')
        with self.assertRaises(m.Failure):self.tool.rollback()
        self.assertEqual(self.sys.states['sing-box.service'],'inactive')

    def test_payload_backup_failure_restores_unit_files_before_restart(self):
        original=self.tool.snapshot
        def snapshot(path):
            if path=='/etc/sing-box':raise m.Failure('copy interrupted')
            return original(path)
        self.tool.snapshot=snapshot
        with self.assertRaises(m.Failure):self.install()
        self.assertEqual(self.sys.states['sing-box.service'],'active')
        self.assertFalse(self.sys.path('/etc/systemd/system/sing-vpn.service').is_symlink())
        self.assertFalse(self.tool.m['new_touched'])

    def test_two_execstop_commands_are_rejected_before_mask(self):
        original=self.sys.props
        def props(unit):
            p=original(unit)
            if unit=='sing-vpn.service':p['ExecStop']+=' { path=/usr/bin/false ; argv[]=/usr/bin/false ; }'
            return p
        self.sys.props=props
        with self.assertRaises(m.Failure):self.install()
        self.assertFalse(self.sys.path('/etc/systemd/system/sing-vpn.service').is_symlink())

    def test_runtime_enable_state_is_rejected(self):
        original=self.sys.props
        def props(unit):
            p=original(unit)
            if unit=='sing-vpn.service':p['UnitFileState']='enabled-runtime'
            return p
        self.sys.props=props
        with self.assertRaises(m.Failure):self.install()
        self.assertEqual(self.sys.states['sing-box.service'],'active')

    def test_queued_jobs_prevent_candidate_install(self):
        self.sys.no_jobs=lambda units:False
        with self.assertRaises(m.Failure):self.install()
        self.assertFalse(self.tool.m['new_touched'])
        self.assertFalse(any(c[0]=='run' and 'install' in c[1] for c in self.sys.commands))

    def test_engine_dependency_must_not_revive_originally_stopped_network(self):
        self.sys.states['sing-vpn.service']='inactive'
        original=self.sys.ctl
        def ctl(*args,**kw):
            result=original(*args,**kw)
            if args==('start','sing-box.service'):self.sys.states['sing-vpn.service']='active'
            return result
        self.sys.ctl=ctl
        self.install();self.tool.rollback()
        self.assertEqual(self.sys.states['sing-vpn.service'],'inactive')

    def test_manifest_cannot_restore_an_arbitrary_root_path(self):
        self.install()
        self.tool.m['files'][0]['path']='/etc/another-application'
        self.tool.save()
        with self.assertRaises(m.Failure):m.Migration(self.sys,self.base).load()

    def test_run_vpn_switches_to_new_and_returns_to_original_link(self):
        folder=self.sys.path('/usr/local/bin');folder.mkdir(exist_ok=True)
        launcher=folder/'run-vpn';launcher.symlink_to('/usr/local/lib/mega-vpn/run-vpn.sh')
        self.install()
        self.assertFalse(launcher.is_symlink());self.assertIn('snow-client launch',launcher.read_text())
        self.tool.rollback()
        self.assertTrue(launcher.is_symlink());self.assertEqual(os.readlink(launcher),'/usr/local/lib/mega-vpn/run-vpn.sh')


class ErrorMessageTests(unittest.TestCase):
    def test_administrative_command_has_no_interactive_stdin(self):
        master,slave=pty.openpty();saved=os.dup(0)
        try:
            os.dup2(slave,0)
            result=m.System().run([sys.executable,'-c','import sys; tty=sys.stdin.isatty(); print(tty); print(-1 if tty else len(sys.stdin.read()))'])
        finally:
            os.dup2(saved,0);os.close(saved);os.close(master);os.close(slave)
        self.assertEqual(result.stdout,b'False\n0\n')

    def test_legacy_stop_accepts_exact_bash_wrapper(self):
        path='/usr/local/lib/mega-vpn/teardown-netns.sh'
        self.assertTrue(m.valid_legacy_stop('{ path=/usr/bin/bash ; argv[]=/usr/bin/bash '+path+' ; ignore_errors=no ; }'))
        self.assertTrue(m.valid_legacy_stop('{ path='+path+' ; argv[]='+path+' ; }'))
        for args in ['/usr/bin/bash -c '+path, '/usr/bin/bash '+path+' --delete', '/usr/bin/bash '+path+' extra']:
            self.assertFalse(m.valid_legacy_stop('{ path=/usr/bin/bash ; argv[]='+args+' ; }'))

    def test_profile_setup_failure_does_not_claim_a_backup_or_rollback(self):
        stream=io.StringIO()
        with contextlib.redirect_stderr(stream):
            m.report_error(json.JSONDecodeError('synthetic parser error','SYNTHETIC_PRIVATE_URI',0),'install')
        message=stream.getvalue()
        self.assertIn('JSON',message)
        self.assertIn('Старые службы этим запуском не изменялись',message)
        self.assertNotIn('/var/lib/',message)
        self.assertNotIn('sudo',message)
        self.assertNotIn('SYNTHETIC_PRIVATE_URI',message)

    def test_subprocess_failure_never_prints_command_or_captured_secrets(self):
        stream=io.StringIO()
        error=subprocess.CalledProcessError(1,['SYNTHETIC_PRIVATE_ARG'],output=b'SYNTHETIC_PRIVATE_OUTPUT',stderr=b'SYNTHETIC_PRIVATE_ERROR')
        with contextlib.redirect_stderr(stream):m.report_error(error,'install')
        self.assertNotIn('SYNTHETIC_PRIVATE',stream.getvalue())
        self.assertIn('Команда подготовки',stream.getvalue())


if __name__=='__main__':unittest.main()
