use std::{borrow::Cow, net::Ipv6Addr};

use remote_core::ProtocolKind;

#[derive(Debug, PartialEq, Eq)]
pub struct VncTarget<'a> {
    pub host: &'a str,
    pub explicit_port: Option<u16>,
}

impl VncTarget<'_> {
    pub fn port(&self) -> u16 {
        self.explicit_port
            .unwrap_or_else(|| ProtocolKind::Vnc.default_port())
    }
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum VncTargetError {
    #[error("Enter a VNC hostname or IP address.")]
    Address,
    #[error("Use a VNC URL for this viewer.")]
    UnsupportedScheme,
    #[error("Write an IPv6 address with a port as [address]:port.")]
    Ipv6,
    #[error("Enter a port between 1 and 65535.")]
    Port,
}

/// Parse the existing DeskVNC VNC address forms. A single colon followed by
/// 0 through 99 denotes a display, while a double colon or brackets name a port.
pub fn parse_vnc_target(input: &str) -> Result<VncTarget<'_>, VncTargetError> {
    let mut address = input.trim();
    if let Some((scheme, rest)) = address.split_once("://") {
        if !["vnc", "vncs", "rfb"]
            .iter()
            .any(|name| scheme.eq_ignore_ascii_case(name))
        {
            return Err(VncTargetError::UnsupportedScheme);
        }
        address = rest.split(['/', '?', '#']).next().unwrap_or_default();
        address = address.rsplit_once('@').map_or(address, |(_, host)| host);
    }
    parse_address(address, true)
}

fn parse_address(address: &str, display_numbers: bool) -> Result<VncTarget<'_>, VncTargetError> {
    if address.is_empty()
        || address.contains(['/', '?', '#', '@'])
        || address
            .chars()
            .any(|ch| ch.is_whitespace() || ch.is_control())
    {
        return Err(VncTargetError::Address);
    }

    if let Some(bracketed) = address.strip_prefix('[') {
        let (host, suffix) = bracketed.split_once(']').ok_or(VncTargetError::Ipv6)?;
        if !is_ipv6_literal(host) {
            return Err(VncTargetError::Ipv6);
        }
        let explicit_port = if suffix.is_empty() {
            None
        } else {
            let digits = suffix.strip_prefix(':').ok_or(VncTargetError::Ipv6)?;
            Some(parse_port(digits, false)?)
        };
        return Ok(VncTarget {
            host,
            explicit_port,
        });
    }
    if is_ipv6_literal(address) {
        return Ok(VncTarget {
            host: address,
            explicit_port: None,
        });
    }

    let (host, explicit_port) = if let Some((host, digits)) = address.split_once("::") {
        if host.contains(':') || digits.contains(':') {
            return Err(VncTargetError::Ipv6);
        }
        (host, Some(parse_port(digits, false)?))
    } else if let Some((host, digits)) = address.split_once(':') {
        (host, Some(parse_port(digits, display_numbers)?))
    } else {
        (address, None)
    };
    if host.is_empty() || host.contains(['[', ']']) {
        return Err(VncTargetError::Address);
    }
    Ok(VncTarget {
        host,
        explicit_port,
    })
}

fn is_ipv6_literal(address: &str) -> bool {
    let bare = match address.split_once('%') {
        Some((bare, zone)) if !zone.is_empty() && !zone.contains(['%', '[', ']', ':']) => bare,
        Some(_) => return false,
        None => address,
    };
    bare.parse::<Ipv6Addr>().is_ok()
}

fn parse_port(digits: &str, display_number: bool) -> Result<u16, VncTargetError> {
    if !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(VncTargetError::Port);
    }
    let port = digits.parse::<u16>().map_err(|_| VncTargetError::Port)?;
    match port {
        0..=99 if display_number => Ok(ProtocolKind::Vnc.default_port() + port),
        0 => Err(VncTargetError::Port),
        _ => Ok(port),
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct ConnectTarget<'a> {
    pub address: Cow<'a, str>,
    pub port: u16,
    pub explicit_port: bool,
    pub protocol: Option<ProtocolKind>,
    pub username: Option<&'a str>,
}

