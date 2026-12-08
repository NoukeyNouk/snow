//! Trusted configuration generation. No supplied engine JSON, paths or commands.
use crate::{
    error::Error,
    model::{Connection, Profile, Security, Tls, Transport},
};
use serde_json::{Value, json};

pub const PROBE_URL: &str = "https://www.gstatic.com/generate_204";
pub const LEASE_SECONDS: u64 = 12;
pub const LEGACY_RULE_DIR: &str = "/var/lib/mega-vpn-rules";
pub const RULE_GROUPS: [&str; 3] = ["block", "proxy", "direct"];
pub const RULE_KINDS: [&str; 2] = ["domain", "ip"];
// Outside Linux's default ephemeral range. Only root may use these through TUN.
pub const PROBE_PORTS: &str = "61441-61490";

pub fn namespace(uid: u32) -> String {
    format!("snow-{uid}")
}
pub fn interface(uid: u32) -> String {
    format!("sc{uid}t")
}
pub fn engine_unit(uid: u32) -> String {
    format!("snow-client-engine@{uid}.service")
}

fn tls(tls: &Tls) -> Value {
    let mut value = json!({"enabled": true});
    if let Some(name) = &tls.server_name {
        value["server_name"] = json!(name);
    }
    if !tls.alpn.is_empty() {
        value["alpn"] = json!(tls.alpn);
    }
    if let Some(fp) = &tls.fingerprint {
        value["utls"] = json!({"enabled":true,"fingerprint":fp});
    }
    value
}

pub fn outbound(connection: &Connection) -> Result<Value, Error> {
    connection.validate()?;
    let value = match connection {
        Connection::Hysteria2 {
            server,
            port,
            password,
            tls: config,
            salamander,
        } => {
            let mut v = json!({"type":"hysteria2","tag":"proxy","server":server,"server_port":port,"password":password.expose(),"tls":tls(config)});
            if let Some(secret) = salamander {
                v["obfs"] = json!({"type":"salamander","password":secret.expose()});
            }
            v
        }
        Connection::Vless {
            server,
            port,
            uuid,
            security,
            transport,
            vision,
        } => {
            let mut security = match security {
                Security::Tls(config) => tls(config),
                Security::Reality {
                    tls: config,
                    public_key,
                    short_id,
                } => {
                    let mut v = tls(config);
                    v["reality"] =
                        json!({"enabled":true,"public_key":public_key,"short_id":short_id});
                    v
                }
            };
            security["enabled"] = json!(true);
            let mut v = json!({"type":"vless","tag":"proxy","server":server,"server_port":port,"uuid":uuid.expose(),"tls":security});
            if *vision {
                v["flow"] = json!("xtls-rprx-vision");
            }
            if let Transport::WebSocket { path, host } = transport {
                v["transport"] = json!({"type":"ws","path":path});
                if let Some(host) = host {
                    v["transport"]["headers"] = json!({"Host":host});
                }
            }
            v
        }
    };
    Ok(value)
}

pub fn engine_config(connection: &Connection, uid: u32) -> Result<Value, Error> {
    if uid == 0 {
        return Err(Error::PermissionDenied);
    }
    Ok(json!({
        "log":{"disabled":true},
        "inbounds":[{"type":"tun","tag":"app","interface_name":interface(uid),"address":[],"mtu":1400,"auto_route":false,"auto_redirect":false,"dns_mode":"disabled","stack":"gvisor"}],
        "outbounds":[outbound(connection)?],
        "route":{"final":"proxy","auto_detect_interface":true}
    }))
}

/// Reuse compiled legacy policy, never caller-supplied JSON or file paths.
pub fn profile_config(profile: &Profile, uid: u32) -> Result<Value, Error> {
    let mut config = engine_config(&profile.connection, uid)?;
    if !profile.split_routing {
        return Ok(config);
    }
    config["outbounds"]
        .as_array_mut()
        .unwrap()
        .push(json!({"type":"direct","tag":"direct"}));
    let mut route = vec![
        json!({"action":"sniff"}),
        json!({"protocol":"dns","action":"hijack-dns"}),
        // A direct rule must not make a dead proxy pass the health check.
        json!({"network":"tcp","source_port_range":["61441:61490"],"action":"route","outbound":"proxy"}),
    ];
    let mut dns = Vec::new();
    let mut sets = Vec::new();
    for kind in RULE_KINDS {
        if kind == "ip" {
            route.push(json!({"action":"resolve","server":"dns-remote"}));
        }
        for group in RULE_GROUPS {
            let tag = format!("user-{group}-{kind}");
            sets.push(json!({"type":"local","tag":tag,"format":"binary","path":format!("{LEGACY_RULE_DIR}/{group}-{kind}.srs")}));
            if group == "block" {
                route.push(json!({"rule_set":[tag],"action":"reject"}));
                if kind == "domain" {
                    dns.push(json!({"rule_set":[tag],"action":"reject"}));
                }
            } else {
                route.push(json!({"rule_set":[tag],"action":"route","outbound":group}));
                if kind == "domain" {
                    dns.push(json!({"rule_set":[tag],"server":if group == "direct" {"dns-direct"} else {"dns-remote"}}));
                }
            }
        }
    }
    config["dns"] = json!({"servers":[
        {"type":"https","tag":"dns-remote","server":"1.1.1.1","path":"/dns-query","tls":{"enabled":true,"server_name":"cloudflare-dns.com"},"detour":"proxy"},
        {"type":"https","tag":"dns-direct","server":"8.8.8.8","path":"/dns-query","tls":{"enabled":true,"server_name":"dns.google"}}
    ],"rules":dns,"final":"dns-remote","reverse_mapping":true});
    config["route"]["rules"] = json!(route);
    config["route"]["rule_set"] = json!(sets);
    config["route"]["default_domain_resolver"] = json!("dns-direct");
    Ok(config)
}

pub fn firewall(uid: u32) -> String {
    let tun = interface(uid);
    format!(
        "table inet snow_client {{\n set ready {{ type uid; flags timeout; timeout {LEASE_SECONDS}s; }}\n chain output {{ type filter hook output priority 0; policy drop; oifname \"lo\" accept; meta skuid != 0 tcp sport {PROBE_PORTS} oifname \"{tun}\" drop; meta skuid 0 oifname \"{tun}\" accept; meta skuid @ready oifname \"{tun}\" accept; }}\n}}\n"
    )
}

pub fn refresh(uid: u32) -> String {
    format!(
        "flush set inet snow_client ready\nadd element inet snow_client ready {{ {uid} timeout {LEASE_SECONDS}s }}\n"
    )
}
