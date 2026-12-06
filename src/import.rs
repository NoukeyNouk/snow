use crate::{
    error::Error,
    model::{Connection, Secret, Security, Tls, Transport, validate_name},
};
use percent_encoding::percent_decode_str;
use std::collections::BTreeMap;
use url::{Host, Url};

pub const MAX_URI_BYTES: usize = 16 * 1024;

pub struct ImportedProfile {
    pub name: String,
    pub connection: Connection,
}

/// Adding an importer changes registration, not catalog or UI operations.
type Strategy = fn(&Url, &BTreeMap<String, String>, &str) -> Result<Connection, Error>;
const STRATEGIES: &[(&[&str], Strategy)] =
    &[(&["hysteria2", "hy2"], hysteria2), (&["vless"], vless)];

pub fn parse_uri(raw: &str) -> Result<ImportedProfile, Error> {
    if raw.is_empty() || raw.len() > MAX_URI_BYTES {
        return Err(Error::Limit);
    }
    if raw.chars().any(char::is_control) || raw.bytes().any(|b| b.is_ascii_whitespace()) {
        return Err(Error::InvalidInput);
    }
    let bytes = raw.as_bytes();
    for i in 0..bytes.len() {
        if bytes[i] == b'%'
            && (i + 2 >= bytes.len()
                || !bytes[i + 1].is_ascii_hexdigit()
                || !bytes[i + 2].is_ascii_hexdigit())
        {
            return Err(Error::InvalidInput);
        }
    }
    let scheme = raw.split_once("://").ok_or(Error::InvalidInput)?.0;
    let auth = raw_auth(raw)?;
    let strategy = STRATEGIES
        .iter()
        .find(|(names, _)| names.contains(&scheme))
        .ok_or(Error::Unsupported)?
        .1;
    let url = Url::parse(raw).map_err(|_| Error::InvalidInput)?;
    if !matches!(url.path(), "" | "/") {
        return Err(Error::Unsupported);
    }
    let mut params = BTreeMap::new();
    for (key, value) in url.query_pairs() {
        if key.is_empty()
            || key.chars().any(char::is_control)
            || value.chars().any(char::is_control)
        {
            return Err(Error::InvalidInput);
        }
        if params
            .insert(key.into_owned(), value.into_owned())
            .is_some()
        {
            return Err(Error::InvalidInput);
        }
    }
    // query_pairs replaces malformed UTF-8; validate the original escapes first.
    decode(url.query().unwrap_or(""))?;
    let connection = strategy(&url, &params, auth)?;
    connection.validate()?;
    // Labels are optional hints, not prerequisites for a valid connection.
    let candidate = url.fragment().map(decode).transpose()?;
    let name = candidate
        .filter(|name| validate_name(name).is_ok() && connection.safe_label(name))
        .unwrap_or_else(|| format!("{} профиль", connection.protocol()));
    Ok(ImportedProfile { name, connection })
}

fn raw_auth(raw: &str) -> Result<&str, Error> {
    let rest = raw.split_once("://").ok_or(Error::InvalidInput)?.1;
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..end];
    if authority.matches('@').count() != 1 || authority.contains('\\') {
        return Err(Error::InvalidInput);
    }
    let (auth, host) = authority.split_once('@').ok_or(Error::InvalidInput)?;
    if auth.is_empty() || host.is_empty() || host.contains('%') {
        return Err(Error::InvalidInput);
    }
    let port = if host.starts_with('[') {
        let bracket = host.find(']').ok_or(Error::InvalidInput)?;
        let tail = &host[bracket + 1..];
        if tail.is_empty() {
            None
        } else {
            Some(tail.strip_prefix(':').ok_or(Error::InvalidInput)?)
        }
    } else {
        if host.matches(':').count() > 1 {
            return Err(Error::InvalidInput);
        }
        host.split_once(':').map(|(_, port)| port)
    };
    if let Some(port) = port
        && (port.is_empty()
            || !port.bytes().all(|b| b.is_ascii_digit())
            || port.parse::<u16>().ok().filter(|p| *p > 0).is_none())
    {
        return Err(Error::InvalidInput);
    }
    let suffix = &rest[end..];
    if suffix.starts_with('/') {
        let path_end = suffix.find(['?', '#']).unwrap_or(suffix.len());
        if &suffix[..path_end] != "/" {
            return Err(Error::Unsupported);
        }
    }
    Ok(auth)
}

