//! Outbound fetch (§3.5): public-address resolver, robots honouring,
//! bounded response size. Transport is the system `curl` binary invoked
//! with a fixed argument vector (no shell), pinned to a validated public
//! address via `--resolve` so DNS rebinding cannot redirect the fetch.

use std::io::Read;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, ToSocketAddrs};
use std::process::{Command, Stdio};
use std::time::Duration;

pub const MAX_RESPONSE_BYTES: usize = 2 * 1024 * 1024;

pub fn is_public_ip(ip: &IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_public_v4(v4),
        IpAddr::V6(v6) => is_public_v6(v6),
    }
}

fn is_public_v4(ip: &Ipv4Addr) -> bool {
    let o = ip.octets();
    !(ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_multicast()
        || ip.is_unspecified()
        || ip.is_broadcast()
        || ip.is_documentation()
        || o[0] == 0
        || o[0] == 100 && (64..=127).contains(&o[1]) // CGNAT 100.64/10
        || o[0] == 192 && o[1] == 0 && o[2] == 0
        || o[0] == 198 && (o[1] == 18 || o[1] == 19) // benchmarking
        || o[0] >= 240)
}

fn is_public_v6(ip: &Ipv6Addr) -> bool {
    if let Some(v4) = ip.to_ipv4_mapped() {
        return is_public_v4(&v4);
    }
    !(ip.is_loopback()
        || ip.is_unspecified()
        || ip.is_multicast()
        || ip.is_unique_local()
        || ip.is_unicast_link_local())
}

/// Shape-only validation (no DNS): used by config validation.
pub fn validate_url_shape(raw: &str) -> Result<url::Url, String> {
    let u = url::Url::parse(raw).map_err(|e| format!("bad url: {e}"))?;
    if !matches!(u.scheme(), "http" | "https") {
        return Err(format!("scheme {:?} is not http(s)", u.scheme()));
    }
    if u.host_str().is_none() {
        return Err("url has no host".into());
    }
    if u.username() != "" || u.password().is_some() {
        return Err("urls with embedded credentials are rejected".into());
    }
    Ok(u)
}

/// Full SSRF validation: parse, then resolve and require *every* answer
/// to be a public address. Returns the URL and one validated address.
pub fn resolve_public(raw: &str) -> Result<(url::Url, IpAddr), String> {
    let u = validate_url_shape(raw)?;
    let host = u.host_str().unwrap().to_string();
    if let Ok(ip) = host.parse::<IpAddr>() {
        if is_public_ip(&ip) {
            return Ok((u, ip));
        }
        return Err(format!("host {host} is not a public address"));
    }
    let port = u.port_or_known_default().unwrap_or(443);
    let addrs: Vec<IpAddr> = (host.as_str(), port)
        .to_socket_addrs()
        .map_err(|e| format!("resolve {host}: {e}"))?
        .map(|s| s.ip())
        .collect();
    if addrs.is_empty() {
        return Err(format!("resolve {host}: no addresses"));
    }
    if let Some(bad) = addrs.iter().find(|ip| !is_public_ip(ip)) {
        return Err(format!("host {host} resolves to non-public address {bad}"));
    }
    Ok((u, addrs[0]))
}

/// Minimal robots.txt evaluation: returns true when `path` is disallowed
/// for a user agent containing `ua_token` (or `*`).
pub fn robots_disallows(robots_txt: &str, ua_token: &str, path: &str) -> bool {
    let mut applies = false;
    let mut disallowed = false;
    for line in robots_txt.lines() {
        let line = line.trim();
        if let Some(v) = line.strip_prefix("User-agent:") {
            let v = v.trim();
            applies = v == "*" || ua_token.to_lowercase().contains(&v.to_lowercase());
        } else if applies {
            if let Some(v) = line.strip_prefix("Disallow:") {
                let v = v.trim();
                if !v.is_empty() && path.starts_with(v) {
                    disallowed = true;
                }
            }
        }
    }
    disallowed
}

pub struct FetchOutcome {
    pub status: u32,
    pub body: String,
    pub x_robots_tag: Option<String>,
    pub location: Option<String>,
}

