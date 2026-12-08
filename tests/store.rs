mod common;
use common::{HY2, Temp, VLESS};
use snow_client::{error::Error, import::parse_uri, store::Store};
use std::{
    fs,
    os::unix::fs::{MetadataExt, PermissionsExt, symlink},
};

#[test]
fn catalog_roundtrip_private_modes_and_selection() {
    let temp = Temp::new();
    let store = Store::open(temp.data()).unwrap();
    let p = store
        .import(parse_uri(HY2).unwrap(), Some("Home".into()))
        .unwrap();
    store.select(p.id, 1).unwrap();
    let list = Store::open(temp.data()).unwrap().list().unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].name, "Home");
    assert!(list[0].selected);
    assert!(
        !serde_json::to_string(&list)
            .unwrap()
            .contains("SYNTHETIC_PASSWORD")
    );
    assert_eq!(fs::metadata(temp.data()).unwrap().mode() & 0o7777, 0o700);
    for name in ["profiles.json", "catalog.lock"] {
        assert_eq!(
            fs::metadata(temp.data().join(name)).unwrap().mode() & 0o7777,
            0o600
        );
    }
}

#[test]
fn edit_replace_delete_and_revision_conflicts() {
    let temp = Temp::new();
    let store = Store::open(temp.data()).unwrap();
    let p = store.import(parse_uri(HY2).unwrap(), None).unwrap();
    store.rename(p.id, 1, "Renamed".into()).unwrap();
    assert_eq!(store.rename(p.id, 1, "Stale".into()), Err(Error::Conflict));
    assert_eq!(store.remove(p.id, 1), Err(Error::Conflict));
    assert_eq!(store.select(p.id, 1), Err(Error::Conflict));
    store.replace(p.id, 2, parse_uri(VLESS).unwrap()).unwrap();
    let p = store.list().unwrap().remove(0);
    assert_eq!(p.revision, 3);
    assert_eq!(p.name, "Renamed");
    assert_eq!(p.protocol, "vless");
    store.select(p.id, 3).unwrap();
    store.remove(p.id, 3).unwrap();
    assert!(store.list().unwrap().is_empty());
    assert_eq!(store.select(p.id, 3), Err(Error::NotFound));
}

#[test]
fn invalid_change_keeps_exact_previous_revision() {
    let temp = Temp::new();
    let store = Store::open(temp.data()).unwrap();
    let p = store.import(parse_uri(HY2).unwrap(), None).unwrap();
    let before = fs::read(temp.data().join("profiles.json")).unwrap();
    assert_eq!(
        store.rename(p.id, 1, "escape\u{1b}name".into()),
        Err(Error::InvalidName)
    );
    assert_eq!(store.rename(p.id, 99, "Good".into()), Err(Error::Conflict));
    assert_eq!(fs::read(temp.data().join("profiles.json")).unwrap(), before);
}

#[test]
fn corrupt_and_unknown_catalogs_are_not_overwritten() {
    let temp = Temp::new();
    let store = Store::open(temp.data()).unwrap();
    store.import(parse_uri(HY2).unwrap(), None).unwrap();
    for content in [
        b"{broken".as_slice(),
        br#"{"schema_version":999,"selected":null,"profiles":[]}"#.as_slice(),
        br#"{"schema_version":1,"selected":null,"profiles":[],"extra":"SYNTHETIC_PASSWORD"}"#
            .as_slice(),
    ] {
        fs::write(temp.data().join("profiles.json"), content).unwrap();
        assert!(matches!(store.list(), Err(Error::CorruptStorage)));
        assert!(matches!(
            store.import(parse_uri(HY2).unwrap(), None),
            Err(Error::CorruptStorage)
        ));
        assert_eq!(
            fs::read(temp.data().join("profiles.json")).unwrap(),
            content
        );
    }
}

