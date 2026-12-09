//! Versioned local control plane; credentials are accepted only from the owner.
mod launch_io;
pub mod linux;
use crate::{backend, error::Error, model::Profile};
pub use launch_io::Foreground;
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{Read, Write},
    mem,
    os::{
        fd::AsRawFd,
        unix::{fs::MetadataExt, net::UnixStream},
    },
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use uuid::Uuid;

pub const CONTROL_DIR: &str = "/run/snow-client";
pub const MAX_FRAME: usize = 64 * 1024;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    DaemonUnavailable,
    Idle,
    Preparing,
    Checking,
    Ready,
    Isolated,
    IsolationUnknown,
}
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    Ownership,
    Config,
    Engine,
    Namespace,
    Firewall,
    Probe,
    Stop,
    Login,
    Publish,
    Launch,
}
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ProfileRef {
    pub id: Uuid,
    pub revision: u64,
}
impl From<&Profile> for ProfileRef {
    fn from(p: &Profile) -> Self {
        Self {
            id: p.id,
            revision: p.revision,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Status {
    pub phase: Phase,
    pub generation: u64,
    pub target: Option<ProfileRef>,
    pub pinned: Vec<ProfileRef>,
    pub wanted: bool,
    pub manual_stop: bool,
    #[serde(default)]
    pub sessions: Vec<String>,
    pub namespace: Option<String>,
    pub last_error: Option<Stage>,
    pub last_health_unix: Option<u64>,
    pub rolled_back: Option<bool>,
    pub full_tunnel: bool,
}
impl Status {
    pub fn unavailable() -> Self {
        Self {
            phase: Phase::DaemonUnavailable,
            generation: 0,
            target: None,
            pinned: vec![],
            wanted: false,
            manual_stop: false,
            sessions: vec![],
            namespace: None,
            last_error: None,
            last_health_unix: None,
            rolled_back: None,
            full_tunnel: true,
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "command", rename_all = "snake_case", deny_unknown_fields)]
pub enum Request {
    Status,
    Connect {
        profile: Box<Profile>,
    },
    AutoConnect {
        profile: Box<Profile>,
        expected_generation: u64,
    },
    Disconnect,
    Launch {
        argv: Vec<String>,
        cwd: String,
        environment: Vec<(String, String)>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        foreground: bool,
    },
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Frame {
    version: u32,
    request: Request,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Reply {
    pub version: u32,
    pub status: Status,
    pub error: Option<Error>,
    pub launched_pid: Option<u32>,
}

/// Implemented by the Linux component; fakes are used only in tests, never CLI.
pub trait Backend {
    fn maintain(&mut self) {}
    fn namespace(&self) -> Option<String> {
        None
    }
    fn owner_present(&mut self) -> bool;
    fn sessions(&mut self) -> Result<Vec<String>, Stage> {
        Ok(if self.owner_present() {
            vec!["test".into()]
        } else {
            vec![]
        })
    }
    fn prepare(&mut self, profile: &Profile) -> Result<(), Stage>;
    fn close(&mut self) -> Result<(), Stage>;
    fn probe(&mut self) -> bool;
    fn remote_probe_enabled(&self) -> bool {
        true
    }
    fn grant(&mut self) -> Result<(), Stage>;
    fn publish(&mut self, status: &Status) -> Result<(), Stage>;
    fn launch(
        &mut self,
        argv: &[String],
        cwd: &str,
        environment: &[(String, String)],
        foreground: Option<Foreground>,
    ) -> Result<u32, Stage>;
}

pub struct Controller<B: Backend> {
    pub backend: B,
    pub status: Status,
    desired: Option<Profile>,
    next_check: Instant,
    failures: u32,
    last_success: Option<Instant>,
    stop: Arc<AtomicBool>,
}
impl<B: Backend> Controller<B> {
    pub fn new(backend: B, uid: u32, stop: Arc<AtomicBool>, pins: Vec<ProfileRef>) -> Self {
        let mut status = Status::unavailable();
        status.phase = Phase::Idle;
        status.namespace = Some(
            backend
                .namespace()
                .unwrap_or_else(|| backend::namespace(uid)),
        );
        status.pinned = pins;
        Self {
            backend,
            status,
            desired: None,
            next_check: Instant::now(),
            failures: 0,
            last_success: None,
            stop,
        }
    }
    pub fn recover(&mut self) -> Result<(), Error> {
        self.disconnect()
    }
    fn publish(&mut self) -> Result<(), Stage> {
        self.backend.publish(&self.status)
    }
    fn pin(&mut self, p: &Profile) {
        let reference = ProfileRef::from(p);
        if !self.status.pinned.contains(&reference) {
            self.status.pinned.push(reference);
        }
        self.status.target = Some(reference);
    }
    fn attempt(&mut self, p: &Profile) -> Result<(), Stage> {
        self.backend.close()?;
        self.status.pinned = vec![ProfileRef::from(p)];
        self.status.phase = Phase::Preparing;
        self.status.full_tunnel = !p.split_routing;
        self.status.last_health_unix = None;
        self.publish()?;
        if !self.backend.owner_present() || self.stop.load(Ordering::Relaxed) {
            return Err(Stage::Login);
        }
        self.backend.prepare(p)?;
        self.status.phase = Phase::Checking;
        self.publish()?;
        if !self.backend.probe() {
            return Err(Stage::Probe);
        }
        if !self.backend.owner_present() || self.stop.load(Ordering::Relaxed) {
            return Err(Stage::Login);
        }
        self.backend.grant()?;
        self.status.phase = Phase::Ready;
        self.status.last_error = None;
        self.status.last_health_unix = self.backend.remote_probe_enabled().then(now);
        self.publish()?;
        self.last_success = Some(Instant::now());
        self.failures = 0;
        self.next_check = Instant::now() + Duration::from_secs(3);
        Ok(())
    }
    fn failed(&mut self, stage: Stage) {
        self.last_success = None;
        self.status.last_error = Some(stage);
        self.status.last_health_unix = None;
        self.status.phase = if self.backend.close().is_ok() {
            Phase::Isolated
        } else {
            Phase::IsolationUnknown
        };
        self.failures = self.failures.saturating_add(1);
        self.next_check =
            Instant::now() + Duration::from_secs((3_u64 << self.failures.min(3)).min(30));
        let _ = self.publish();
    }
    pub fn connect(&mut self, profile: Profile) -> Result<(), Error> {
        if profile.id.is_nil() || profile.revision == 0 {
            return Err(Error::InvalidInput);
        }
        profile.connection.validate()?;
        if self.status.pinned.len() >= 16
            && !self.status.pinned.contains(&ProfileRef::from(&profile))
        {
            return Err(Error::Limit);
        }
        if !self.backend.owner_present() {
            return Err(Error::NoSession);
        }
        let previous = self.desired.clone();
        let previous_status = self.status.clone();
        self.status.generation = self.status.generation.checked_add(1).ok_or(Error::Limit)?;
        self.pin(&profile);
        self.status.wanted = true;
        self.status.manual_stop = false;
        self.status.rolled_back = None;
        // A durable public pin is written before network side effects.
        if self.publish().is_err() {
            self.status = previous_status;
            return Err(Error::Backend);
        }
        self.desired = Some(profile.clone());
        match self.attempt(&profile) {
            Ok(()) => Ok(()),
            Err(stage) => {
                self.failed(stage);
                if self.status.phase != Phase::IsolationUnknown
                    && let Some(old) = previous
                {
                    self.pin(&old);
                    self.desired = Some(old.clone());
                    if self.publish().is_ok() && self.attempt(&old).is_ok() {
                        self.status.rolled_back = Some(true);
                        let _ = self.publish();
                    } else {
                        self.status.rolled_back = Some(false);
                        self.failed(stage);
                    }
                }
                Err(Error::Backend)
            }
        }
    }
    pub fn disconnect(&mut self) -> Result<(), Error> {
        self.status.generation = self.status.generation.saturating_add(1);
        self.desired = None;
        self.last_success = None;
        self.status.wanted = false;
        self.status.last_health_unix = None;
        match self.backend.close() {
            Ok(()) => {
                self.status.phase = Phase::Idle;
                self.status.target = None;
                self.status.pinned.clear();
                self.status.last_error = None;
                self.publish().map_err(|_| Error::Backend)
            }
            Err(stage) => {
                self.status.phase = Phase::IsolationUnknown;
                self.status.last_error = Some(stage);
                let _ = self.publish();
                Err(Error::Backend)
            }
        }
    }
    pub fn tick(&mut self) {
        self.backend.maintain();
        if Instant::now() < self.next_check {
            return;
        }
        self.next_check = Instant::now() + Duration::from_secs(3);
        if !self.refresh_sessions() {
            return;
        }
        if self.status.phase == Phase::IsolationUnknown && self.desired.is_none() {
            let _ = self.disconnect();
            return;
        }
        if let Some(p) = self.desired.clone() {
            if self.status.phase == Phase::Ready {
                if self.backend.probe()
                    && self.backend.owner_present()
                    && !self.stop.load(Ordering::Relaxed)
                {
                    if let Err(stage) = self.backend.grant() {
                        self.failed(stage);
                    } else {
                        self.last_success = Some(Instant::now());
                        self.status.last_health_unix =
                            self.backend.remote_probe_enabled().then(now);
                        if self.publish().is_err() {
                            self.failed(Stage::Publish);
                        }
                    }
                } else {
                    self.failed(Stage::Probe);
                }
            } else if let Err(stage) = self.attempt(&p) {
                self.failed(stage);
            }
        }
    }
    fn refresh_sessions(&mut self) -> bool {
        let mut sessions = match self.backend.sessions() {
            Ok(s) => s,
            Err(stage) => {
                // Unknown logind state is not evidence of a new login lifecycle.
                if self.status.wanted {
                    self.failed(stage);
                }
                return false;
            }
        };
        sessions.sort();
        sessions.dedup();
        if sessions != self.status.sessions {
            let new_login = sessions.iter().any(|s| !self.status.sessions.contains(s));
            self.status.sessions = sessions;
            self.status.generation = self.status.generation.saturating_add(1);
            if new_login || self.status.sessions.is_empty() {
                self.status.manual_stop = false;
            }
            let _ = self.publish();
        }
        if self.status.sessions.is_empty() {
            if self.status.wanted || self.status.phase != Phase::Idle {
                let _ = self.disconnect();
            }
            return false;
        }
        true
    }
    pub fn handle(&mut self, request: Request) -> Reply {
        self.handle_with_io(request, None)
    }

    fn handle_with_io(&mut self, request: Request, io: Option<Foreground>) -> Reply {
        if self.status.phase == Phase::Ready
            && self
                .last_success
                .is_none_or(|last| last.elapsed() >= Duration::from_secs(backend::LEASE_SECONDS))
        {
            self.failed(Stage::Probe);
        }
        let mut pid = None;
        let result = match request {
            Request::Status => Ok(()),
            Request::Connect { profile } => {
                self.refresh_sessions();
                self.connect(*profile)
            }
            Request::AutoConnect {
                profile,
                expected_generation,
            } => {
                if !self.refresh_sessions() {
                    Err(Error::NoSession)
                } else if self.status.generation != expected_generation
                    || self.status.manual_stop
                    || self.status.wanted
                    || self.status.phase != Phase::Idle
                {
                    Err(Error::Conflict)
                } else {
                    self.connect(*profile)
                }
            }
            Request::Disconnect => {
                self.status.manual_stop = true;
                self.disconnect()
            }
            Request::Launch {
                argv,
                cwd,
                environment,
                foreground,
            } => {
                if foreground != io.is_some() {
                    Err(Error::Protocol)
                } else if self.stop.load(Ordering::Relaxed)
                    || !self.backend.owner_present()
                    || self.status.phase != Phase::Ready
                    || self.last_success.is_none_or(|last| {
                        last.elapsed() >= Duration::from_secs(backend::LEASE_SECONDS)
                    })
                {
                    Err(Error::Backend)
                } else {
                    self.backend
                        .launch(&argv, &cwd, &environment, io)
                        .map(|p| pid = Some(p))
                        .map_err(|_| Error::Backend)
                }
            }
        };
        Reply {
            version: 1,
            status: self.status.clone(),
            error: result.err(),
            launched_pid: pid,
        }
    }
}
fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

pub fn peer_uid(stream: &UnixStream) -> Result<u32, Error> {
    let mut cred = mem::MaybeUninit::<libc::ucred>::uninit();
    let mut len = mem::size_of::<libc::ucred>() as libc::socklen_t;
    // SAFETY: writable buffer of the stated size; stream owns its valid FD.
    if unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            cred.as_mut_ptr().cast(),
            &mut len,
        )
    } != 0
        || len as usize != mem::size_of::<libc::ucred>()
    {
        return Err(Error::PermissionDenied);
    }
    Ok(unsafe { cred.assume_init() }.uid)
}
fn receive_for<T: serde::de::DeserializeOwned>(
    stream: &UnixStream,
    timeout: Duration,
) -> Result<T, Error> {
    receive_until(stream, Instant::now() + timeout, Vec::new())
}
fn receive_until<T: serde::de::DeserializeOwned>(
    mut stream: &UnixStream,
    deadline: Instant,
    mut bytes: Vec<u8>,
) -> Result<T, Error> {
    loop {
        let remaining = deadline
            .checked_duration_since(Instant::now())
            .ok_or(Error::Protocol)?;
        stream
            .set_read_timeout(Some(remaining))
            .map_err(|_| Error::Protocol)?;
        let mut chunk = [0_u8; 1024];
        let count = stream.read(&mut chunk).map_err(|_| Error::Protocol)?;
        if count == 0 {
            return Err(Error::Protocol);
        }
        bytes.extend_from_slice(&chunk[..count]);
        if bytes.len() > MAX_FRAME {
            return Err(Error::Limit);
        }
        if bytes.contains(&b'\n') {
            if bytes.last() != Some(&b'\n') {
                return Err(Error::Protocol);
            }
            return serde_json::from_slice(&bytes).map_err(|_| Error::Protocol);
        }
    }
}
#[cfg(test)]
fn receive<T: serde::de::DeserializeOwned>(stream: &UnixStream) -> Result<T, Error> {
    receive_for(stream, Duration::from_secs(2))
}
fn send<T: Serialize>(stream: &UnixStream, value: &T) -> Result<(), Error> {
    send_with_fds(stream, value, &[])
}
fn send_with_fds<T: Serialize>(
    mut stream: &UnixStream,
    value: &T,
    fds: &[std::os::fd::RawFd],
) -> Result<(), Error> {
    let mut bytes = serde_json::to_vec(value).map_err(|_| Error::Protocol)?;
    bytes.push(b'\n');
    if bytes.len() > MAX_FRAME {
        return Err(Error::Limit);
    }
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut offset = 0;
    if !fds.is_empty() {
        launch_io::send_fds(stream.as_raw_fd(), bytes[0], fds).map_err(|_| Error::Protocol)?;
        offset = 1;
    }
    while offset < bytes.len() {
        let remaining = deadline
            .checked_duration_since(Instant::now())
            .ok_or(Error::Protocol)?;
        stream
            .set_write_timeout(Some(remaining))
            .map_err(|_| Error::Protocol)?;
        let count = stream
            .write(&bytes[offset..])
            .map_err(|_| Error::Protocol)?;
        if count == 0 {
            return Err(Error::Protocol);
        }
        offset += count;
    }
    Ok(())
}
pub fn serve_stream<B: Backend>(
    stream: UnixStream,
    owner: u32,
    controller: &mut Controller<B>,
) -> Result<(), Error> {
    if peer_uid(&stream)? != owner {
        return Err(Error::PermissionDenied);
    }
    let deadline = Instant::now() + Duration::from_secs(2);
    stream
        .set_read_timeout(Some(Duration::from_secs(2)))
        .map_err(|_| Error::Protocol)?;
    stream
        .set_write_timeout(Some(Duration::from_secs(2)))
        .map_err(|_| Error::Protocol)?;
    let request = (|| {
        let (first, fds) = launch_io::receive_fds(&stream).map_err(|_| Error::Protocol)?;
        let frame: Frame = receive_until(&stream, deadline, vec![first])?;
        if frame.version != 1 {
            return Err(Error::Protocol);
        }
        let io = match &frame.request {
            Request::Launch {
                foreground: true, ..
            } => Some(Foreground::from_fds(fds)?),
            _ if fds.is_empty() => None,
            _ => return Err(Error::Protocol),
        };
        Ok(controller.handle_with_io(frame.request, io))
    })();
    let reply = request.unwrap_or_else(|error| Reply {
        version: 1,
        status: controller.status.clone(),
        error: Some(error),
        launched_pid: None,
    });
    send(&stream, &reply)
}

#[derive(Clone)]
pub struct Client {
    root: PathBuf,
    expected_uid: u32,
}
impl Default for Client {
    fn default() -> Self {
        Self {
            root: CONTROL_DIR.into(),
            expected_uid: 0,
        }
    }
}
impl Client {
    pub fn request(&self, request: Request) -> Result<Reply, Error> {
        self.request_with_fds(request, &[])
    }

    pub fn foreground(&self, request: Request) -> Result<u8, Error> {
        use signal_hook::consts::{SIGHUP, SIGINT, SIGQUIT, SIGTERM};
        let signals = signal_hook::iterator::Signals::new([SIGINT, SIGQUIT, SIGTERM, SIGHUP])
            .map_err(|_| Error::Backend)?;
        let (completion, server) = UnixStream::pair().map_err(|_| Error::Backend)?;
        let reply = self.request_with_fds(request, &[0, 1, 2, server.as_raw_fd()])?;
        drop(server);
        if let Some(error) = reply.error {
            return Err(error);
        }
        launch_io::wait(completion, signals)
    }

    fn request_with_fds(
        &self,
        request: Request,
        fds: &[std::os::fd::RawFd],
    ) -> Result<Reply, Error> {
        let mutating = !matches!(request, Request::Status);
        if !self.root.is_absolute() {
            return Err(Error::UnsafeStorage);
        }
        let stream = UnixStream::connect(self.root.join("control.sock"))
            .map_err(|_| Error::DaemonUnavailable)?;
        if peer_uid(&stream)? != self.expected_uid {
            return Err(Error::PermissionDenied);
        }
        stream
            .set_read_timeout(Some(Duration::from_secs(90)))
            .map_err(|_| Error::Protocol)?;
        stream
            .set_write_timeout(Some(Duration::from_secs(3)))
            .map_err(|_| Error::Protocol)?;
        send_with_fds(
            &stream,
            &Frame {
                version: 1,
                request,
            },
            fds,
        )?;
        let reply: Reply = receive_for(&stream, Duration::from_secs(90)).map_err(|e| {
            if mutating {
                Error::OperationUnconfirmed
            } else {
                e
            }
        })?;
        if reply.version != 1 {
            return Err(if mutating {
                Error::OperationUnconfirmed
            } else {
                Error::Protocol
            });
        }
        Ok(reply)
    }
    pub fn status(&self) -> Result<Status, Error> {
        let r = self.request(Request::Status)?;
        if let Some(e) = r.error {
            Err(e)
        } else {
            Ok(r.status)
        }
    }
    pub fn protect(&self, id: Uuid) -> Result<(), Error> {
        let status = match self.status() {
            Ok(s) => s,
            Err(Error::DaemonUnavailable) => {
                let path = self.root.join("status.json");
                match fs::symlink_metadata(&path) {
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
                    Err(_) => return Err(Error::UnsafeStorage),
                    Ok(meta)
                        if meta.is_file()
                            && meta.uid() == 0
                            && meta.nlink() == 1
                            && meta.mode() & 0o7777 == 0o644 =>
                    {
                        read_status(&path)?
                    }
                    _ => return Err(Error::UnsafeStorage),
                }
            }
            Err(e) => return Err(e),
        };
        if status.pinned.iter().any(|p| p.id == id) {
            Err(Error::Busy)
        } else {
            Ok(())
        }
    }
}
pub(crate) fn read_status(path: &Path) -> Result<Status, Error> {
    use std::os::unix::fs::OpenOptionsExt;
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .map_err(|_| Error::UnsafeStorage)?;
    let meta = file.metadata().map_err(|_| Error::UnsafeStorage)?;
    if !meta.is_file() || meta.uid() != 0 || meta.nlink() != 1 || meta.mode() & 0o7777 != 0o644 {
        return Err(Error::UnsafeStorage);
    }
    let mut bytes = Vec::new();
    file.take(MAX_FRAME as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| Error::UnsafeStorage)?;
    if bytes.len() > MAX_FRAME {
        return Err(Error::Protocol);
    }
    serde_json::from_slice(&bytes).map_err(|_| Error::Protocol)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::import::parse_uri;
    use std::{collections::VecDeque, sync::Mutex, thread};

    #[derive(Default)]
    struct Fake {
        logged_in: bool,
        sessions: Option<Result<Vec<String>, Stage>>,
        probe_results: VecDeque<bool>,
        skip_remote_probe: bool,
        fail_prepare: usize,
        fail_close: bool,
        fail_grant: bool,
        fail_publish: bool,
        events: Vec<&'static str>,
        published: Vec<Status>,
        foreground: Option<Foreground>,
    }
    impl Backend for Fake {
        fn owner_present(&mut self) -> bool {
            self.logged_in
        }
        fn sessions(&mut self) -> Result<Vec<String>, Stage> {
            self.sessions.clone().unwrap_or_else(|| {
                Ok(if self.logged_in {
                    vec!["test".into()]
                } else {
                    vec![]
                })
            })
        }
        fn prepare(&mut self, _: &Profile) -> Result<(), Stage> {
            self.events.push("prepare");
            if self.fail_prepare > 0 {
                self.fail_prepare -= 1;
                Err(Stage::Engine)
            } else {
                Ok(())
            }
        }
        fn close(&mut self) -> Result<(), Stage> {
            self.events.push("close");
            if self.fail_close {
                Err(Stage::Stop)
            } else {
                Ok(())
            }
        }
        fn probe(&mut self) -> bool {
            self.events.push("probe");
            self.probe_results.pop_front().unwrap_or(true)
        }
        fn remote_probe_enabled(&self) -> bool {
            !self.skip_remote_probe
        }
        fn grant(&mut self) -> Result<(), Stage> {
            self.events.push("grant");
            if self.fail_grant {
                Err(Stage::Firewall)
            } else {
                Ok(())
            }
        }
        fn publish(&mut self, status: &Status) -> Result<(), Stage> {
            self.events.push("publish");
            self.published.push(status.clone());
            if self.fail_publish {
                Err(Stage::Publish)
            } else {
                Ok(())
            }
        }
        fn launch(
            &mut self,
            _: &[String],
            _: &str,
            _: &[(String, String)],
            foreground: Option<Foreground>,
        ) -> Result<u32, Stage> {
            self.events.push("launch");
            self.foreground = foreground;
            Ok(42)
        }
    }
    fn profile() -> Profile {
        let p = parse_uri("hy2://SYNTHETIC_DAEMON_PASSWORD@example.invalid#Test").unwrap();
        Profile {
            id: Uuid::new_v4(),
            revision: 1,
            split_routing: false,
            name: p.name,
            connection: p.connection,
        }
    }
    fn controller() -> Controller<Fake> {
        Controller::new(
            Fake {
                logged_in: true,
                ..Fake::default()
            },
            1000,
            Arc::new(AtomicBool::new(false)),
            vec![],
        )
    }

    #[test]
    fn disabled_remote_probe_does_not_claim_verified_remote_health() {
        let mut c = controller();
        c.backend.skip_remote_probe = true;
        c.connect(profile()).unwrap();
        assert_eq!(c.status.phase, Phase::Ready);
        assert!(c.status.last_health_unix.is_none());
        assert!(c.last_success.is_some());
        c.next_check = Instant::now();
        c.tick();
        assert_eq!(c.status.phase, Phase::Ready);
        assert!(c.status.last_health_unix.is_none());
    }

    #[test]
    fn ready_requires_probe_then_grant_and_pins_are_published_first() {
        let mut c = controller();
        let p = profile();
        c.connect(p.clone()).unwrap();
        assert_eq!(c.status.phase, Phase::Ready);
        assert_eq!(c.status.pinned, vec![ProfileRef::from(&p)]);
        let e = &c.backend.events;
        assert!(
            e.iter().position(|s| *s == "publish").unwrap()
                < e.iter().position(|s| *s == "prepare").unwrap()
        );
        assert!(
            e.iter().position(|s| *s == "probe").unwrap()
                < e.iter().position(|s| *s == "grant").unwrap()
        );
        assert!(
            !serde_json::to_string(&c.status)
                .unwrap()
                .contains("SYNTHETIC_DAEMON_PASSWORD")
        );
    }
    #[test]
    fn engine_probe_grant_and_publish_failures_never_report_ready() {
        for failure in 0..4 {
            let mut c = controller();
            match failure {
                0 => c.backend.fail_prepare = 1,
                1 => c.backend.probe_results.push_back(false),
                2 => c.backend.fail_grant = true,
                _ => c.backend.fail_publish = true,
            }
            assert!(c.connect(profile()).is_err());
            assert_ne!(c.status.phase, Phase::Ready);
        }
    }
    #[test]
    fn failed_switch_restores_previous_snapshot() {
        let mut c = controller();
        let old = profile();
        c.connect(old.clone()).unwrap();
        c.backend.fail_prepare = 1;
        assert!(c.connect(profile()).is_err());
        assert_eq!(c.status.phase, Phase::Ready);
        assert_eq!(c.status.target, Some(ProfileRef::from(&old)));
        assert_eq!(c.status.rolled_back, Some(true));
    }
    #[test]
    fn failed_rollback_is_isolated_and_keeps_pins_until_stop() {
        let mut c = controller();
        c.connect(profile()).unwrap();
        c.backend.fail_prepare = 2;
        assert!(c.connect(profile()).is_err());
        assert_eq!(c.status.phase, Phase::Isolated);
        assert!(!c.status.pinned.is_empty());
        c.disconnect().unwrap();
        assert!(c.status.pinned.is_empty());
    }
    #[test]
    fn stop_failure_remains_unknown_and_never_reopens() {
        let mut c = controller();
        c.connect(profile()).unwrap();
        c.backend.fail_close = true;
        assert!(c.disconnect().is_err());
        assert_eq!(c.status.phase, Phase::IsolationUnknown);
        assert!(!c.status.pinned.is_empty());
        assert!(
            c.handle(Request::Launch {
                argv: vec!["true".into()],
                cwd: "/".into(),
                environment: vec![],
                foreground: false,
            })
            .error
            .is_some()
        );
    }
    #[test]
    fn manual_stop_cancels_recovery_and_logout_revokes_wanted() {
        let mut c = controller();
        c.connect(profile()).unwrap();
        assert!(c.handle(Request::Disconnect).error.is_none());
        assert!(c.status.manual_stop);
        let count = c.backend.events.len();
        c.status.sessions = vec!["test".into()];
        c.next_check = Instant::now();
        c.tick();
        assert_eq!(c.backend.events.len(), count);
        c.connect(profile()).unwrap();
        c.backend.logged_in = false;
        c.next_check = Instant::now();
        c.tick();
        assert_eq!(c.status.phase, Phase::Idle);
        assert!(!c.status.wanted);
    }
    #[test]
    fn monitor_failure_closes_then_recovers_with_fresh_probe() {
        let mut c = controller();
        c.connect(profile()).unwrap();
        c.backend.probe_results.push_back(false);
        c.next_check = Instant::now();
        c.tick();
        assert_eq!(c.status.phase, Phase::Isolated);
        c.next_check = Instant::now();
        c.tick();
        assert_eq!(c.status.phase, Phase::Ready);
    }
    #[test]
    fn shutdown_and_missing_owner_cannot_open_or_launch() {
        let mut c = controller();
        c.stop.store(true, Ordering::Relaxed);
        assert!(c.connect(profile()).is_err());
        assert!(!c.backend.events.contains(&"grant"));
        let mut c = controller();
        c.backend.logged_in = false;
        assert_eq!(c.connect(profile()), Err(Error::NoSession));
        assert!(!c.backend.events.contains(&"prepare"));
    }
    #[test]
    fn launch_uses_monotonic_health_age() {
        let mut c = controller();
        c.connect(profile()).unwrap();
        c.last_success = Some(Instant::now() - Duration::from_secs(13));
        assert!(
            c.handle(Request::Launch {
                argv: vec!["true".into()],
                cwd: "/".into(),
                environment: vec![],
                foreground: false,
            })
            .error
            .is_some()
        );
        assert!(!c.backend.events.contains(&"launch"));
    }
    #[test]
    fn unix_credentials_version_limit_and_client_identity() {
        let uid = unsafe { libc::geteuid() };
        let (client, server) = UnixStream::pair().unwrap();
        let shared = Arc::new(Mutex::new(controller()));
        let other = shared.clone();
        let thread = thread::spawn(move || serve_stream(server, uid, &mut *other.lock().unwrap()));
        send(
            &client,
            &Frame {
                version: 999,
                request: Request::Status,
            },
        )
        .unwrap();
        let reply: Reply = receive(&client).unwrap();
        assert_eq!(reply.error, Some(Error::Protocol));
        thread.join().unwrap().unwrap();
        let (client, server) = UnixStream::pair().unwrap();
        assert_eq!(peer_uid(&client).unwrap(), uid);
        assert_eq!(
            serve_stream(server, uid.wrapping_add(1), &mut controller()),
            Err(Error::PermissionDenied)
        );
        // Separate pair: a bounded reader rejects a frame without newline.
        let (a, b) = UnixStream::pair().unwrap();
        let writer = thread::spawn(move || {
            let mut a = &a;
            a.write_all(&vec![b'x'; MAX_FRAME + 1]).unwrap();
        });
        assert!(receive::<Frame>(&b).is_err());
        writer.join().unwrap();
    }
    #[test]
    fn stale_autoconnect_never_undoes_manual_stop() {
        let mut c = controller();
        c.refresh_sessions();
        let generation = c.status.generation;
        c.handle(Request::Disconnect);
        let reply = c.handle(Request::AutoConnect {
            profile: Box::new(profile()),
            expected_generation: generation,
        });
        assert_eq!(reply.error, Some(Error::Conflict));
        assert!(c.status.manual_stop);
        assert!(!c.backend.events.contains(&"grant"));
        c.connect(profile()).unwrap();
        assert!(!c.status.manual_stop);
    }
    #[test]
    fn session_epoch_handles_missed_logout_and_logind_errors() {
        let mut c = controller();
        c.backend.sessions = Some(Ok(vec!["boot:old:1".into(), "boot:other:2".into()]));
        c.refresh_sessions();
        c.handle(Request::Disconnect);
        c.backend.sessions = Some(Ok(vec!["boot:old:1".into()]));
        c.refresh_sessions();
        assert!(c.status.manual_stop); // removing one login is not a new login
        c.backend.sessions = Some(Err(Stage::Login));
        c.refresh_sessions();
        assert!(c.status.manual_stop); // DBus failure is not logout
        c.backend.sessions = Some(Ok(vec!["boot:new:3".into()]));
        c.refresh_sessions();
        assert!(!c.status.manual_stop); // even when empty interval was missed
        let generation = c.status.generation;
        assert!(
            c.handle(Request::AutoConnect {
                profile: Box::new(profile()),
                expected_generation: generation
            })
            .error
            .is_none()
        );
        c.backend.sessions = Some(Err(Stage::Login));
        c.next_check = Instant::now();
        c.tick();
        assert_eq!(c.status.phase, Phase::Isolated);
    }
    #[test]
    fn uncertain_close_cannot_grow_pins_without_bound() {
        let mut c = controller();
        c.backend.fail_close = true;
        for _ in 0..16 {
            assert!(c.connect(profile()).is_err());
        }
        assert_eq!(c.status.pinned.len(), 16);
        assert_eq!(c.connect(profile()), Err(Error::Limit));
        assert!(serde_json::to_vec(&c.status).unwrap().len() < MAX_FRAME);
    }
    #[test]
    fn slow_trickle_has_a_total_frame_deadline() {
        let (mut a, b) = UnixStream::pair().unwrap();
        let writer = thread::spawn(move || {
            for _ in 0..100 {
                if a.write_all(b" ").is_err() {
                    break;
                }
                thread::sleep(Duration::from_millis(10));
            }
        });
        let started = Instant::now();
        assert!(receive_for::<Frame>(&b, Duration::from_millis(100)).is_err());
        assert!(started.elapsed() < Duration::from_millis(500));
        drop(b);
        writer.join().unwrap();
    }
    #[test]
    fn unavailable_daemon_errors_for_status_and_disconnect() {
        let root = std::env::temp_dir().join(format!("snow-offline-{}", Uuid::new_v4()));
        let client = Client {
            root,
            expected_uid: 0,
        };
        for request in [Request::Status, Request::Disconnect] {
            assert!(matches!(
                client.request(request),
                Err(Error::DaemonUnavailable)
            ));
        }
    }

    #[test]
    fn foreground_request_requires_descriptors_and_ready() {
        let mut c = controller();
        let request = || Frame {
            version: 1,
            request: Request::Launch {
                argv: vec!["true".into()],
                cwd: "/".into(),
                environment: vec![],
                foreground: true,
            },
        };
        let round_trip = |c: &mut Controller<Fake>, fds: &[_]| {
            let (client, server) = UnixStream::pair().unwrap();
            send_with_fds(&client, &request(), fds).unwrap();
            serve_stream(server, unsafe { libc::geteuid() }, c).unwrap();
            receive::<Reply>(&client).unwrap()
        };
        let null = fs::File::options()
            .read(true)
            .write(true)
            .open("/dev/null")
            .unwrap();
        let (_client, server) = UnixStream::pair().unwrap();
        let fds = [
            null.as_raw_fd(),
            null.as_raw_fd(),
            null.as_raw_fd(),
            server.as_raw_fd(),
        ];
        assert_eq!(round_trip(&mut c, &fds).error, Some(Error::Backend));
        c.connect(profile()).unwrap();
        assert_eq!(round_trip(&mut c, &[]).error, Some(Error::Protocol));
        assert!(c.backend.foreground.is_none());
        assert_eq!(round_trip(&mut c, &fds).launched_pid, Some(42));
        assert!(c.backend.foreground.is_some());
    }

    #[test]
    fn authenticated_status_protects_active_uuid_until_confirmed_stop() {
        use std::os::unix::net::UnixListener;
        let root = std::env::temp_dir().join(format!("snow-pins-{}", Uuid::new_v4()));
        fs::create_dir(&root).unwrap();
        let listener = UnixListener::bind(root.join("control.sock")).unwrap();
        let uid = unsafe { libc::geteuid() };
        let mut c = controller();
        let p = profile();
        c.connect(p.clone()).unwrap();
        let server = thread::spawn(move || {
            for _ in 0..3 {
                let (stream, _) = listener.accept().unwrap();
                serve_stream(stream, uid, &mut c).unwrap();
            }
        });
        let client = Client {
            root: root.clone(),
            expected_uid: uid,
        };
        assert_eq!(client.protect(p.id), Err(Error::Busy));
        assert!(client.request(Request::Disconnect).unwrap().error.is_none());
        assert_eq!(client.protect(p.id), Ok(()));
        server.join().unwrap();
        fs::remove_file(root.join("control.sock")).unwrap();
        fs::remove_dir(root).unwrap();
    }
    #[test]
    fn server_identity_is_checked_before_transmitting_a_secret() {
        use std::os::unix::net::UnixListener;
        let root = std::env::temp_dir().join(format!("snow-peer-{}", Uuid::new_v4()));
        fs::create_dir(&root).unwrap();
        let listener = UnixListener::bind(root.join("control.sock")).unwrap();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(1)))
                .unwrap();
            let mut bytes = [0; 1024];
            assert_eq!(stream.read(&mut bytes).unwrap(), 0);
        });
        let client = Client {
            root: root.clone(),
            expected_uid: unsafe { libc::geteuid() }.wrapping_add(1),
        };
        assert!(matches!(
            client.request(Request::Connect {
                profile: Box::new(profile())
            }),
            Err(Error::PermissionDenied)
        ));
        server.join().unwrap();
        fs::remove_file(root.join("control.sock")).unwrap();
        fs::remove_dir(root).unwrap();
    }
    #[test]
    fn launch_rejects_privileged_environment_and_incomplete_arguments() {
        use super::linux::validate_launch;
        assert!(validate_launch(&[], "/", &[]).is_err());
        assert!(validate_launch(&["true".into()], "relative", &[]).is_err());
        assert!(
            validate_launch(
                &["true".into()],
                "/",
                &[("LD_PRELOAD".into(), "/tmp/anything".into())]
            )
            .is_err()
        );
        assert!(
            validate_launch(
                &["/usr/bin/true".into(), "a b".into()],
                "/",
                &[("DISPLAY".into(), ":0".into())]
            )
            .is_ok()
        );
    }
}
