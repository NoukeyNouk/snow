//! Explicit administrator installation; never called by connect or daemon startup.
use crate::{
    daemon::linux::{Account, atomic},
    error::Error,
};
use std::{
    fs::{self, File},
    io::{ErrorKind, Read},
    os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    path::Path,
    process::{Command, Stdio},
};

pub const DAEMON_UNIT: &str = include_str!("../packaging/systemd/snow-clientd.service");
pub const ENGINE_UNIT: &str = include_str!("../packaging/systemd/snow-client-engine@.service");
pub fn session_unit(uid: u32) -> String {
    include_str!("../packaging/systemd/snow-client-session.service.in")
        .replace("@OWNER_UID@", &uid.to_string())
}

fn root_dir(path: &Path) -> Result<(), Error> {
    match fs::create_dir(path) {
        Ok(()) => fs::set_permissions(path, fs::Permissions::from_mode(0o755))
            .map_err(|_| Error::Storage)?,
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => (),
        Err(_) => return Err(Error::Storage),
    }
    let m = fs::symlink_metadata(path).map_err(|_| Error::UnsafeStorage)?;
    if !m.is_dir() || m.uid() != 0 || m.mode() & 0o022 != 0 {
        return Err(Error::UnsafeStorage);
    }
    Ok(())
}
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct EngineIdentity {
    uid: u32,
    gid: u32,
}
fn private_bytes(path: &Path) -> Result<Vec<u8>, Error> {
    let f = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .map_err(|_| Error::UnsafeStorage)?;
    let m = f.metadata().map_err(|_| Error::UnsafeStorage)?;
    if !m.is_file() || m.uid() != 0 || m.nlink() != 1 || m.mode() & 0o7777 != 0o600 {
        return Err(Error::UnsafeStorage);
    }
    let mut bytes = vec![];
    f.take(4097)
        .read_to_end(&mut bytes)
        .map_err(|_| Error::Storage)?;
    if bytes.len() > 4096 {
        return Err(Error::Limit);
    }
    Ok(bytes)
}
fn check_engine(account: &Account) -> Result<(), Error> {
    if account.uid == 0
        || account.home != "/nonexistent"
        || !["/usr/bin/nologin", "/sbin/nologin", "/usr/sbin/nologin"]
            .contains(&account.shell.as_str())
        || account.groups != vec![account.gid]
    {
        return Err(Error::PermissionDenied);
    }
    let passwd = fs::read_to_string("/etc/passwd").map_err(|_| Error::Storage)?;
    for line in passwd.lines() {
        let p: Vec<_> = line.split(':').collect();
        if p.len() == 7
            && p[0] != account.name
            && (p[2].parse::<u32>().ok() == Some(account.uid)
                || p[3].parse::<u32>().ok() == Some(account.gid))
        {
            return Err(Error::PermissionDenied);
        }
    }
    let groups = fs::read_to_string("/etc/group").map_err(|_| Error::Storage)?;
    if !groups.lines().any(|l| {
        let p: Vec<_> = l.split(':').collect();
        p.len() == 4
            && p[0] == "snow-client-engine"
            && p[2].parse::<u32>().ok() == Some(account.gid)
            && p[3].is_empty()
    }) {
        return Err(Error::PermissionDenied);
    }
    Ok(())
}
pub(crate) fn engine_account() -> Result<Account, Error> {
    let record: EngineIdentity = serde_json::from_slice(&private_bytes(Path::new(
        "/etc/snow-client/engine-identity.json",
    ))?)
    .map_err(|_| Error::UnsafeStorage)?;
    let account = Account::by_name("snow-client-engine")?;
    check_engine(&account)?;
    if account.uid != record.uid || account.gid != record.gid {
        return Err(Error::PermissionDenied);
    }
    Ok(account)
}
fn owner_matches(bytes: &[u8], uid: u32) -> bool {
    bytes == format!("SNOW_CLIENT_OWNER_UID={uid}\n").as_bytes()
}
fn lock_installation(uid: u32) -> Result<File, Error> {
    // SAFETY: identity query only. Installation must be an explicit root command.
    if unsafe { libc::geteuid() } != 0 || uid == 0 {
        return Err(Error::PermissionDenied);
    }
    Account::by_uid(uid)?;
    let directory = Path::new("/etc/snow-client");
    root_dir(directory)?;
    let lock = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_DIRECTORY)
        .open(directory)
        .map_err(|_| Error::Storage)?;
    lock.lock().map_err(|_| Error::Storage)?;
    Ok(lock)
}