#[test]
fn symlinks_hardlinks_and_public_files_are_rejected() {
    let temp = Temp::new();
    let store = Store::open(temp.data()).unwrap();
    store.import(parse_uri(HY2).unwrap(), None).unwrap();
    let file = temp.data().join("profiles.json");
    fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(matches!(store.list(), Err(Error::UnsafeStorage)));
    fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
    let backup = temp.0.join("backup");
    fs::hard_link(&file, &backup).unwrap();
    assert!(matches!(store.list(), Err(Error::UnsafeStorage)));
    fs::remove_file(&file).unwrap();
    symlink(&backup, &file).unwrap();
    let before = fs::read(&backup).unwrap();
    assert!(matches!(store.list(), Err(Error::UnsafeStorage)));
    assert!(matches!(
        store.import(parse_uri(HY2).unwrap(), None),
        Err(Error::UnsafeStorage)
    ));
    assert_eq!(fs::read(&backup).unwrap(), before);
    let linked = temp.0.join("linked");
    symlink(temp.data(), &linked).unwrap();
    assert!(matches!(Store::open(linked), Err(Error::UnsafeStorage)));
}

#[test]
fn lock_inode_and_root_directory_must_remain_private() {
    let temp = Temp::new();
    let store = Store::open(temp.data()).unwrap();
    store.list().unwrap();
    let lock = temp.data().join("catalog.lock");
    fs::set_permissions(&lock, fs::Permissions::from_mode(0o666)).unwrap();
    assert!(matches!(store.list(), Err(Error::UnsafeStorage)));
    fs::set_permissions(&lock, fs::Permissions::from_mode(0o600)).unwrap();
    fs::set_permissions(temp.data(), fs::Permissions::from_mode(0o755)).unwrap();
    assert!(matches!(store.list(), Err(Error::UnsafeStorage)));
    assert!(matches!(
        Store::open(temp.data()),
        Err(Error::UnsafeStorage)
    ));
}

#[test]
fn concurrent_writers_do_not_lose_profiles() {
    let temp = Temp::new();
    let threads: Vec<_> = (0..12)
        .map(|i| {
            let path = temp.data();
            std::thread::spawn(move || {
                Store::open(path)
                    .unwrap()
                    .import(parse_uri(HY2).unwrap(), Some(format!("Profile {i}")))
                    .unwrap();
            })
        })
        .collect();
    for thread in threads {
        thread.join().unwrap();
    }
    let list = Store::open(temp.data()).unwrap().list().unwrap();
    assert_eq!(list.len(), 12);
}

#[test]
fn public_view_and_debug_sanitize_old_secret_labels() {
    use snow_client::model::Profile;
    let imported = parse_uri(HY2).unwrap();
    let profile = Profile {
        id: uuid::Uuid::new_v4(),
        revision: 1,
        split_routing: false,
        name: "SYNTHETIC_PASSWORD".into(),
        connection: imported.connection,
    };
    assert!(!format!("{profile:?}").contains("SYNTHETIC_PASSWORD"));
    assert!(
        !serde_json::to_string(&profile.summary(None))
            .unwrap()
            .contains("SYNTHETIC_PASSWORD")
    );
    let temp = Temp::new();
    let store = Store::open(temp.data()).unwrap();
    assert!(matches!(
        store.import(parse_uri(HY2).unwrap(), Some("SYNTHETIC_PASSWORD".into())),
        Err(Error::InvalidName)
    ));
    let p = store.import(parse_uri(HY2).unwrap(), None).unwrap();
    assert_eq!(
        store.rename(p.id, 1, "name\u{202e}end".into()),
        Err(Error::InvalidName)
    );
    assert_eq!(
        store.rename(p.id, 1, "SYNTHETIC_PASSWORD".into()),
        Err(Error::InvalidName)
    );
}

#[test]
fn split_preference_is_revisioned_idempotent_and_backwards_compatible() {
    let temp = Temp::new();
    let store = Store::open(temp.data()).unwrap();
    assert!(store.set_split(true).is_err());
    let p = store.import(parse_uri(HY2).unwrap(), None).unwrap();
    store.select(p.id, p.revision).unwrap();
    store.set_split(true).unwrap();
    store.set_split(true).unwrap();
    store
        .with_profile(None, None, |p| {
            assert!(p.split_routing);
            assert_eq!(p.revision, 2);
            let mut old = serde_json::to_value(p).unwrap();
            old.as_object_mut().unwrap().remove("split_routing");
            let old: snow_client::model::Profile = serde_json::from_value(old).unwrap();
            assert!(!old.split_routing);
            Ok(())
        })
        .unwrap();
    store.set_split(false).unwrap();
    assert!(!store.list().unwrap()[0].split_routing);
    assert_eq!(store.list().unwrap()[0].revision, 3);
}
