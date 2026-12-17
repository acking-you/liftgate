use super::*;

/// Returns `true` when `raw` is a keyword switching target mode back to the local managed daemon.
#[must_use]
pub fn is_endpoint_local_keyword(raw: &str) -> bool {
    matches!(
        raw.trim().to_ascii_lowercase().as_str(),
        "local" | "off" | "none" | "clear" | "reset" | "default"
    )
}

/// Extensible gateway connection mode stored in client settings (`~/.liftgate/settings.json`).
///
/// Unknown variants written by newer Liftgate releases deserialize cleanly to [`Self::Unknown`]
/// so older binaries remain forward-compatible without failing settings deserialization.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GatewayTargetMode {
    /// Managed or external local loopback gateway (`127.0.0.1:8787` by default).
    #[default]
    Local,
    /// Local CLI/harnesses connect directly to a remote `liftgate` HTTP endpoint (`<ip:port>`).
    Remote,
    /// Forward-compatible catch-all for connection modes introduced in newer versions.
    #[serde(other)]
    Unknown,
}

impl GatewayTargetMode {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Local | Self::Unknown => "local",
            Self::Remote => "remote",
        }
    }

    #[must_use]
    pub const fn is_remote(self) -> bool {
        matches!(self, Self::Remote)
    }
}

/// Validated HTTP or HTTPS gateway endpoint used to connect local harnesses
/// and observability commands to a local or remote `liftgate` instance.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct GatewayEndpoint {
    pub(super) base_url: Arc<str>,
    pub(super) host: Arc<str>,
    pub(super) host_header: Arc<str>,
    pub(super) port: NonZeroU16,
}