impl ConnectTarget<'_> {
    /// Keep a typed port when changing protocols. A bare address instead uses
    /// the default port of the protocol the user chose.
    pub fn port_for(&self, protocol: ProtocolKind) -> u16 {
        if self.explicit_port {
            self.port
        } else {
            protocol.default_port()
        }
    }
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ConnectTargetError {
    #[error("Enter an address.")]
    Address,
    #[error("Use a VNC, RDP, SSH, GameStream, or Boundary address.")]
    Scheme,
    #[error("Enter a user name without a password in the address.")]
    UserInfo,
    #[error("Before the @ goes the 64 character machine ID.")]
    MachineId,
    #[error("A machine ID has 64 characters, and this has {0}.")]
    MachineIdLength(usize),
    #[error(transparent)]
    Endpoint(#[from] VncTargetError),
}

/// Parse an address while preserving which parts the caller actually supplied.
/// Profile matching and protocol inference can then run in that order.
pub fn parse_connect_target(
    input: &str,
    assume: Option<ProtocolKind>,
) -> Result<ConnectTarget<'_>, ConnectTargetError> {
    let input = input.trim();
    let (protocol, authority) = match input.split_once("://") {
        None => (None, input),
        Some((scheme, rest)) => {
            let protocol = match scheme.to_ascii_lowercase().as_str() {
                "vnc" | "vncs" | "rfb" => ProtocolKind::Vnc,
                "rdp" | "rdps" => ProtocolKind::Rdp,
                "ssh" => ProtocolKind::Ssh,
                "gamestream" => ProtocolKind::GameStream,
                "boundary" => ProtocolKind::Boundary,
                _ => return Err(ConnectTargetError::Scheme),
            };
            (
                Some(protocol),
                rest.split(['/', '?', '#']).next().unwrap_or_default(),
            )
        }
    };
    if authority.is_empty() {
        return Err(ConnectTargetError::Address);
    }
    if protocol.or(assume) == Some(ProtocolKind::Boundary)
        || (protocol.is_none() && is_machine_id(authority))
    {
        return parse_boundary(authority);
    }
    let (username, raw) = match authority.rsplit_once('@') {
        Some((_, raw)) if protocol == Some(ProtocolKind::Vnc) => (None, raw),
        Some((user, raw)) => {
            if user.contains(':')
                || user.chars().any(char::is_control)
                || user.to_ascii_lowercase().contains("%3a")
            {
                return Err(ConnectTargetError::UserInfo);
            }
            ((!user.is_empty()).then_some(user), raw)
        }
        None => (None, authority),
    };
    let decoding = protocol.or(assume).unwrap_or_default();
    let endpoint = parse_address(raw, decoding == ProtocolKind::Vnc)?;
    Ok(ConnectTarget {
        address: endpoint.host.into(),
        port: endpoint
            .explicit_port
            .unwrap_or_else(|| decoding.default_port()),
        explicit_port: endpoint.explicit_port.is_some(),
        protocol,
        username,
    })
}

fn is_machine_id(address: &str) -> bool {
    address.len() == 64 && address.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn parse_boundary(raw: &str) -> Result<ConnectTarget<'_>, ConnectTargetError> {
    let target = |address, port, explicit_port| ConnectTarget {
        address,
        port,
        explicit_port,
        protocol: Some(ProtocolKind::Boundary),
        username: None,
    };
    if is_machine_id(raw) {
        return Ok(target(raw.to_ascii_lowercase().into(), 0, false));
    }
    if raw.len() >= 40 && raw.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(ConnectTargetError::MachineIdLength(raw.len()));
    }
    let (id, host) = match raw.rsplit_once('@') {
        Some((id, host)) if is_machine_id(id) => (Some(id), host),
        Some(_) => return Err(ConnectTargetError::MachineId),
        None => (None, raw),
    };
    let endpoint = parse_address(host, false)?;
    let address = match id {
        Some(id) => Cow::Owned(format!("{}@{}", id.to_ascii_lowercase(), endpoint.host)),
        None => Cow::Borrowed(endpoint.host),
    };
    Ok(target(
        address,
        endpoint.explicit_port.unwrap_or(0),
        endpoint.explicit_port.is_some(),
    ))
}

/// Inference for unnamed targets whose address didn't match a saved profile.
pub fn preset_protocol(port: u16) -> ProtocolKind {
    match port {
        47989 => ProtocolKind::GameStream,
        3389 => ProtocolKind::Rdp,
        22 => ProtocolKind::Ssh,
        _ => ProtocolKind::Vnc,
    }
}

pub fn format_target(
    protocol: ProtocolKind,
    address: &str,
    port: u16,
    username: Option<&str>,
) -> String {
    if protocol == ProtocolKind::Boundary && is_machine_id(address) {
        return address.to_ascii_lowercase();
    }
    let id = (protocol == ProtocolKind::Boundary)
        .then(|| address.rsplit_once('@'))
        .flatten();
    let raw = id.map_or(address, |(_, host)| host);
    let host = if is_ipv6_literal(raw) {
        format!("[{raw}]")
    } else {
        raw.to_owned()
    };
    let host = match protocol {
        ProtocolKind::Vnc if preset_protocol(port) != ProtocolKind::Vnc => format!("vnc://{host}"),
        ProtocolKind::Vnc => host,
        ProtocolKind::Boundary => format!(
            "boundary://{}{host}",
            id.map_or_else(String::new, |(id, _)| format!("{id}@"))
        ),
        kind => format!(
            "{kind}://{}{host}",
            username.map_or_else(String::new, |user| format!("{user}@"))
        ),
    };
    if port == protocol.default_port() {
        return host;
    }
    let separator = if protocol == ProtocolKind::Vnc && port < 100 && !is_ipv6_literal(raw) {
        "::"
    } else {
        ":"
    };
    format!("{host}{separator}{port}")
}
