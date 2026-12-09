//! Fixed Linux operations; nothing here is executed by ordinary offline tests.
use super::{
    Backend, CONTROL_DIR, Controller, Foreground, Phase, ProfileRef, Stage, Status, launch_io,
    read_status, serve_stream,
};
use crate::{backend, error::Error, model::Profile, store::Store};
use serde::{Deserialize, Serialize};
use std::{
    ffi::CString,
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    os::{
        fd::{AsRawFd, OwnedFd},
        unix::{
            fs::{FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt},
            net::UnixListener,
            process::{CommandExt, ExitStatusExt},
        },
    },
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};
use uuid::Uuid;

#[derive(Clone)]
pub struct Account {
    pub uid: u32,
    pub gid: u32,
    pub name: String,
    pub home: String,
    pub shell: String,
    pub groups: Vec<u32>,
}
impl Account {
    pub fn by_uid(uid: u32) -> Result<Self, Error> {
        Self::find(|parts| parts[2].parse::<u32>().ok() == Some(uid))
    }
    pub fn by_name(name: &str) -> Result<Self, Error> {
        Self::find(|parts| parts[0] == name)
    }
    fn find(predicate: impl Fn(&[&str]) -> bool) -> Result<Self, Error> {
        let data = fs::read_to_string("/etc/passwd").map_err(|_| Error::PermissionDenied)?;
        for line in data.lines() {
            let p: Vec<_> = line.split(':').collect();
            if p.len() == 7 && predicate(&p) {
                let uid = p[2].parse().map_err(|_| Error::PermissionDenied)?;
                let gid = p[3].parse().map_err(|_| Error::PermissionDenied)?;
                if uid == 0 || !p[5].starts_with('/') {
                    return Err(Error::PermissionDenied);
                }
                let mut groups = vec![gid];
                for group in fs::read_to_string("/etc/group")
                    .map_err(|_| Error::PermissionDenied)?
                    .lines()
                {
                    let fields: Vec<_> = group.split(':').collect();
                    if fields.len() == 4
                        && fields[3].split(',').any(|member| member == p[0])
                        && let Ok(gid) = fields[2].parse()
                    {
                        groups.push(gid);
                    }
                }
                groups.sort_unstable();
                groups.dedup();
                if groups.len() > 256 {
                    return Err(Error::Limit);
                }
                return Ok(Self {
                    uid,
                    gid,
                    name: p[0].into(),
                    home: p[5].into(),
                    shell: p[6].into(),
                    groups,
                });
            }
        }
        Err(Error::PermissionDenied)
    }
}

/// Bounded commands, fixed executables, no shell, inherited environment or logs.
fn command(
    program: &str,
    args: &[&str],
    input: Option<&[u8]>,
    capture: bool,
    timeout: Duration,
) -> Result<(bool, Vec<u8>), Stage> {
    let mut cmd = Command::new(program);
    cmd.args(args)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("LANG", "C")
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(if capture {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stderr(Stdio::null());
    execute(cmd, input, timeout)
}
fn execute(
    mut cmd: Command,
    input: Option<&[u8]>,
    timeout: Duration,
) -> Result<(bool, Vec<u8>), Stage> {
    let mut child = cmd.spawn().map_err(|_| Stage::Engine)?;
    if let Some(input) = input
        && child
            .stdin
            .take()
            .ok_or(Stage::Engine)?
            .write_all(input)
            .is_err()
    {
        let _ = child.kill();
        let _ = child.wait();
        return Err(Stage::Engine);
    }
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let mut output = vec![];
                if let Some(stdout) = child.stdout.take() {
                    stdout
                        .take(8193)
                        .read_to_end(&mut output)
                        .map_err(|_| Stage::Engine)?;
                }
                if output.len() > 8192 {
                    return Err(Stage::Engine);
                }
                return Ok((status.success(), output));
            }
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(30)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(Stage::Engine);
            }
        }
    }
}
fn run(program: &str, args: &[&str], stage: Stage) -> Result<(), Stage> {
    if command(program, args, None, false, Duration::from_secs(8))
        .map_err(|_| stage)?
        .0
    {
        Ok(())
    } else {
        Err(stage)
    }
}
fn text(program: &str, args: &[&str]) -> Option<String> {
    let (ok, bytes) = command(program, args, None, true, Duration::from_secs(3)).ok()?;
    if ok {
        String::from_utf8(bytes).ok()
    } else {
        None
    }
}
fn eligible_session(data: &str, uid: u32) -> bool {
    let properties: std::collections::HashMap<_, _> =
        data.lines().filter_map(|l| l.split_once('=')).collect();
    matches!(properties.get("State"), Some(&"active" | &"online"))
        && matches!(
            properties.get("Class"),
            Some(&"user" | &"user-early" | &"user-light" | &"user-early-light")
        )
        && properties.get("User").and_then(|s| s.parse::<u32>().ok()) == Some(uid)
}
fn login_sessions(uid: u32) -> Result<Vec<String>, Stage> {
    let deadline = Instant::now() + Duration::from_secs(3);
    let (ok, data) = command(
        "/usr/bin/loginctl",
        &[
            "show-user",
            &uid.to_string(),
            "--property=Sessions",
            "--value",
        ],
        None,
        true,
        Duration::from_secs(3),
    )?;
    if !ok {
        return Err(Stage::Login);
    }
    let data = String::from_utf8(data).map_err(|_| Stage::Login)?;
    let ids: Vec<_> = data.split_whitespace().collect();
    if ids.len() > 32 {
        return Err(Stage::Login);
    }
    let mut result = Vec::new();
    for id in ids {
        if id.len() > 64 || !id.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_') {
            return Err(Stage::Login);
        }
        let remaining = deadline
            .checked_duration_since(Instant::now())
            .ok_or(Stage::Login)?;
        let (ok, data) = command(
            "/usr/bin/loginctl",
            &[
                "show-session",
                id,
                "--property=State",
                "--property=Class",
                "--property=User",
                "--property=TimestampMonotonic",
            ],
            None,
            true,
            remaining,
        )?;
        if !ok {
            return Err(Stage::Login);
        }
        let data = String::from_utf8(data).map_err(|_| Stage::Login)?;
        if eligible_session(&data, uid) {
            let timestamp = data
                .lines()
                .find_map(|l| l.strip_prefix("TimestampMonotonic="))
                .ok_or(Stage::Login)?;
            if timestamp.parse::<u64>().is_err() {
                return Err(Stage::Login);
            }
            // Include boot id and creation time so ID reuse/reboot cannot preserve a stop latch.
            let boot =
                fs::read_to_string("/proc/sys/kernel/random/boot_id").map_err(|_| Stage::Login)?;
            result.push(format!("{}:{id}:{timestamp}", boot.trim()));
        }
    }
    Ok(result)
}
pub fn logged_in(uid: u32) -> bool {
    login_sessions(uid).is_ok_and(|s| !s.is_empty())
}

