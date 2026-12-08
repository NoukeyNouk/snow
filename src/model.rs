use crate::error::Error;
use serde::{Deserialize, Serialize};
use std::fmt;
use uuid::Uuid;

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(transparent)]
pub struct Secret(String);

impl Secret {
    pub fn new(value: String) -> Result<Self, Error> {
        if value.is_empty() || value.len() > 1024 || value.chars().any(char::is_control) {
            return Err(Error::InvalidInput);
        }
        Ok(Self(value))
    }

    /// For trusted adapters only; never include this in a user-facing view.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[REDACTED]")
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Tls {
    pub server_name: Option<String>,
    pub alpn: Vec<String>,
    pub fingerprint: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Security {
    Tls(Tls),
    Reality {
        tls: Tls,
        public_key: String,
        short_id: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Transport {
    Tcp,
    WebSocket { path: String, host: Option<String> },
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "protocol", rename_all = "snake_case", deny_unknown_fields)]
pub enum Connection {
    Hysteria2 {
        server: String,
        port: u16,
        password: Secret,
        tls: Tls,
        salamander: Option<Secret>,
    },
    Vless {
        server: String,
        port: u16,
        uuid: Secret,
        security: Security,
        transport: Transport,
        vision: bool,
    },
}

impl Connection {
    fn contains_secret(&self, value: &str) -> bool {
        let has = |secret: &str| !secret.is_empty() && value.contains(secret);
        match self {
            Self::Hysteria2 {
                password,
                salamander,
                ..
            } => {
                has(password.expose())
                    || password
                        .expose()
                        .split_once(':')
                        .is_some_and(|(_, password)| has(password))
                    || salamander
                        .as_ref()
                        .is_some_and(|password| has(password.expose()))
            }
            Self::Vless { uuid, .. } => has(uuid.expose()),
        }
    }

    pub fn safe_label(&self, value: &str) -> bool {
        validate_name(value).is_ok() && !value.contains("://") && !self.contains_secret(value)
    }

    pub fn protocol(&self) -> &'static str {
        match self {
            Self::Hysteria2 { .. } => "hysteria2",
            Self::Vless { .. } => "vless",
        }
    }

    pub fn endpoint(&self) -> (&str, u16) {
        match self {
            Self::Hysteria2 { server, port, .. } | Self::Vless { server, port, .. } => {
                (server, *port)
            }
        }
    }

    pub fn validate(&self) -> Result<(), Error> {
        let (server, port) = self.endpoint();
        if port == 0
            || server.is_empty()
            || server.len() > 253
            || server.chars().any(char::is_control)
        {
            return Err(Error::InvalidInput);
        }
        if server.parse::<std::net::IpAddr>().is_err()
            && (server.chars().any(|c| "@:/?#[]%\\".contains(c))
                || url::Host::parse(server).is_err())
        {
            return Err(Error::InvalidInput);
        }
        match self {
            Self::Hysteria2 {
                password,
                tls,
                salamander,
                ..
            } => {
                Secret::new(password.expose().to_owned())?;
                if let Some(secret) = salamander {
                    Secret::new(secret.expose().to_owned())?;
                }
                validate_tls(tls)?;
                if tls.fingerprint.is_some() {
                    return Err(Error::Unsupported);
                }
            }
            Self::Vless {
                uuid,
                security,
                transport,
                vision,
                ..
            } => {
                Uuid::parse_str(uuid.expose()).map_err(|_| Error::InvalidInput)?;
                let tls = match security {
                    Security::Tls(tls) | Security::Reality { tls, .. } => tls,
                };
                validate_tls(tls)?;
                if let Security::Reality {
                    public_key,
                    short_id,
                    ..
                } = security
                {
                    use base64::Engine;
                    if base64::engine::general_purpose::URL_SAFE_NO_PAD
                        .decode(public_key)
                        .map_err(|_| Error::InvalidInput)?
                        .len()
                        != 32
                        || short_id.len() > 16
                        || short_id.len() % 2 != 0
                        || !short_id.bytes().all(|b| b.is_ascii_hexdigit())
                        || tls.server_name.is_none()
                        || tls.fingerprint.is_none()
                    {
                        return Err(Error::InvalidInput);
                    }
                    if !matches!(transport, Transport::Tcp) {
                        return Err(Error::Unsupported);
                    }
                }
                if *vision && !matches!(transport, Transport::Tcp) {
                    return Err(Error::Unsupported);
                }
                if let Transport::WebSocket { path, host } = transport {
                    if !path.starts_with('/')
                        || path.len() > 2048
                        || path.chars().any(char::is_control)
                    {
                        return Err(Error::InvalidInput);
                    }
                    if let Some(host) = host {
                        safe_text(host, 253)?;
                    }
                }
            }
        }
        Ok(())
    }
}

impl fmt::Debug for Connection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (server, port) = self.endpoint();
        f.debug_struct("Connection")
            .field("protocol", &self.protocol())
            .field(
                "server",
                &if self.contains_secret(server) {
                    "[REDACTED]"
                } else {
                    server
                },
            )
            .field("port", &port)
            .field("credentials", &"[REDACTED]")
            .finish()
    }
}

fn validate_tls(tls: &Tls) -> Result<(), Error> {
    if let Some(name) = &tls.server_name {
        safe_text(name, 253)?;
    }
    if tls.alpn.len() > 8 {
        return Err(Error::InvalidInput);
    }
    for alpn in &tls.alpn {
        safe_text(alpn, 255)?;
    }
    if let Some(fp) = &tls.fingerprint
        && ![
            "chrome",
            "firefox",
            "safari",
            "ios",
            "android",
            "edge",
            "360",
            "qq",
            "random",
            "randomized",
        ]
        .contains(&fp.as_str())
    {
        return Err(Error::Unsupported);
    }
    Ok(())
}

pub fn safe_text(value: &str, max: usize) -> Result<(), Error> {
    if value.is_empty() || value.len() > max || value.chars().any(unsafe_display) {
        return Err(Error::InvalidInput);
    }
    Ok(())
}

pub fn validate_name(name: &str) -> Result<(), Error> {
    if name.trim() != name
        || name.is_empty()
        || name.chars().count() > 80
        || name.len() > 256
        || name.chars().any(unsafe_display)
    {
        return Err(Error::InvalidName);
    }
    Ok(())
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    pub id: Uuid,
    pub revision: u64,
    pub name: String,
    pub connection: Connection,
    #[serde(default)]
    pub split_routing: bool,
}

fn unsafe_display(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}')
}

impl fmt::Debug for Profile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.summary(None).fmt(f)
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ProfileSummary {
    pub id: Uuid,
    pub revision: u64,
    pub name: String,
    pub protocol: String,
    pub server: String,
    pub port: u16,
    pub selected: bool,
    pub split_routing: bool,
}

impl Profile {
    pub fn summary(&self, selected: Option<Uuid>) -> ProfileSummary {
        let (server, port) = self.connection.endpoint();
        ProfileSummary {
            id: self.id,
            revision: self.revision,
            name: if self.connection.safe_label(&self.name) {
                self.name.clone()
            } else {
                format!("{} профиль", self.connection.protocol())
            },
            protocol: self.connection.protocol().to_owned(),
            server: if self.connection.contains_secret(server) {
                "[REDACTED]".into()
            } else {
                server.to_owned()
            },
            port,
            selected: selected == Some(self.id),
            split_routing: self.split_routing,
        }
    }
}
