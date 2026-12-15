//! The local-only network policy: with `privacy.local_only` set, nothing may leave loopback.

use crate::LlmError;
use url::{Host, Url};

/// Loopback means `localhost`, `127.0.0.0/8` or `::1`. Anything else is `LlmError::Blocked` when
/// `local_only` is set. The error names the host only: never credentials, path or query.
pub fn check_url(url: &Url, local_only: bool) -> Result<(), LlmError> {
    if !local_only || is_loopback(url) {
        return Ok(());
    }
    Err(LlmError::Blocked(format!(
        "{} is not a loopback host",
        url.host_str().unwrap_or("(no host)")
    )))
}

fn is_loopback(url: &Url) -> bool {
    match url.host() {
        Some(Host::Domain(d)) => d.trim_end_matches('.').eq_ignore_ascii_case("localhost"),
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => {
            ip.is_loopback() || ip.to_ipv4_mapped().is_some_and(|v4| v4.is_loopback())
        }
        None => false,
    }
}
