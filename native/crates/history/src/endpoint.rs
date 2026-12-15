//! Endpoint identity only: no DNS, sockets or HTTP. Transport must separately enforce
//! destination approval and pin validated localhost addresses when sending.
use anyhow::{Result, ensure};
use std::net::IpAddr;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Endpoint {
    base: String,
}
impl Endpoint {
    /// Normalize without DNS. HTTP `localhost` needs `with_localhost_addresses`.
    pub fn parse(raw: &str) -> Result<Self> {
        Self::with_localhost_addresses(raw, &[])
    }
    /// Supply the complete resolver result for localhost. All addresses must be loopback.
    /// Tests inject these addresses; this crate never resolves a host.
    pub fn with_localhost_addresses(raw: &str, addresses: &[IpAddr]) -> Result<Self> {
        let cleaned = raw.trim();
        ensure!(
            !cleaned.is_empty() && !cleaned.chars().any(|c| c.is_whitespace() || c < '\u{20}'),
            "Invalid base URL"
        );
        ensure!(
            !cleaned.contains(['?', '#', '\\']),
            "Base URL contains query, fragment or backslash"
        );
        // Do not expose URL parser errors (which may include embedded credentials).
        ensure!(url::Url::parse(cleaned).is_ok(), "Invalid base URL");
        let (scheme, rest) = cleaned
            .split_once("://")
            .ok_or_else(|| anyhow::anyhow!("Invalid base URL"))?;
        let scheme = scheme.to_ascii_lowercase();
        ensure!(
            scheme == "https" || scheme == "http",
            "Invalid base URL scheme"
        );
        let (authority, path) = rest.split_once('/').map_or((rest, ""), |(a, p)| {
            (a, &rest[a.len()..a.len() + 1 + p.len()])
        });
        ensure!(
            !authority.is_empty() && !authority.contains('@'),
            "Invalid base URL authority"
        );
        let (host, port, ipv6) = if let Some(v) = authority.strip_prefix('[') {
            let (host, tail) = v
                .split_once(']')
                .ok_or_else(|| anyhow::anyhow!("Invalid IPv6 URL"))?;
            let port = if tail.is_empty() {
                None
            } else {
                Some(
                    tail.strip_prefix(':')
                        .ok_or_else(|| anyhow::anyhow!("Invalid port"))?,
                )
            };
            (host, port, true)
        } else {
            let (host, port) = authority
                .split_once(':')
                .map_or((authority, None), |(h, p)| (h, Some(p)));
            (host, port, false)
        };
        let host = host.to_lowercase();
        ensure!(!host.is_empty(), "Missing host");
        let port = port
            .filter(|p| !p.is_empty())
            .map(str::parse::<u16>)
            .transpose()
            .map_err(|_| anyhow::anyhow!("Invalid port"))?;
        ensure!(port != Some(0), "Invalid port");
        if scheme == "http" {
            let allowed = host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
                || (host == "localhost"
                    && !addresses.is_empty()
                    && addresses.iter().all(IpAddr::is_loopback));
            ensure!(allowed, "HTTP requires verified loopback addresses");
        }
        let host = if ipv6 { format!("[{host}]") } else { host };
        let netloc = port.map_or(host.clone(), |p| format!("{host}:{p}"));
        Ok(Self {
            base: format!("{scheme}://{netloc}{}", path.trim_end_matches('/')),
        })
    }
    pub fn base_url(&self) -> &str {
        &self.base
    }
    pub fn completion_url(&self) -> String {
        format!("{}/chat/completions", self.base)
    }
    pub fn credential_target(&self) -> String {
        format!("StoryAudiobook:{}", self.base)
    }
}