fn configure_owner(uid: u32) -> Result<(), Error> {
    let owner_path = Path::new("/etc/snow-client/owner.conf");
    let owner_configured = match fs::symlink_metadata(owner_path) {
        Ok(_) => {
            if !owner_matches(&private_bytes(owner_path)?, uid) {
                eprintln!("Snow Client уже настроен для другого UID.");
                return Err(Error::Conflict);
            }
            true
        }
        Err(e) if e.kind() == ErrorKind::NotFound => {
            // Existing runtime state without installation identity needs explicit admin recovery.
            if Path::new("/run/snow-client/state").exists() {
                return Err(Error::UnsafeStorage);
            }
            false
        }
        Err(_) => return Err(Error::UnsafeStorage),
    };

    for dependency in [
        "/usr/bin/sing-box",
        "/usr/bin/ip",
        "/usr/bin/nft",
        "/usr/bin/curl",
        "/usr/bin/loginctl",
        "/usr/bin/systemctl",
        "/usr/bin/sysctl",
    ] {
        if !Path::new(dependency).is_file() {
            return Err(Error::Unsupported);
        }
    }
    if Account::by_name("snow-client-engine").is_ok() {
        if engine_account()?.uid == uid {
            return Err(Error::PermissionDenied);
        }
    } else {
        if Path::new("/etc/snow-client/engine-identity.json").exists() {
            return Err(Error::UnsafeStorage);
        }
        if !Command::new("/usr/bin/useradd")
            .args([
                "--system",
                "--user-group",
                "--no-create-home",
                "--home-dir",
                "/nonexistent",
                "--shell",
                "/usr/bin/nologin",
                "snow-client-engine",
            ])
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .status()
            .map_err(|_| Error::Storage)?
            .success()
        {
            return Err(Error::PermissionDenied);
        }
        let account = Account::by_name("snow-client-engine")?;
        check_engine(&account)?;
        if account.uid == uid {
            return Err(Error::PermissionDenied);
        }
        atomic(
            Path::new("/etc/snow-client/engine-identity.json"),
            &serde_json::to_vec(&EngineIdentity {
                uid: account.uid,
                gid: account.gid,
            })
            .map_err(|_| Error::Storage)?,
            0o600,
        )?;
    }
    if !owner_configured {
        atomic(
            owner_path,
            format!("SNOW_CLIENT_OWNER_UID={uid}\n").as_bytes(),
            0o600,
        )?;
    }
    Ok(())
}

fn systemctl(args: &[&str]) -> Result<(), Error> {
    if !Command::new("/usr/bin/systemctl")
        .args(args)
        .status()
        .map_err(|_| Error::Storage)?
        .success()
    {
        return Err(Error::Backend);
    }
    Ok(())
}

pub fn setup_package(uid: u32) -> Result<(), Error> {
    let _lock = lock_installation(uid)?;
    systemctl(&["daemon-reload"])?;
    for (unit, path) in [
        (
            "snow-clientd.service".to_owned(),
            "/usr/lib/systemd/system/snow-clientd.service",
        ),
        (
            format!("snow-client-engine@{uid}.service"),
            "/usr/lib/systemd/system/snow-client-engine@.service",
        ),
    ] {
        let loaded = Command::new("/usr/bin/systemctl")
            .args(["show", "--property=FragmentPath", "--value", &unit])
            .output()
            .map_err(|_| Error::Backend)?;
        if !loaded.status.success() || loaded.stdout.strip_suffix(b"\n") != Some(path.as_bytes()) {
            eprintln!(
                "Пакетная служба {unit} недоступна. Проверьте установку пакета и прежние unit-файлы Snow Client."
            );
            return Err(Error::Backend);
        }
    }
    root_dir(Path::new("/etc/netns"))?;
    configure_owner(uid)?;
    systemctl(&["enable", "--now", "snow-clientd.service"])
}

pub fn install(uid: u32) -> Result<(), Error> {
    let _lock = lock_installation(uid)?;
    if Command::new("/usr/bin/systemctl")
        .args(["is-active", "--quiet", "snow-clientd.service"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|_| Error::Storage)?
        .success()
    {
        return Err(Error::Busy);
    }
    configure_owner(uid)?;
    for path in [
        "/usr/local/lib",
        "/usr/local/lib/snow-client",
        "/usr/local/bin",
        "/etc/snow-client",
        "/etc/systemd/system",
        "/etc/systemd/user",
        "/etc/netns",
    ] {
        root_dir(Path::new(path))?;
    }
    let mut binary = vec![];
    let executable = File::open("/proc/self/exe").map_err(|_| Error::Storage)?;
    if executable.metadata().map_err(|_| Error::Storage)?.len() > 128 * 1024 * 1024 {
        return Err(Error::Limit);
    }
    executable
        .take(128 * 1024 * 1024)
        .read_to_end(&mut binary)
        .map_err(|_| Error::Storage)?;
    atomic(
        Path::new("/usr/local/lib/snow-client/snow-client"),
        &binary,
        0o755,
    )?;
    // A second ordinary binary, not setuid; the private daemon owns privileges.
    atomic(Path::new("/usr/local/bin/snow-client"), &binary, 0o755)?;
    atomic(
        Path::new("/etc/systemd/system/snow-clientd.service"),
        DAEMON_UNIT.as_bytes(),
        0o644,
    )?;
    atomic(
        Path::new("/etc/systemd/system/snow-client-engine@.service"),
        ENGINE_UNIT.as_bytes(),
        0o644,
    )?;
    atomic(
        Path::new("/etc/systemd/user/snow-client-session.service"),
        session_unit(uid).as_bytes(),
        0o644,
    )?;
    for directory in ["/usr/local/lib/snow-client", "/etc/snow-client"] {
        fs::set_permissions(directory, fs::Permissions::from_mode(0o755))
            .map_err(|_| Error::Storage)?;
    }
    systemctl(&["daemon-reload"])
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn owner_migration_is_not_implicit() {
        assert!(owner_matches(b"SNOW_CLIENT_OWNER_UID=1000\n", 1000));
        assert!(!owner_matches(b"SNOW_CLIENT_OWNER_UID=1000\n", 1001));
        assert!(!owner_matches(b"SNOW_CLIENT_OWNER_UID=0\n", 1000));
    }
}