/// Bounded fetch through the public-address resolver. Redirects are
/// followed manually (max 3) and every hop is re-validated (§3.5).
pub fn fetch(raw_url: &str, timeout: Duration) -> Result<FetchOutcome, String> {
    let mut current = raw_url.to_string();
    for hop in 0..=3 {
        let (u, ip) = resolve_public(&current)?;
        // robots.txt honouring for the search path (§3.5).
        if hop == 0 {
            let robots_url = format!("{}://{}/robots.txt", u.scheme(), u.host_str().unwrap());
            if let Ok(r) = fetch_once(&robots_url, timeout.min(Duration::from_secs(3))) {
                if r.status == 200 && robots_disallows(&r.body, "edging-core", u.path()) {
                    return Err("robots.txt disallows this path".into());
                }
            }
        }
        let out = fetch_once_with(&u, ip, timeout)?;
        if matches!(out.status, 301 | 302 | 303 | 307 | 308) {
            match &out.location {
                Some(loc) => {
                    let next = u.join(loc).map_err(|e| format!("redirect join: {e}"))?;
                    current = next.to_string();
                    continue;
                }
                None => return Err("redirect without location".into()),
            }
        }
        return Ok(out);
    }
    Err("too many redirects".into())
}

fn fetch_once(raw_url: &str, timeout: Duration) -> Result<FetchOutcome, String> {
    let (u, ip) = resolve_public(raw_url)?;
    fetch_once_with(&u, ip, timeout)
}

fn fetch_once_with(u: &url::Url, ip: IpAddr, timeout: Duration) -> Result<FetchOutcome, String> {
    let host = u.host_str().unwrap().to_string();
    let port = u.port_or_known_default().unwrap_or(443);
    let secs = timeout.as_secs().max(1).to_string();
    let resolve = format!("{host}:{port}:{ip}");
    let mut child = Command::new("curl")
        .args([
            "-sS",
            "--max-time",
            &secs,
            "--max-filesize",
            &MAX_RESPONSE_BYTES.to_string(),
            "--resolve",
            &resolve,
            "-A",
            &crate::user_agent(),
            "-D",
            "-",
            u.as_str(),
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("spawn curl: {e}"))?;
    let mut buf = Vec::new();
    if let Some(mut so) = child.stdout.take() {
        let mut limited = (&mut so).take((MAX_RESPONSE_BYTES + 65536) as u64);
        limited
            .read_to_end(&mut buf)
            .map_err(|e| format!("read curl output: {e}"))?;
    }
    let status = child.wait().map_err(|e| format!("wait curl: {e}"))?;
    let text = String::from_utf8_lossy(&buf).to_string();
    // curl -D - prepends response headers to stdout.
    let (headers, body) = split_headers(&text);
    let status_code = headers
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse::<u32>().ok())
        .unwrap_or(0);
    let x_robots = headers
        .lines()
        .find(|l| l.to_lowercase().starts_with("x-robots-tag:"))
        .map(|l| l.split(':').nth(1).unwrap_or("").trim().to_string());
    if x_robots
        .as_deref()
        .map(|v| v.contains("noindex"))
        .unwrap_or(false)
    {
        // X-Robots-Tag honoured: content is still returned to the caller
        // (it is metadata for ranking, not a fetch refusal), but flagged.
    }
    let location = headers
        .lines()
        .find(|l| l.to_lowercase().starts_with("location:"))
        .map(|l| {
            l.split_once(':')
                .map(|x| x.1)
                .unwrap_or("")
                .trim()
                .to_string()
        });
    if !status.success() && status_code == 0 {
        return Err(format!("curl exited {status}"));
    }
    Ok(FetchOutcome {
        status: status_code,
        body,
        x_robots_tag: x_robots,
        location,
    })
}

fn split_headers(text: &str) -> (String, String) {
    if let Some(idx) = text.find("\r\n\r\n") {
        (text[..idx].to_string(), text[idx + 4..].to_string())
    } else if let Some(idx) = text.find("\n\n") {
        (text[..idx].to_string(), text[idx + 2..].to_string())
    } else {
        (String::new(), text.to_string())
    }
}
