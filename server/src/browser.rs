//! Opens the web interface in the default browser when `serve` starts.

use std::io::IsTerminal;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

/// Address to visit for a listening socket: a wildcard address (0.0.0.0, ::)
/// is not a destination, so the loopback address is used instead.
pub fn visit_url(bound: SocketAddr) -> String {
    let ip = match bound.ip() {
        IpAddr::V4(a) if a.is_unspecified() => IpAddr::V4(Ipv4Addr::LOCALHOST),
        IpAddr::V6(a) if a.is_unspecified() => IpAddr::V6(Ipv6Addr::LOCALHOST),
        ip => ip,
    };
    format!("http://{}", SocketAddr::new(ip, bound.port()))
}

/// Only for somebody sitting at the machine: not from scripts or services
/// (no terminal), not over SSH, not on a Linux host without a display.
/// `launched`: started without a command; a file manager gives no terminal.
pub fn should_open(launched: bool) -> bool {
    let set = |k: &str| std::env::var_os(k).is_some_and(|v| !v.is_empty());
    let has_display =
        !cfg!(target_os = "linux") || ["DISPLAY", "WAYLAND_DISPLAY", "BROWSER"].iter().any(|k| set(k));
    (launched || std::io::stdout().is_terminal()) && !set("SSH_CONNECTION") && has_display
}

/// Opens `url` in the background; a failure is reported but never stops the server.
pub fn open(url: String) {
    tokio::task::spawn_blocking(move || {
        if let Err(e) = webbrowser::open(&url) {
            eprintln!("could not open a browser ({e}) – open {url} yourself");
        }
    });
}

/// Opens `url` for a program that ends right afterwards.
pub fn open_and_wait(url: &str) -> anyhow::Result<()> {
    if should_open(true) {
        webbrowser::open(url).map_err(|e| anyhow::anyhow!("could not open a browser ({e}) – open {url} yourself"))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::visit_url;

    #[test]
    fn wildcard_addresses_become_loopback() {
        let url = |a: &str| visit_url(a.parse().unwrap());
        assert_eq!(url("127.0.0.1:8080"), "http://127.0.0.1:8080");
        assert_eq!(url("0.0.0.0:9000"), "http://127.0.0.1:9000");
        assert_eq!(url("[::]:8080"), "http://[::1]:8080");
        assert_eq!(url("192.168.1.5:80"), "http://192.168.1.5:80");
    }
}
