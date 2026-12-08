use crate::{
    error::Error,
    import::ImportedProfile,
    model::{Profile, ProfileSummary, validate_name},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    fs::{self, DirBuilder, File, OpenOptions},
    io::{Read, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Component, Path, PathBuf},
};
use uuid::Uuid;

const MAX_STORE_BYTES: u64 = 8 * 1024 * 1024;
const MAX_PROFILES: usize = 1000;

#[derive(Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct Catalog {
    schema_version: u32,
    selected: Option<Uuid>,
    profiles: Vec<Profile>,
}

pub struct Store {
    root: PathBuf,
}

// Reads the effective UID only; never changes credentials or network state.
fn uid() -> u32 {
    unsafe { libc::geteuid() }
}

impl Store {
    pub fn open(root: impl AsRef<Path>) -> Result<Self, Error> {
        let root = root.as_ref();
        if !root.is_absolute() || root == Path::new("/") {
            return Err(Error::UnsafeStorage);
        }
        let mut path = PathBuf::new();
        for component in root.components() {
            match component {
                Component::RootDir | Component::Normal(_) => path.push(component.as_os_str()),
                _ => return Err(Error::UnsafeStorage),
            }
            match DirBuilder::new().mode(0o700).create(&path) {
                Ok(()) => {
                    let meta = fs::symlink_metadata(&path).map_err(|_| Error::Storage)?;
                    if !meta.is_dir() || meta.uid() != uid() {
                        return Err(Error::UnsafeStorage);
                    }
                    // Only our newly-created directory, inside a previously checked parent.
                    fs::set_permissions(&path, fs::Permissions::from_mode(0o700))
                        .map_err(|_| Error::Storage)?;
                    if let Some(parent) = path.parent() {
                        File::open(parent)
                            .and_then(|dir| dir.sync_all())
                            .map_err(|_| Error::Storage)?;
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => (),
                Err(_) => return Err(Error::Storage),
            }
            let meta = fs::symlink_metadata(&path).map_err(|_| Error::Storage)?;
            let writable = meta.mode() & 0o022 != 0;
            let sticky_root = meta.uid() == 0 && meta.mode() & 0o1000 != 0;
            if !meta.is_dir()
                || (meta.uid() != uid() && meta.uid() != 0)
                || (writable && !sticky_root)
            {
                return Err(Error::UnsafeStorage);
            }
        }
        let meta = fs::symlink_metadata(root).map_err(|_| Error::Storage)?;
        if meta.uid() != uid() || meta.mode() & 0o7777 != 0o700 {
            return Err(Error::UnsafeStorage);
        }
        Ok(Self {
            root: root.to_owned(),
        })
    }

    fn private_file(&self, name: &str, create: bool) -> Result<File, Error> {
        let path = self.root.join(name);
        let file = loop {
            let mut options = OpenOptions::new();
            options
                .read(true)
                .write(create)
                .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK);
            match options.open(&path) {
                Ok(file) => break file,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound && create => {
                    match options.create_new(true).mode(0o600).open(&path) {
                        Ok(file) => {
                            file.set_permissions(fs::Permissions::from_mode(0o600))
                                .map_err(|_| Error::Storage)?;
                            break file;
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                        Err(_) => return Err(Error::Storage),
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(Error::NotFound),
                Err(e) if e.raw_os_error() == Some(libc::ELOOP) => {
                    return Err(Error::UnsafeStorage);
                }
                Err(_) => return Err(Error::Storage),
            }
        };
        let meta = file.metadata().map_err(|_| Error::Storage)?;
        if !meta.is_file()
            || meta.uid() != uid()
            || meta.mode() & 0o7777 != 0o600
            || meta.nlink() != 1
        {
            return Err(Error::UnsafeStorage);
        }
        Ok(file)
    }

    fn lock(&self) -> Result<File, Error> {
        let meta = fs::symlink_metadata(&self.root).map_err(|_| Error::Storage)?;
        if !meta.is_dir() || meta.uid() != uid() || meta.mode() & 0o7777 != 0o700 {
            return Err(Error::UnsafeStorage);
        }
        // A stable, never-replaced lock inode serializes readers and writers.
        let lock = self.private_file("catalog.lock", true)?;
        lock.lock().map_err(|_| Error::Storage)?;
        Ok(lock)
    }

    fn load(&self) -> Result<Catalog, Error> {
        let file = match self.private_file("profiles.json", false) {
            Ok(file) => file,
            Err(Error::NotFound) => {
                return Ok(Catalog {
                    schema_version: 1,
                    ..Catalog::default()
                });
            }
            Err(e) => return Err(e),
        };
        let mut bytes = Vec::new();
        file.take(MAX_STORE_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| Error::Storage)?;
        if bytes.len() as u64 > MAX_STORE_BYTES {
            return Err(Error::Limit);
        }
        let catalog: Catalog = serde_json::from_slice(&bytes).map_err(|_| Error::CorruptStorage)?;
        let mut ids = HashSet::new();
        if catalog.schema_version != 1 || catalog.profiles.len() > MAX_PROFILES {
            return Err(Error::CorruptStorage);
        }
        for p in &catalog.profiles {
            if p.revision == 0
                || !ids.insert(p.id)
                || validate_name(&p.name).is_err()
                || p.connection.validate().is_err()
            {
                return Err(Error::CorruptStorage);
            }
        }
        if catalog.selected.is_some_and(|id| !ids.contains(&id)) {
            return Err(Error::CorruptStorage);
        }
        Ok(catalog)
    }

    fn save(&self, catalog: &Catalog) -> Result<(), Error> {
        let bytes = serde_json::to_vec(catalog).map_err(|_| Error::Storage)?;
        if bytes.len() as u64 > MAX_STORE_BYTES {
            return Err(Error::Limit);
        }
        let path = self.root.join(format!(".profiles-{}.tmp", Uuid::new_v4()));
        let mut created = false;
        let result = (|| {
            let mut temp = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
                .open(&path)
                .map_err(|_| Error::Storage)?;
            created = true;
            temp.set_permissions(fs::Permissions::from_mode(0o600))
                .map_err(|_| Error::Storage)?;
            temp.write_all(&bytes).map_err(|_| Error::Storage)?;
            temp.sync_all().map_err(|_| Error::Storage)?;
            fs::rename(&path, self.root.join("profiles.json")).map_err(|_| Error::Storage)?;
            File::open(&self.root)
                .and_then(|dir| dir.sync_all())
                .map_err(|_| Error::CommitUncertain)
        })();
        // Only our unpredictable, create_new temporary pathname is removed.
        if created {
            let _ = fs::remove_file(path);
        }
        result
    }

    pub fn list(&self) -> Result<Vec<ProfileSummary>, Error> {
        let _lock = self.lock()?;
        let catalog = self.load()?;
        let mut list: Vec<_> = catalog
            .profiles
            .iter()
            .map(|p| p.summary(catalog.selected))
            .collect();
        list.sort_by(|a, b| a.name.cmp(&b.name).then(a.id.cmp(&b.id)));
        Ok(list)
    }

    pub fn import(
        &self,
        imported: ImportedProfile,
        name: Option<String>,
    ) -> Result<ProfileSummary, Error> {
        let name = name.unwrap_or(imported.name);
        validate_name(&name)?;
        imported.connection.validate()?;
        if !imported.connection.safe_label(&name) {
            return Err(Error::InvalidName);
        }
        let _lock = self.lock()?;
        let mut catalog = self.load()?;
        if catalog.profiles.len() >= MAX_PROFILES {
            return Err(Error::Limit);
        }
        let profile = Profile {
            id: Uuid::new_v4(),
            revision: 1,
            split_routing: false,
            name,
            connection: imported.connection,
        };
        let summary = profile.summary(catalog.selected);
        catalog.profiles.push(profile);
        self.save(&catalog)?;
        Ok(summary)
    }

    pub fn rename(&self, id: Uuid, revision: u64, name: String) -> Result<(), Error> {
        validate_name(&name)?;
        self.edit(id, revision, |p| {
            if !p.connection.safe_label(&name) {
                return Err(Error::InvalidName);
            }
            p.name = name;
            Ok(())
        })
    }

    pub fn replace(&self, id: Uuid, revision: u64, imported: ImportedProfile) -> Result<(), Error> {
        imported.connection.validate()?;
        self.edit(id, revision, |p| {
            if !imported.connection.safe_label(&p.name) {
                return Err(Error::InvalidName);
            }
            p.connection = imported.connection;
            Ok(())
        })
    }

    fn edit(
        &self,
        id: Uuid,
        revision: u64,
        update: impl FnOnce(&mut Profile) -> Result<(), Error>,
    ) -> Result<(), Error> {
        let _lock = self.lock()?;
        let mut catalog = self.load()?;
        let p = catalog
            .profiles
            .iter_mut()
            .find(|p| p.id == id)
            .ok_or(Error::NotFound)?;
        if p.revision != revision {
            return Err(Error::Conflict);
        }
        update(p)?;
        p.revision = p.revision.checked_add(1).ok_or(Error::Limit)?;
        self.save(&catalog)
    }

    pub fn remove(&self, id: Uuid, revision: u64) -> Result<(), Error> {
        let _lock = self.lock()?;
        let mut catalog = self.load()?;
        let p = catalog
            .profiles
            .iter()
            .find(|p| p.id == id)
            .ok_or(Error::NotFound)?;
        if p.revision != revision {
            return Err(Error::Conflict);
        }
        crate::daemon::Client::default().protect(id)?;
        catalog.profiles.retain(|p| p.id != id);
        if catalog.selected == Some(id) {
            catalog.selected = None;
        }
        self.save(&catalog)
    }

    /// Hold the catalog lock until the daemon has durably registered its pin.
    /// The daemon never reads the user store, so there is no reverse lock edge.
    pub fn with_profile<T>(
        &self,
        id: Option<Uuid>,
        revision: Option<u64>,
        callback: impl FnOnce(&Profile) -> Result<T, Error>,
    ) -> Result<T, Error> {
        let _lock = self.lock()?;
        let catalog = self.load()?;
        let id = id.or(catalog.selected).ok_or(Error::NotFound)?;
        let profile = catalog
            .profiles
            .iter()
            .find(|p| p.id == id)
            .ok_or(Error::NotFound)?;
        if revision.is_some_and(|rev| rev != profile.revision) {
            return Err(Error::Conflict);
        }
        callback(profile)
    }

    /// Persist the selected profile's routing preference; connect applies it.
    pub fn set_split(&self, enabled: bool) -> Result<(), Error> {
        let _lock = self.lock()?;
        let mut catalog = self.load()?;
        let id = catalog.selected.ok_or(Error::NotFound)?;
        let profile = catalog
            .profiles
            .iter_mut()
            .find(|p| p.id == id)
            .ok_or(Error::NotFound)?;
        if profile.split_routing != enabled {
            profile.split_routing = enabled;
            profile.revision = profile.revision.checked_add(1).ok_or(Error::Limit)?;
            self.save(&catalog)?;
        }
        Ok(())
    }

    /// Selection persists preference only. It never means an active connection.
    pub fn select(&self, id: Uuid, revision: u64) -> Result<(), Error> {
        let _lock = self.lock()?;
        let mut catalog = self.load()?;
        let p = catalog
            .profiles
            .iter()
            .find(|p| p.id == id)
            .ok_or(Error::NotFound)?;
        if p.revision != revision {
            return Err(Error::Conflict);
        }
        catalog.selected = Some(id);
        self.save(&catalog)
    }
}