fn decode(value: &str) -> Result<String, Error> {
    percent_decode_str(value)
        .decode_utf8()
        .map(|s| s.into_owned())
        .map_err(|_| Error::InvalidInput)
}

fn endpoint(url: &Url, default: Option<u16>) -> Result<(String, u16), Error> {
    let server = match url.host().ok_or(Error::InvalidInput)? {
        Host::Domain(host) => host.to_owned(),
        Host::Ipv4(ip) => ip.to_string(),
        Host::Ipv6(ip) => ip.to_string(),
    };
    let port = url
        .port()
        .or(default)
        .filter(|p| *p > 0)
        .ok_or(Error::InvalidInput)?;
    Ok((server, port))
}

fn allow(params: &BTreeMap<String, String>, names: &[&str]) -> Result<(), Error> {
    if params.keys().any(|key| !names.contains(&key.as_str())) {
        return Err(Error::Unsupported);
    }
    if let Some(insecure) = params.get("insecure")
        && !matches!(insecure.as_str(), "0" | "false")
    {
        return Err(Error::Unsupported);
    }
    Ok(())
}

fn tls(params: &BTreeMap<String, String>) -> Tls {
    Tls {
        server_name: params.get("sni").cloned(),
        alpn: params
            .get("alpn")
            .map(|s| s.split(',').map(str::to_owned).collect())
            .unwrap_or_default(),
        fingerprint: params.get("fp").cloned(),
    }
}

fn hysteria2(
    url: &Url,
    params: &BTreeMap<String, String>,
    auth: &str,
) -> Result<Connection, Error> {
    allow(
        params,
        &["sni", "alpn", "obfs", "obfs-password", "insecure"],
    )?;
    let (server, port) = endpoint(url, Some(443))?;
    let password = decode(auth)?;
    let salamander = match params.get("obfs").map(String::as_str) {
        Some("salamander") => Some(Secret::new(
            params
                .get("obfs-password")
                .ok_or(Error::InvalidInput)?
                .clone(),
        )?),
        None if !params.contains_key("obfs-password") => None,
        _ => return Err(Error::Unsupported),
    };
    Ok(Connection::Hysteria2 {
        server,
        port,
        password: Secret::new(password)?,
        tls: tls(params),
        salamander,
    })
}

fn vless(url: &Url, params: &BTreeMap<String, String>, auth: &str) -> Result<Connection, Error> {
    allow(
        params,
        &[
            "security",
            "type",
            "encryption",
            "sni",
            "alpn",
            "fp",
            "flow",
            "pbk",
            "sid",
            "path",
            "host",
            "insecure",
        ],
    )?;
    if auth.contains(':') {
        return Err(Error::InvalidInput);
    }
    if params.get("encryption").is_some_and(|v| v != "none") {
        return Err(Error::Unsupported);
    }
    let (server, port) = endpoint(url, None)?;
    let transport = match params.get("type").map(String::as_str).unwrap_or("tcp") {
        "tcp" if !params.contains_key("path") && !params.contains_key("host") => Transport::Tcp,
        "ws" => Transport::WebSocket {
            path: params.get("path").cloned().unwrap_or_else(|| "/".into()),
            host: params.get("host").cloned(),
        },
        _ => return Err(Error::Unsupported),
    };
    let security = match params.get("security").map(String::as_str) {
        Some("tls") if !params.contains_key("pbk") && !params.contains_key("sid") => {
            Security::Tls(tls(params))
        }
        Some("reality") => Security::Reality {
            tls: tls(params),
            public_key: params.get("pbk").ok_or(Error::InvalidInput)?.clone(),
            short_id: params.get("sid").cloned().unwrap_or_default(),
        },
        _ => return Err(Error::Unsupported),
    };
    let vision = match params.get("flow").map(String::as_str) {
        None | Some("") => false,
        Some("xtls-rprx-vision") => true,
        _ => return Err(Error::Unsupported),
    };
    Ok(Connection::Vless {
        server,
        port,
        uuid: Secret::new(decode(auth)?)?,
        security,
        transport,
        vision,
    })
}