pub(crate) fn atomic(path: &Path, bytes: &[u8], mode: u32) -> Result<(), Error> {
    let parent = path.parent().ok_or(Error::UnsafeStorage)?;
    let temp = parent.join(format!(".write-{}.tmp", Uuid::new_v4()));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(&temp)
        .map_err(|_| Error::Storage)?;
    let result = (|| {
        file.set_permissions(fs::Permissions::from_mode(mode))
            .map_err(|_| Error::Storage)?;
        file.write_all(bytes)
            .and_then(|_| file.sync_all())
            .map_err(|_| Error::Storage)?;
        fs::rename(&temp, path).map_err(|_| Error::Storage)?;
        File::open(parent)
            .and_then(|f| f.sync_all())
            .map_err(|_| Error::CommitUncertain)
    })();
    let _ = fs::remove_file(temp);
    result
}

fn is_netns(file: &File) -> Result<bool, Stage> {
    let mut info = std::mem::MaybeUninit::<libc::statfs>::uninit();
    // SAFETY: valid FD and writable statfs output.
    if unsafe { libc::fstatfs(file.as_raw_fd(), info.as_mut_ptr()) } != 0 {
        return Err(Stage::Ownership);
    }
    if unsafe { info.assume_init() }.f_type != 0x6e736673 {
        return Ok(false);
    }
    // NS_GET_NSTYPE (_IO(0xb7, 3)) returns the CLONE_NEW* namespace type.
    Ok(unsafe { libc::ioctl(file.as_raw_fd(), 0xb703) } == libc::CLONE_NEWNET)
}
// SAFETY: called only after fork; only libc syscalls, no path from the owner.
fn bind_dns(resolver: &File) -> std::io::Result<()> {
    // A proc-fd bind after unshare refers to a mount in the OLD mount namespace
    // and is rejected with EINVAL. Clone the validated file into a detached mount
    // before unshare, then attach it in the child's private mount namespace.
    // Linux >= 5.2; no pathname fallback and no directory-wide /etc/netns mounts.
    let tree = unsafe {
        libc::syscall(
            libc::SYS_open_tree,
            resolver.as_raw_fd(),
            c"".as_ptr(),
            1_u32 | libc::O_CLOEXEC as u32 | libc::AT_EMPTY_PATH as u32,
        )
    };
    if tree < 0 {
        return Err(std::io::Error::last_os_error());
    }
    let result = (|| {
        unsafe {
            if libc::unshare(libc::CLONE_NEWNS) != 0
                || libc::mount(
                    std::ptr::null(),
                    c"/".as_ptr(),
                    std::ptr::null(),
                    libc::MS_REC | libc::MS_PRIVATE,
                    std::ptr::null(),
                ) != 0
                || libc::syscall(
                    libc::SYS_move_mount,
                    tree as libc::c_int,
                    c"".as_ptr(),
                    libc::AT_FDCWD,
                    c"/etc/resolv.conf".as_ptr(),
                    0x04_u32 | 0x10_u32,
                ) != 0
            {
                return Err(std::io::Error::last_os_error());
            }
        }
        Ok(())
    })();
    unsafe {
        libc::close(tree as libc::c_int);
    }
    result
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct NamespaceOwner {
    uid: u32,
    name: String,
    device: Option<u64>,
    inode: Option<u64>,
}
fn read_private<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T, Error> {
    let f = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .map_err(|_| Error::UnsafeStorage)?;
    let m = f.metadata().map_err(|_| Error::UnsafeStorage)?;
    if !m.is_file() || m.uid() != 0 || m.nlink() != 1 || m.mode() & 0o7777 != 0o600 {
        return Err(Error::UnsafeStorage);
    }
    let mut data = vec![];
    f.take(4097)
        .read_to_end(&mut data)
        .map_err(|_| Error::UnsafeStorage)?;
    if data.len() > 4096 {
        return Err(Error::UnsafeStorage);
    }
    serde_json::from_slice(&data).map_err(|_| Error::UnsafeStorage)
}

struct App {
    child: Child,
    completion: Option<OwnedFd>,
}

impl App {
    fn new(child: Child, completion: Option<OwnedFd>) -> Self {
        let completion = completion.filter(|fd| launch_io::report_pid(fd, child.id()).is_ok());
        Self { child, completion }
    }

    fn running(&mut self) -> bool {
        match self.child.try_wait() {
            Ok(None) => true,
            Ok(Some(status)) => {
                if let Some(fd) = &self.completion {
                    let code = status
                        .code()
                        .or_else(|| status.signal().map(|signal| 128 + signal));
                    if let Some(code) = code {
                        launch_io::report_exit(fd, code as u8);
                    }
                }
                false
            }
            Err(_) => false,
        }
    }
}

pub struct LinuxBackend {
    owner: Account,
    namespace: String,
    root: PathBuf,
    private: PathBuf,
    apps: Vec<App>,
    launching: Option<thread::JoinHandle<()>>,
    last_logged: Option<(Phase, Option<Stage>)>,
    remote_probe_enabled: bool,
}
impl LinuxBackend {
    fn validate_split_rules(&self) -> Result<(), Stage> {
        let legacy_uid = Account::by_name("sing-box").ok().map(|a| a.uid);
        let trusted = |m: &fs::Metadata| {
            (m.uid() == 0 || Some(m.uid()) == legacy_uid)
                && m.uid() != self.owner.uid
                && m.mode() & 0o022 == 0
        };
        for parent in ["/var", "/var/lib"] {
            let m = fs::symlink_metadata(parent).map_err(|_| Stage::Config)?;
            if !m.is_dir() || m.uid() != 0 || m.mode() & 0o022 != 0 {
                return Err(Stage::Config);
            }
        }
        let directory = Path::new(backend::LEGACY_RULE_DIR);
        let m = fs::symlink_metadata(directory).map_err(|_| Stage::Config)?;
        if !m.is_dir() || !trusted(&m) || m.mode() & 0o005 != 0o005 {
            return Err(Stage::Config);
        }
        for group in backend::RULE_GROUPS {
            for kind in backend::RULE_KINDS {
                let m = fs::symlink_metadata(directory.join(format!("{group}-{kind}.srs")))
                    .map_err(|_| Stage::Config)?;
                if !m.is_file() || !trusted(&m) || m.nlink() != 1 || m.mode() & 0o004 == 0 {
                    return Err(Stage::Config);
                }
            }
        }
        Ok(())
    }

    pub fn new(uid: u32) -> Result<Self, Error> {
        // SAFETY: geteuid has no arguments and does not mutate credentials.
        if unsafe { libc::geteuid() } != 0 || uid == 0 {
            return Err(Error::PermissionDenied);
        }
        let owner = Account::by_uid(uid)?;
        if crate::install::engine_account()?.uid == uid {
            return Err(Error::PermissionDenied);
        }
        let root = PathBuf::from(CONTROL_DIR);
        match fs::create_dir(&root) {
            Ok(()) => fs::set_permissions(&root, fs::Permissions::from_mode(0o755))
                .map_err(|_| Error::Storage)?,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => (),
            Err(_) => return Err(Error::Storage),
        }
        let meta = fs::symlink_metadata(&root).map_err(|_| Error::UnsafeStorage)?;
        if !meta.is_dir() || meta.uid() != 0 || meta.mode() & 0o022 != 0 {
            return Err(Error::UnsafeStorage);
        }
        let private = root.join("state");
        Store::open(&private)?;
        let namespace = match fs::symlink_metadata(private.join("namespace.json")) {
            Ok(_) => {
                let record: NamespaceOwner = read_private(&private.join("namespace.json"))?;
                let prefix = format!("snow-{uid}-");
                if record.uid != uid
                    || !record.name.starts_with(&prefix)
                    || Uuid::parse_str(&record.name[prefix.len()..]).is_err()
                    || record.device.is_some() != record.inode.is_some()
                {
                    return Err(Error::UnsafeStorage);
                }
                record.name
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                format!("snow-{uid}-{}", Uuid::new_v4())
            }
            Err(_) => return Err(Error::UnsafeStorage),
        };

        let remote_probe_enabled =
            std::env::var_os("SNOW_CLIENT_DISABLE_PROBE").is_none_or(|value| value != "1");
        if !remote_probe_enabled {
            eprintln!("snow-client remote_probe=disabled; remote connectivity is not verified");
        }
        Ok(Self {
            owner,
            namespace,
            root,
            private,
            apps: vec![],
            launching: None,
            last_logged: None,
            remote_probe_enabled,
        })
    }
    pub fn pins(&self) -> Result<Vec<ProfileRef>, Error> {
        match fs::symlink_metadata(self.root.join("status.json")) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(vec![]),
            Err(_) => Err(Error::UnsafeStorage),
            Ok(_) => Ok(read_status(&self.root.join("status.json"))?.pinned),
        }
    }
    fn ns(&self) -> String {
        self.namespace.clone()
    }
    fn tun(&self) -> String {
        backend::interface(self.owner.uid)
    }
    fn unit(&self) -> String {
        backend::engine_unit(self.owner.uid)
    }
    fn marker(&self) -> PathBuf {
        self.private.join("namespace.json")
    }
    fn ns_path(&self) -> PathBuf {
        Path::new("/run/netns").join(self.ns())
    }
    fn namespace_owned(&self) -> Result<bool, Stage> {
        let record = match fs::symlink_metadata(self.marker()) {
            Ok(_) => {
                Some(read_private::<NamespaceOwner>(&self.marker()).map_err(|_| Stage::Ownership)?)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(_) => return Err(Stage::Ownership),
        };
        let meta = match fs::symlink_metadata(self.ns_path()) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return if record.as_ref().is_some_and(|r| r.device.is_some()) {
                    Err(Stage::Ownership)
                } else {
                    Ok(false)
                };
            }
            Err(_) => return Err(Stage::Ownership),
        };
        let record = record.ok_or(Stage::Ownership)?;
        if record.uid != self.owner.uid
            || record.name != self.ns()
            || !meta.is_file()
            || meta.uid() != 0
        {
            return Err(Stage::Ownership);
        }
        let handle = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(self.ns_path())
            .map_err(|_| Stage::Ownership)?;
        let actual = handle.metadata().map_err(|_| Stage::Ownership)?;
        if actual.dev() != meta.dev() || actual.ino() != meta.ino() {
            return Err(Stage::Ownership);
        }
        if record.device.is_none() {
            // Durable intent reserves a random root-only name BEFORE ip netns add.
            // A crash before the bind can leave only its empty backing file.
            if !is_netns(&handle)? {
                if meta.nlink() != 1 || meta.len() != 0 {
                    return Err(Stage::Ownership);
                }
                fs::remove_file(self.ns_path()).map_err(|_| Stage::Ownership)?;
                return Ok(false);
            }
            if self.interfaces_with(&handle)?.iter().any(|n| n != "lo") {
                return Err(Stage::Ownership);
            }
            self.write_marker(Some((meta.dev(), meta.ino())))?;
            return Ok(true);
        }
        if !is_netns(&handle)?
            || record.device != Some(meta.dev())
            || record.inode != Some(meta.ino())
        {
            return Err(Stage::Ownership);
        }
        Ok(true)
    }
    fn write_marker(&self, identity: Option<(u64, u64)>) -> Result<(), Stage> {
        let record = NamespaceOwner {
            uid: self.owner.uid,
            name: self.ns(),
            device: identity.map(|i| i.0),
            inode: identity.map(|i| i.1),
        };
        atomic(
            &self.marker(),
            &serde_json::to_vec(&record).map_err(|_| Stage::Ownership)?,
            0o600,
        )
        .map_err(|_| Stage::Ownership)
    }
    fn create_namespace(&self) -> Result<(), Stage> {
        if !self.namespace_owned()? {
            self.write_marker(None)?;
            run(
                "/usr/bin/ip",
                &["netns", "add", &self.ns()],
                Stage::Namespace,
            )?;
            // Reconcile the same intent path as after an interrupted add.
            if !self.namespace_owned()? {
                return Err(Stage::Namespace);
            }
        }
        Ok(())
    }
    fn namespace_file(&self) -> Result<File, Stage> {
        if !self.namespace_owned()? {
            return Err(Stage::Ownership);
        }
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW)
            .open(self.ns_path())
            .map_err(|_| Stage::Ownership)?;
        let meta = file.metadata().map_err(|_| Stage::Ownership)?;
        let path_meta = fs::symlink_metadata(self.ns_path()).map_err(|_| Stage::Ownership)?;
        if meta.dev() != path_meta.dev() || meta.ino() != path_meta.ino() || !is_netns(&file)? {
            return Err(Stage::Ownership);
        }
        Ok(file)
    }
    fn dns_file(&self) -> Result<File, Stage> {
        for (path, mode) in [
            (PathBuf::from("/etc/netns"), None),
            (PathBuf::from("/etc/netns").join(self.ns()), Some(0o700)),
        ] {
            let m = fs::symlink_metadata(path).map_err(|_| Stage::Ownership)?;
            if !m.is_dir()
                || m.uid() != 0
                || m.mode() & 0o022 != 0
                || mode.is_some_and(|mode| m.mode() & 0o7777 != mode)
            {
                return Err(Stage::Ownership);
            }
        }
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(Path::new("/etc/netns").join(self.ns()).join("resolv.conf"))
            .map_err(|_| Stage::Ownership)?;
        let m = file.metadata().map_err(|_| Stage::Ownership)?;
        if !m.is_file() || m.uid() != 0 || m.nlink() != 1 || m.mode() & 0o7777 != 0o644 {
            return Err(Stage::Ownership);
        }
        Ok(file)
    }
    fn ns_command(
        &self,
        program: &str,
        args: &[&str],
        input: Option<&[u8]>,
        capture: bool,
        dns: bool,
        timeout: Duration,
    ) -> Result<(bool, Vec<u8>), Stage> {
        let ns = self.namespace_file()?;
        let resolver = if dns { Some(self.dns_file()?) } else { None };
        let mut cmd = Command::new(program);
        cmd.args(args)
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("LANG", "C")
            .stdin(if input.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(if capture {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stderr(Stdio::null());
        // SAFETY: child-local syscalls only, captured files keep validated FDs alive.
        unsafe {
            cmd.pre_exec(move || {
                if libc::setns(ns.as_raw_fd(), libc::CLONE_NEWNET) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                if let Some(resolver) = &resolver {
                    bind_dns(resolver)?;
                }
                Ok(())
            });
        }
        execute(cmd, input, timeout)
    }
    fn ns_run(&self, args: &[&str]) -> Result<(), Stage> {
        if self
            .ns_command(
                args[0],
                &args[1..],
                None,
                false,
                false,
                Duration::from_secs(3),
            )?
            .0
        {
            Ok(())
        } else {
            Err(Stage::Namespace)
        }
    }
    fn nft(&self, script: &str) -> Result<(), Stage> {
        if self
            .ns_command(
                "/usr/bin/nft",
                &["-f", "-"],
                Some(script.as_bytes()),
                false,
                false,
                Duration::from_secs(3),
            )
            .map_err(|_| Stage::Firewall)?
            .0
        {
            Ok(())
        } else {
            Err(Stage::Firewall)
        }
    }
    fn interfaces(&self) -> Result<Vec<String>, Stage> {
        self.interfaces_with(&self.namespace_file()?)
    }
    fn interfaces_with(&self, namespace: &File) -> Result<Vec<String>, Stage> {
        // Pending creation already validated this handle before checking lo.
        // Do not use ip -n: it performs the same implicit /etc/netns mounts as exec.
        let namespace = namespace.try_clone().map_err(|_| Stage::Ownership)?;
        let mut cmd = Command::new("/usr/bin/ip");
        cmd.args(["-j", "link", "show"])
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("LANG", "C")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        // SAFETY: only setns on a validated, owned handle before exec.
        unsafe {
            cmd.pre_exec(move || {
                if libc::setns(namespace.as_raw_fd(), libc::CLONE_NEWNET) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let (ok, data) =
            execute(cmd, None, Duration::from_secs(3)).map_err(|_| Stage::Ownership)?;
        if !ok {
            return Err(Stage::Ownership);
        }
        let data = String::from_utf8(data).map_err(|_| Stage::Ownership)?;
        let rows: Vec<serde_json::Value> =
            serde_json::from_str(&data).map_err(|_| Stage::Ownership)?;
        rows.into_iter()
            .map(|row| {
                row["ifname"]
                    .as_str()
                    .map(str::to_owned)
                    .ok_or(Stage::Ownership)
            })
            .collect()
    }
    fn stopped(&self) -> Result<(), Stage> {
        run("/usr/bin/systemctl", &["stop", &self.unit()], Stage::Stop)?;
        match text(
            "/usr/bin/systemctl",
            &["show", &self.unit(), "--property=ActiveState", "--value"],
        )
        .as_deref()
        .map(str::trim)
        {
            Some("inactive" | "failed") => {
                for property in ["MainPID", "ControlPID"] {
                    if text(
                        "/usr/bin/systemctl",
                        &[
                            "show",
                            &self.unit(),
                            &format!("--property={property}"),
                            "--value",
                        ],
                    )
                    .is_none_or(|s| s.trim() != "0")
                    {
                        return Err(Stage::Stop);
                    }
                }
                Ok(())
            }
            _ => Err(Stage::Stop),
        }
    }
    fn resolver(&self) -> Result<(), Stage> {
        let parent = PathBuf::from("/etc/netns");
        match fs::create_dir(&parent) {
            Ok(()) => (),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => (),
            Err(_) => return Err(Stage::Namespace),
        }
        let meta = fs::symlink_metadata(&parent).map_err(|_| Stage::Ownership)?;
        if !meta.is_dir() || meta.uid() != 0 || meta.mode() & 0o022 != 0 {
            return Err(Stage::Ownership);
        }
        let path = parent.join(self.ns());
        Store::open(&path).map_err(|_| Stage::Ownership)?;
        let file = path.join("resolv.conf");
        let mut opts = OpenOptions::new();
        opts.write(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
        let mut f = match opts.open(&file) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let f = opts
                    .create_new(true)
                    .mode(0o644)
                    .open(&file)
                    .map_err(|_| Stage::Namespace)?;
                f.set_permissions(fs::Permissions::from_mode(0o644))
                    .map_err(|_| Stage::Namespace)?;
                f
            }
            Err(_) => return Err(Stage::Namespace),
        };
        let meta = f.metadata().map_err(|_| Stage::Ownership)?;
        if !meta.is_file() || meta.uid() != 0 || meta.nlink() != 1 || meta.mode() & 0o7777 != 0o644
        {
            return Err(Stage::Ownership);
        }
        // Preserve the inode retained by previous ip-netns-exec bind mounts.
        f.set_len(0)
            .and_then(|_| f.write_all(b"nameserver 9.9.9.9\nnameserver 1.1.1.1\n"))
            .and_then(|_| f.sync_all())
            .map_err(|_| Stage::Namespace)
    }
}

impl Backend for LinuxBackend {
    fn maintain(&mut self) {
        if self.launching.as_ref().is_some_and(|w| w.is_finished()) {
            let _ = self.launching.take().unwrap().join();
        }
        self.apps.retain_mut(App::running);
    }
    fn namespace(&self) -> Option<String> {
        Some(self.ns())
    }
    fn owner_present(&mut self) -> bool {
        logged_in(self.owner.uid)
    }
    fn sessions(&mut self) -> Result<Vec<String>, Stage> {
        login_sessions(self.owner.uid)
    }

    fn prepare(&mut self, profile: &Profile) -> Result<(), Stage> {
        self.create_namespace()?;
        if self.interfaces()?.iter().any(|name| name != "lo") {
            return Err(Stage::Ownership);
        }
        let exists = self
            .ns_command(
                "/usr/bin/nft",
                &["list", "table", "inet", "snow_client"],
                None,
                false,
                false,
                Duration::from_secs(3),
            )
            .map_err(|_| Stage::Firewall)?
            .0;
        let script = format!(
            "{}{}",
            if exists {
                "delete table inet snow_client\n"
            } else {
                ""
            },
            backend::firewall(self.owner.uid)
        );
        self.nft(&script)?;
        self.ns_run(&[
            "/usr/bin/sysctl",
            "-q",
            "-w",
            "net.ipv6.conf.all.disable_ipv6=1",
        ])?;
        self.ns_run(&["/usr/bin/ip", "link", "set", "lo", "up"])?;
        self.resolver()?;
        if profile.split_routing {
            self.validate_split_rules()?;
        }
        let config = backend::profile_config(profile, self.owner.uid).map_err(|_| Stage::Config)?;
        let path = self.private.join("engine.json");
        atomic(
            &path,
            &serde_json::to_vec(&config).map_err(|_| Stage::Config)?,
            0o600,
        )
        .map_err(|_| Stage::Config)?;
        // Collision on the host is never adopted or deleted.
        if command(
            "/usr/bin/ip",
            &["link", "show", "dev", &self.tun()],
            None,
            false,
            Duration::from_secs(3),
        )
        .map_err(|_| Stage::Ownership)?
        .0
        {
            return Err(Stage::Ownership);
        }
        run(
            "/usr/bin/systemctl",
            &["--job-mode=fail", "start", &self.unit()],
            Stage::Engine,
        )?;
        let deadline = Instant::now() + Duration::from_secs(12);
        loop {
            if command(
                "/usr/bin/ip",
                &["link", "show", "dev", &self.tun()],
                None,
                false,
                Duration::from_secs(2),
            )
            .map_err(|_| Stage::Engine)?
            .0
            {
                break;
            }
            if Instant::now() >= deadline {
                return Err(Stage::Engine);
            }
            thread::sleep(Duration::from_millis(100));
        }
        // Empty-address gVisor TUN prevents a transient host connected route.
        run(
            "/usr/bin/ip",
            &["link", "set", "dev", &self.tun(), "netns", &self.ns()],
            Stage::Namespace,
        )?;
        self.ns_run(&[
            "/usr/bin/ip",
            "address",
            "replace",
            "172.31.255.1/30",
            "dev",
            &self.tun(),
        ])?;
        self.ns_run(&["/usr/bin/ip", "link", "set", &self.tun(), "up"])?;
        self.ns_run(&[
            "/usr/bin/ip",
            "route",
            "replace",
            "default",
            "dev",
            &self.tun(),
        ])?;
        Ok(())
    }
    fn close(&mut self) -> Result<(), Stage> {
        let ownership = self.namespace_owned();
        let exists = ownership.as_ref().copied().unwrap_or(false);
        let blocked = if exists {
            self.nft("flush set inet snow_client ready\n")
        } else {
            Ok(())
        };
        let stopped = self.stopped();
        stopped?;
        ownership?;
        if exists && self.interfaces()?.iter().any(|name| name != "lo") {
            blocked?;
            return Err(Stage::Stop);
        }
        let config = self.private.join("engine.json");
        if config.exists() {
            fs::remove_file(config).map_err(|_| Stage::Stop)?;
        }
        Ok(())
    }
    fn probe(&mut self) -> bool {
        if self.namespace_owned() != Ok(true) {
            return false;
        }
        if text(
            "/usr/bin/systemctl",
            &["show", &self.unit(), "--property=ActiveState", "--value"],
        )
        .is_none_or(|s| s.trim() != "active")
        {
            return false;
        }
        if !self.remote_probe_enabled {
            return true;
        }
        let result = self.ns_command(
            "/usr/bin/curl",
            &[
                "--disable",
                "--silent",
                "--noproxy",
                "*",
                "--connect-timeout",
                "2",
                "--max-time",
                "4",
                "--local-port",
                backend::PROBE_PORTS,
                "--output",
                "/dev/null",
                "--write-out",
                "%{http_code}",
                backend::PROBE_URL,
            ],
            None,
            true,
            true,
            Duration::from_secs(5),
        );
        matches!(result,Ok((true,ref body)) if body==b"204")
    }
    fn remote_probe_enabled(&self) -> bool {
        self.remote_probe_enabled
    }
    fn grant(&mut self) -> Result<(), Stage> {
        self.nft(&backend::refresh(self.owner.uid))
    }
    fn publish(&mut self, status: &Status) -> Result<(), Stage> {
        atomic(
            &self.root.join("status.json"),
            &serde_json::to_vec(status).map_err(|_| Stage::Publish)?,
            0o644,
        )
        .map_err(|_| Stage::Publish)?;
        if self.last_logged != Some((status.phase, status.last_error)) {
            eprintln!(
                "snow-client phase={:?} stage={:?}",
                status.phase, status.last_error
            );
            self.last_logged = Some((status.phase, status.last_error));
        }
        Ok(())
    }
    fn launch(
        &mut self,
        argv: &[String],
        cwd: &str,
        environment: &[(String, String)],
        foreground: Option<Foreground>,
    ) -> Result<u32, Stage> {
        validate_launch(argv, cwd, environment).map_err(|_| Stage::Launch)?;
        if !self.namespace_owned()? {
            return Err(Stage::Ownership);
        }
        self.maintain();
        if self.launching.is_some() {
            return Err(Stage::Launch);
        }
        let ns = self.namespace_file()?;
        let resolver = self.dns_file()?;
        let cwd = CString::new(cwd).map_err(|_| Stage::Launch)?;
        let account = Account::by_uid(self.owner.uid).map_err(|_| Stage::Launch)?;
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut cmd = Command::new(&argv[0]);
        cmd.args(&argv[1..])
            .env_clear()
            .env("HOME", &account.home)
            .env("USER", &account.name)
            .env("LOGNAME", &account.name)
            .env("PATH", "/usr/local/bin:/usr/bin:/bin");
        for (key, value) in environment {
            cmd.env(key, value);
        }
        let ([input, output, error], completion) = match foreground {
            Some(io) => {
                let (stdio, completion) = io.into_stdio();
                (stdio, Some(completion))
            }
            None => ([Stdio::null(), Stdio::null(), Stdio::null()], None),
        };
        let attached = completion.is_some();
        cmd.stdin(input).stdout(output).stderr(error);
        // SAFETY: closure only uses precomputed buffers and libc syscalls after
        // fork. Namespace/mount changes are child-local; UID drops before chdir/exec.
        unsafe {
            cmd.pre_exec(move || {
                let fail = || std::io::Error::last_os_error();
                if libc::setns(ns.as_raw_fd(), libc::CLONE_NEWNET) != 0 {
                    return Err(fail());
                }
                bind_dns(&resolver)?;
                if libc::setgroups(account.groups.len(), account.groups.as_ptr()) != 0
                    || libc::setgid(account.gid) != 0
                    || libc::setuid(account.uid) != 0
                    || libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) != 0
                {
                    return Err(fail());
                }
                #[repr(C)]
                struct CapHeader {
                    version: u32,
                    pid: i32,
                }
                #[repr(C)]
                struct CapData {
                    effective: u32,
                    permitted: u32,
                    inheritable: u32,
                }
                let header = CapHeader {
                    version: 0x20080522,
                    pid: 0,
                };
                let caps = [
                    CapData {
                        effective: 0,
                        permitted: 0,
                        inheritable: 0,
                    },
                    CapData {
                        effective: 0,
                        permitted: 0,
                        inheritable: 0,
                    },
                ];
                if libc::syscall(libc::SYS_capset, &header, caps.as_ptr()) != 0 {
                    return Err(fail());
                }
                if attached {
                    launch_io::validate_stdio()?;
                }
                if libc::chdir(cwd.as_ptr()) != 0 {
                    return Err(fail());
                }
                if Instant::now() >= deadline {
                    return Err(std::io::Error::from_raw_os_error(libc::ETIMEDOUT));
                }
                Ok(())
            });
        }
        let child = spawn_bounded(cmd, &mut self.launching, Duration::from_secs(2))?;
        let pid = child.id();
        self.apps.push(App::new(child, completion));

        Ok(pid)
    }
}

fn spawn_bounded(
    mut cmd: Command,
    slot: &mut Option<thread::JoinHandle<()>>,
    timeout: Duration,
) -> Result<Child, Stage> {
    if slot.as_ref().is_some_and(|w| !w.is_finished()) {
        return Err(Stage::Launch);
    }
    if let Some(worker) = slot.take() {
        let _ = worker.join();
    }
    let (tx, rx) = std::sync::mpsc::sync_channel(0);
    *slot = Some(thread::spawn(move || {
        let result = cmd.spawn().map_err(|_| Stage::Launch);
        if let Err(std::sync::mpsc::SendError(Ok(mut child))) = tx.send(result) {
            let _ = child.kill();
            let _ = child.wait();
        }
    }));
    rx.recv_timeout(timeout).map_err(|_| Stage::Launch)?
}

pub fn validate_launch(
    argv: &[String],
    cwd: &str,
    environment: &[(String, String)],
) -> Result<(), Error> {
    if argv.is_empty()
        || argv.len() > 128
        || argv[0].is_empty()
        || argv.iter().any(|s| s.len() > 4096 || s.contains('\0'))
        || argv.iter().map(String::len).sum::<usize>() > 16384
        || !cwd.starts_with('/')
        || cwd.len() > 4096
        || cwd.contains('\0')
        || environment.len() > 24
    {
        return Err(Error::InvalidInput);
    }
    for (key, value) in environment {
        if ![
            "DISPLAY",
            "WAYLAND_DISPLAY",
            "XAUTHORITY",
            "XDG_RUNTIME_DIR",
            "DBUS_SESSION_BUS_ADDRESS",
            "PULSE_SERVER",
            "LANG",
            "LC_ALL",
            "PATH",
            "TERM",
        ]
        .contains(&key.as_str())
            || value.len() > 4096
            || value.chars().any(char::is_control)
        {
            return Err(Error::InvalidInput);
        }
    }
    Ok(())
}

pub fn run_daemon(uid: u32) -> Result<(), Error> {
    let backend = LinuxBackend::new(uid)?;
    let pins = backend.pins()?;
    let stop = Arc::new(AtomicBool::new(false));
    signal_hook::flag::register(signal_hook::consts::SIGTERM, stop.clone())
        .map_err(|_| Error::Backend)?;
    signal_hook::flag::register(signal_hook::consts::SIGINT, stop.clone())
        .map_err(|_| Error::Backend)?;
    let _lock = control_lock(&backend.private)?;
    let path = backend.root.join("control.sock");
    match fs::symlink_metadata(&path) {
        Ok(m) if m.file_type().is_socket() && (m.uid() == uid || m.uid() == 0) => {
            fs::remove_file(&path).map_err(|_| Error::UnsafeStorage)?
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
        _ => return Err(Error::UnsafeStorage),
    }
    let listener = UnixListener::bind(&path).map_err(|_| Error::Backend)?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600))
        .map_err(|_| Error::UnsafeStorage)?;
    let cpath = CString::new(path.to_str().ok_or(Error::UnsafeStorage)?)
        .map_err(|_| Error::UnsafeStorage)?;
    // SAFETY: pathname is NUL-terminated, owner UID validated above, gid unchanged.
    if unsafe { libc::chown(cpath.as_ptr(), uid, u32::MAX) } != 0 {
        return Err(Error::PermissionDenied);
    }
    listener.set_nonblocking(true).map_err(|_| Error::Backend)?;
    let previous = match fs::symlink_metadata(backend.root.join("status.json")) {
        Ok(_) => Some(read_status(&backend.root.join("status.json"))?),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(_) => return Err(Error::UnsafeStorage),
    };
    let mut controller = Controller::new(backend, uid, stop.clone(), pins);
    if let Some(previous) = previous {
        controller.status.manual_stop = previous.manual_stop;
        controller.status.sessions = previous.sessions;
        controller.status.generation = previous.generation;
    }
    let _ = controller.recover();
    while !stop.load(Ordering::Relaxed) {
        match listener.accept() {
            Ok((stream, _)) => {
                let _ = serve_stream(stream, uid, &mut controller);
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(100))
            }
            Err(_) => break,
        }
        controller.tick();
    }
    let result = controller.disconnect();
    let _ = fs::remove_file(path);
    result
}

fn control_lock(private: &Path) -> Result<File, Error> {
    let path = private.join("daemon.lock");
    let mut options = OpenOptions::new();
    options
        .read(true)
        .write(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    let lock = match options.open(&path) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let file = options
                .create_new(true)
                .mode(0o600)
                .open(&path)
                .map_err(|_| Error::UnsafeStorage)?;
            file.set_permissions(fs::Permissions::from_mode(0o600))
                .map_err(|_| Error::UnsafeStorage)?;
            file
        }
        Err(_) => return Err(Error::UnsafeStorage),
    };
    let meta = lock.metadata().map_err(|_| Error::UnsafeStorage)?;
    if !meta.is_file() || meta.uid() != 0 || meta.nlink() != 1 || meta.mode() & 0o7777 != 0o600 {
        return Err(Error::UnsafeStorage);
    }
    lock.try_lock().map_err(|_| Error::Busy)?;
    Ok(lock)
}

