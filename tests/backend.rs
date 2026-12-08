mod common;
use common::{HY2, Temp, VLESS};
use snow_client::{backend, import::parse_uri, install};
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    process::{Command, Stdio},
};

#[test]
fn templates_have_no_host_routes_direct_fallback_or_ui_dependency() {
    let profile = parse_uri(HY2).unwrap();
    let config = backend::engine_config(&profile.connection, 1000).unwrap();
    assert_eq!(config["inbounds"][0]["address"], serde_json::json!([]));
    assert_eq!(config["inbounds"][0]["auto_route"], false);
    assert_eq!(config["inbounds"][0]["auto_redirect"], false);
    assert_eq!(config["route"]["final"], "proxy");
    assert_eq!(config["outbounds"].as_array().unwrap().len(), 1);
    assert!(backend::engine_config(&profile.connection, 0).is_err());
    assert!(backend::firewall(1000).contains("policy drop"));
    assert!(backend::firewall(1000).contains("flags timeout"));
    assert!(backend::refresh(1000).contains("1000 timeout 12s"));
    assert!(install::ENGINE_UNIT.contains("LoadCredential="));
    assert!(install::ENGINE_UNIT.contains("ExecStartPre=/usr/bin/sing-box check"));
    assert!(install::DAEMON_UNIT.contains("ProtectSystem=no"));
    assert!(!install::DAEMON_UNIT.contains("ReadWritePaths="));
    assert!(!install::DAEMON_UNIT.contains("CAP_FOWNER"));
    assert!(!install::ENGINE_UNIT.contains("CAP_SYS_ADMIN"));
    assert!(install::session_unit(1000).contains("ConditionUser=1000"));
}

#[test]
fn installed_sing_box_checks_synthetic_full_configs_without_starting() {
    // check validates only configuration; no daemon/netns/root operation here.
    if !std::path::Path::new("/usr/bin/sing-box").exists() {
        return;
    }
    let temp = Temp::new();
    let reality = "vless://11111111-2222-4333-8444-555555555555@example.invalid:443?security=reality&sni=example.invalid&fp=chrome&pbk=KioqKioqKioqKioqKioqKioqKioqKioqKioqKioqKio&sid=ab12&type=tcp&flow=xtls-rprx-vision#Test";
    let ws = VLESS.replace("type=tcp", "type=ws&path=%2Fvpn&host=cdn.example.invalid");
    for (i, uri) in [HY2, VLESS, reality, ws.as_str()].into_iter().enumerate() {
        let profile = parse_uri(uri).unwrap();
        let config = backend::engine_config(&profile.connection, 1000).unwrap();
        let path = temp.0.join(format!("config-{i}.json"));
        fs::write(&path, serde_json::to_vec(&config).unwrap()).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        let result = Command::new("/usr/bin/sing-box")
            .args(["check", "-c"])
            .arg(&path)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .unwrap();
        assert!(result.success(), "synthetic config {i} rejected");
    }
}

#[test]
fn split_reuses_legacy_priority_dns_and_full_mode_removes_all_policy() {
    use snow_client::model::Profile;
    let imported = parse_uri(HY2).unwrap();
    let mut profile = Profile {
        id: uuid::Uuid::new_v4(),
        revision: 1,
        name: imported.name,
        connection: imported.connection,
        split_routing: true,
    };
    let mut config = backend::profile_config(&profile, 1000).unwrap();
    let rules = config["route"]["rules"].as_array().unwrap();
    assert_eq!(rules[2]["source_port_range"][0], "61441:61490");
    for (index, tag, action) in [
        (3, "user-block-domain", "reject"),
        (4, "user-proxy-domain", "route"),
        (5, "user-direct-domain", "route"),
        (7, "user-block-ip", "reject"),
        (8, "user-proxy-ip", "route"),
        (9, "user-direct-ip", "route"),
    ] {
        assert_eq!(rules[index]["rule_set"][0], tag);
        assert_eq!(rules[index]["action"], action);
    }
    assert_eq!(rules[6]["action"], "resolve");
    assert_eq!(config["dns"]["rules"][0]["action"], "reject");
    assert_eq!(config["dns"]["rules"][1]["server"], "dns-remote");
    assert_eq!(config["dns"]["rules"][2]["server"], "dns-direct");
    assert_eq!(config["dns"]["servers"][0]["detour"], "proxy");
    assert_eq!(config["route"]["final"], "proxy");
    assert_eq!(config["route"]["rule_set"].as_array().unwrap().len(), 6);
    let firewall = backend::firewall(1000);
    assert!(
        firewall
            .find("meta skuid != 0 tcp sport 61441-61490")
            .unwrap()
            < firewall.find("meta skuid @ready").unwrap()
    );

    // Only synthetic temporary rules are read by sing-box. No live policy/network.
    if std::path::Path::new("/usr/bin/sing-box").exists() {
        let temp = Temp::new();
        for kind in backend::RULE_KINDS {
            let rule = if kind == "domain" {
                serde_json::json!({"domain_suffix":["example.invalid"]})
            } else {
                serde_json::json!({"ip_cidr":["192.0.2.0/24"]})
            };
            let source = temp.0.join(format!("{kind}.json"));
            let binary = temp.0.join(format!("{kind}.srs"));
            fs::write(
                &source,
                serde_json::to_vec(&serde_json::json!({"version":3,"rules":[rule]})).unwrap(),
            )
            .unwrap();
            assert!(
                Command::new("/usr/bin/sing-box")
                    .args(["rule-set", "compile"])
                    .arg(&source)
                    .arg("-o")
                    .arg(&binary)
                    .status()
                    .unwrap()
                    .success()
            );
            for set in config["route"]["rule_set"].as_array_mut().unwrap() {
                if set["tag"].as_str().unwrap().ends_with(kind) {
                    set["path"] = serde_json::json!(binary);
                }
            }
        }
        let path = temp.0.join("split.json");
        fs::write(&path, serde_json::to_vec(&config).unwrap()).unwrap();
        assert!(
            Command::new("/usr/bin/sing-box")
                .args(["check", "-c"])
                .arg(path)
                .status()
                .unwrap()
                .success()
        );
    }
    profile.split_routing = false;
    assert_eq!(
        backend::profile_config(&profile, 1000).unwrap(),
        backend::engine_config(&profile.connection, 1000).unwrap()
    );
}