impl GatewayEndpoint {
    /// Parses and normalizes a gateway endpoint specification.
    ///
    /// Accepted forms:
    /// - `<ip>:<port>` / `<host>:<port>` (`"192.168.1.50:8787"`, `"[fd00::1]:8787"`, `"devbox.lan:9000"`)
    /// - Bare `<ip>` / `<host>` (`"192.168.1.50"`, `"[fd00::1]"`, `"devbox.lan"`) -> defaults port to `8787`
    /// - Port shorthand (`"9000"`) -> `"http://127.0.0.1:9000"`
    /// - HTTPS URL (default port 443, including IP addresses)
    /// - Explicit HTTP URL (`"http://192.168.1.50:8787"`, `"http://192.168.1.50:8787/v1"`)
    pub fn try_new(raw: impl AsRef<str>) -> Result<Self, ValidationError> {
        let raw_ref = raw.as_ref();
        let trimmed = raw_ref.trim();
        if trimmed.is_empty() {
            return Err(ValidationError::InvalidGatewayEndpoint {
                value: raw_ref.to_owned(),
                source: GatewayEndpointError::Empty,
            });
        }
        if trimmed.contains(['@', '#', '?', '\\']) {
            return Err(ValidationError::InvalidGatewayEndpoint {
                value: "[redacted]".to_owned(),
                source: GatewayEndpointError::ContainsCredentials,
            });
        }
        if trimmed.chars().any(|c| c.is_whitespace() || c.is_control()) {
            return Err(ValidationError::InvalidGatewayEndpoint {
                value: trimmed.to_owned(),
                source: GatewayEndpointError::WhitespaceOrControl,
            });
        }

        if trimmed.bytes().all(|b| b.is_ascii_digit()) {
            let port = trimmed
                .parse::<u16>()
                .ok()
                .and_then(NonZeroU16::new)
                .ok_or_else(|| ValidationError::InvalidGatewayEndpoint {
                    value: trimmed.to_owned(),
                    source: GatewayEndpointError::InvalidPort,
                })?;
            return Ok(Self::from_validated_parts("127.0.0.1", false, port, false));
        }

        let mut https = false;
        let authority = if let Some((scheme_raw, rest_raw)) = trimmed.split_once("://") {
            https = scheme_raw.eq_ignore_ascii_case("https");
            if !https && !scheme_raw.eq_ignore_ascii_case("http") {
                return Err(ValidationError::InvalidGatewayEndpoint {
                    value: trimmed.to_owned(),
                    source: GatewayEndpointError::UnsupportedScheme,
                });
            }
            strip_optional_v1_path(rest_raw, trimmed)?
        } else {
            strip_optional_v1_path(trimmed, trimmed)?
        };

        if authority.is_empty() {
            return Err(ValidationError::InvalidGatewayEndpoint {
                value: trimmed.to_owned(),
                source: GatewayEndpointError::EmptyHost,
            });
        }

        let (raw_host, is_ipv6, port_opt) = if let Some(after_bracket) = authority.strip_prefix('[')
        {
            let Some((ipv6_host, tail)) = after_bracket.split_once(']') else {
                return Err(ValidationError::InvalidGatewayEndpoint {
                    value: trimmed.to_owned(),
                    source: GatewayEndpointError::UnclosedIpv6Bracket,
                });
            };
            if ipv6_host.is_empty() {
                return Err(ValidationError::InvalidGatewayEndpoint {
                    value: trimmed.to_owned(),
                    source: GatewayEndpointError::EmptyIpv6Host,
                });
            }
            let port_str = if tail.is_empty() {
                None
            } else if let Some(p) = tail.strip_prefix(':') {
                Some(p)
            } else {
                return Err(ValidationError::InvalidGatewayEndpoint {
                    value: trimmed.to_owned(),
                    source: GatewayEndpointError::UnexpectedAfterIpv6Bracket,
                });
            };
            (ipv6_host, true, port_str)
        } else if let Some((h, p)) = authority.rsplit_once(':') {
            if h.contains(':') {
                return Err(ValidationError::InvalidGatewayEndpoint {
                    value: trimmed.to_owned(),
                    source: GatewayEndpointError::UnbracketedIpv6Host,
                });
            }
            (h, false, Some(p))
        } else {
            (authority, false, None)
        };

        if raw_host.is_empty() {
            return Err(ValidationError::InvalidGatewayEndpoint {
                value: trimmed.to_owned(),
                source: GatewayEndpointError::EmptyHost,
            });
        }

        if (is_ipv6 && raw_host.parse::<Ipv6Addr>().is_err())
            || (!is_ipv6
                && !raw_host
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_')))
        {
            return Err(ValidationError::InvalidGatewayEndpoint {
                value: "[invalid host]".to_owned(),
                source: GatewayEndpointError::InvalidHost,
            });
        }
        let port = match port_opt {
            Some(p_str) => p_str
                .parse::<u16>()
                .ok()
                .and_then(NonZeroU16::new)
                .ok_or_else(|| ValidationError::InvalidGatewayEndpoint {
                    value: trimmed.to_owned(),
                    source: GatewayEndpointError::InvalidPort,
                })?,
            None => NonZeroU16::new(if https { 443 } else { DEFAULT_GATEWAY_PORT })
                .expect("DEFAULT_GATEWAY_PORT is a non-zero compile-time constant"),
        };

        let (norm_host, norm_ipv6) = normalize_connectable_host(raw_host, is_ipv6);
        Ok(Self::from_validated_parts(
            &norm_host, norm_ipv6, port, https,
        ))
    }

    /// Builds a [`GatewayEndpoint`] from a local or remote [`SocketAddr`], mapping unspecified
    /// bind addresses (`0.0.0.0` / `::`) to loopback (`127.0.0.1` / `::1`).
    #[must_use]
    pub fn from_socket_addr(addr: SocketAddr) -> Self {
        let port = NonZeroU16::new(addr.port()).unwrap_or_else(|| {
            NonZeroU16::new(DEFAULT_GATEWAY_PORT)
                .expect("DEFAULT_GATEWAY_PORT is a non-zero compile-time constant")
        });
        match addr {
            SocketAddr::V4(v4) => {
                let ip = if v4.ip().is_unspecified() {
                    Ipv4Addr::LOCALHOST
                } else {
                    *v4.ip()
                };
                Self::from_validated_parts(&ip.to_string(), false, port, false)
            }
            SocketAddr::V6(v6) => {
                let ip = if v6.ip().is_unspecified() {
                    Ipv6Addr::LOCALHOST
                } else {
                    *v6.ip()
                };
                Self::from_validated_parts(&ip.to_string(), true, port, false)
            }
        }
    }

    fn from_validated_parts(host: &str, is_ipv6: bool, port: NonZeroU16, https: bool) -> Self {
        let p = port.get();
        let mut host_header = if is_ipv6 {
            format!("[{host}]")
        } else {
            host.to_owned()
        };
        if !https || p != 443 {
            host_header.push(':');
            host_header.push_str(&p.to_string());
        }
        let scheme = if https { "https" } else { "http" };
        let base_url = format!("{scheme}://{host_header}");
        Self {
            base_url: Arc::from(base_url),
            host: Arc::from(host),
            host_header: Arc::from(host_header),
            port,
        }
    }

    #[must_use]
    pub fn is_https(&self) -> bool {
        self.base_url.starts_with("https://")
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.base_url
    }

    #[must_use]
    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    /// Unbracketed hostname or IP literal suitable for `TcpStream::connect((host, port))` and `NO_PROXY`.
    #[must_use]
    pub fn host(&self) -> &str {
        &self.host
    }

    /// Authority string (`host:port` or `[ipv6]:port`) sent in HTTP/1.1 `Host` headers.
    #[must_use]
    pub fn host_header(&self) -> &str {
        &self.host_header
    }

    #[must_use]
    pub const fn port(&self) -> u16 {
        self.port.get()
    }

    /// Returns `Some(SocketAddr)` when `host` is a literal IPv4 or IPv6 address.
    #[must_use]
    pub fn socket_addr(&self) -> Option<SocketAddr> {
        let ip: IpAddr = self.host.parse().ok()?;
        Some(SocketAddr::new(ip, self.port.get()))
    }
}

fn strip_optional_v1_path<'a>(rest: &'a str, original: &str) -> Result<&'a str, ValidationError> {
    let without_trailing = rest.strip_suffix('/').unwrap_or(rest);
    if let Some((authority, path)) = without_trailing.split_once('/') {
        if path.eq_ignore_ascii_case("v1") {
            Ok(authority)
        } else {
            Err(ValidationError::InvalidGatewayEndpoint {
                value: original.to_owned(),
                source: GatewayEndpointError::ContainsPath,
            })
        }
    } else {
        Ok(without_trailing)
    }
}

fn normalize_connectable_host(raw_host: &str, is_ipv6: bool) -> (String, bool) {
    if is_ipv6 {
        if let Ok(v6) = raw_host.parse::<Ipv6Addr>() {
            let norm = if v6.is_unspecified() {
                Ipv6Addr::LOCALHOST
            } else {
                v6
            };
            return (norm.to_string(), true);
        }
        return (raw_host.to_owned(), true);
    }
    if let Ok(v4) = raw_host.parse::<Ipv4Addr>() {
        let norm = if v4.is_unspecified() {
            Ipv4Addr::LOCALHOST
        } else {
            v4
        };
        return (norm.to_string(), false);
    }
    (raw_host.to_ascii_lowercase(), false)
}

impl fmt::Display for GatewayEndpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.base_url)
    }
}

impl TryFrom<String> for GatewayEndpoint {
    type Error = ValidationError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::try_new(value)
    }
}

impl From<GatewayEndpoint> for String {
    fn from(value: GatewayEndpoint) -> Self {
        value.base_url.to_string()
    }
}
