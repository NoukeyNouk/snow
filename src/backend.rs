//! Trusted configuration generation. No supplied engine JSON, paths or commands.
use crate::{
    error::Error,
    model::{Connection, Security, Tls, Transport},
};
use serde_json::{Value, json};

pub const PROBE_URL: &str = "https://www.gstatic.com/generate_204";
pub const LEASE_SECONDS: u64 = 12;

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

pub fn firewall(uid: u32) -> String {
    let tun = interface(uid);
    format!(
        "table inet snow_client {{\n set ready {{ type uid; flags timeout; timeout {LEASE_SECONDS}s; }}\n chain output {{ type filter hook output priority 0; policy drop; oifname \"lo\" accept; meta skuid 0 oifname \"{tun}\" accept; meta skuid @ready oifname \"{tun}\" accept; }}\n}}\n"
    )
}

pub fn refresh(uid: u32) -> String {
    format!(
        "flush set inet snow_client ready\nadd element inet snow_client ready {{ {uid} timeout {LEASE_SECONDS}s }}\n"
    )
}