pub fn cleanup(uid: u32) -> Result<(), Error> {
    let backend = LinuxBackend::new(uid)?;
    let _lock = control_lock(&backend.private)?;
    let pins = backend.pins()?;
    let previous = read_status(&backend.root.join("status.json")).ok();
    let mut controller = Controller::new(backend, uid, Arc::new(AtomicBool::new(true)), pins);
    if let Some(previous) = previous {
        controller.status.manual_stop = previous.manual_stop;
        controller.status.sessions = previous.sessions;
        controller.status.generation = previous.generation;
    }
    controller.disconnect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn foreground_attaches_stdio_and_reports_exit_or_signal() {
        use std::os::unix::net::UnixStream;

        for interrupt in [false, true] {
            let (input, mut writer) = std::io::pipe().unwrap();
            let (mut output, stdout) = std::io::pipe().unwrap();
            let (mut errors, stderr) = std::io::pipe().unwrap();
            let (completion, app_side) = UnixStream::pair().unwrap();
            let foreground = Foreground::from_fds(vec![
                input.into(),
                stdout.into(),
                stderr.into(),
                app_side.into(),
            ])
            .unwrap();
            let ([stdin, stdout, stderr], app_side) = foreground.into_stdio();
            let mut app_command = Command::new("/bin/sh");
            app_command
                .args([
                    "-c",
                    "IFS= read -r line; printf '%s' \"$line\"; printf error >&2; if [ \"$1\" = wait ]; then read -r line; fi; exit 23",
                    "sh",
                    if interrupt { "wait" } else { "exit" },
                ])
                .stdin(stdin)
                .stdout(stdout)
                .stderr(stderr);
            unsafe { app_command.pre_exec(launch_io::validate_stdio) };
            let mut app = App::new(app_command.spawn().unwrap(), Some(app_side));
            drop(app_command);
            assert!(app.running());
            writer.write_all(b"terminal input\n").unwrap();
            let mut text = [0_u8; 14];
            output.read_exact(&mut text).unwrap();
            assert_eq!(&text, b"terminal input");
            let mut text = [0_u8; 5];
            errors.read_exact(&mut text).unwrap();
            assert_eq!(&text, b"error");

            let signals = signal_hook::iterator::Signals::new([libc::SIGUSR2]).unwrap();
            let waiter = thread::spawn(move || launch_io::wait(completion, signals).unwrap());
            if interrupt {
                // The installed handler queues this signal even if the waiter
                // has yet to receive the pidfd.
                assert_eq!(unsafe { libc::raise(libc::SIGUSR2) }, 0);
            } else {
                drop(writer);
            }
            let started = Instant::now();
            while app.running() {
                if started.elapsed() >= Duration::from_secs(2) {
                    let _ = app.child.kill();
                    panic!("foreground app did not exit");
                }
                thread::sleep(Duration::from_millis(10));
            }
            let expected = if interrupt {
                (128 + libc::SIGUSR2) as u8
            } else {
                23
            };
            assert_eq!(waiter.join().unwrap(), expected);
        }
    }

    #[test]
    fn namespace_fd_requires_the_network_namespace_type() {
        assert_eq!(
            is_netns(&File::open("/proc/self/ns/net").unwrap()),
            Ok(true)
        );
        assert_eq!(
            is_netns(&File::open("/proc/self/ns/mnt").unwrap()),
            Ok(false)
        );
        assert_eq!(is_netns(&File::open("/dev/null").unwrap()), Ok(false));
    }
    #[test]
    fn closing_and_service_sessions_do_not_hold_a_lease() {
        for state in ["active", "online"] {
            assert!(eligible_session(
                &format!("State={state}\nClass=user\nUser=1000\n"),
                1000
            ));
        }
        for data in [
            "State=closing\nClass=user\nUser=1000\n",
            "State=active\nClass=manager\nUser=1000\n",
            "State=active\nClass=user\nUser=1001\n",
            "State=active\nUser=1000\n",
        ] {
            assert!(!eligible_session(data, 1000));
        }
    }
    #[test]
    fn delayed_exec_is_bounded_and_only_one_worker_is_retained() {
        let mut cmd = Command::new("/usr/bin/true");
        // SAFETY: test child delays only itself, without filesystem/network operations.
        unsafe {
            cmd.pre_exec(|| {
                libc::usleep(250_000);
                Ok(())
            });
        }
        let mut slot = None;
        let started = Instant::now();
        assert!(spawn_bounded(cmd, &mut slot, Duration::from_millis(30)).is_err());
        assert!(started.elapsed() < Duration::from_millis(200));
        assert!(
            spawn_bounded(
                Command::new("/usr/bin/true"),
                &mut slot,
                Duration::from_millis(30)
            )
            .is_err()
        );
        slot.take().unwrap().join().unwrap();
        let mut child = spawn_bounded(
            Command::new("/usr/bin/true"),
            &mut slot,
            Duration::from_secs(1),
        )
        .unwrap();
        assert!(child.wait().unwrap().success());
        slot.take().unwrap().join().unwrap();
    }
}
