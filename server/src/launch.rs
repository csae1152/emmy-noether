//! Start without arguments (double click): fixed database location, an already
//! running instance is reused, and errors stay readable.

use std::io::{IsTerminal, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::PathBuf;
use std::time::Duration;

/// Answer of `/health`, by which a second start recognises a running instance.
pub const HEALTH: &str = "emmy-noether is running";

/// Per-user database file, independent of the current directory.
pub fn default_db() -> PathBuf {
    let var = |k: &str| std::env::var_os(k).filter(|v| !v.is_empty()).map(PathBuf::from);
    let dir = if cfg!(windows) {
        var("LOCALAPPDATA").map(|d| d.join("Emmy Noether"))
    } else if cfg!(target_os = "macos") {
        var("HOME").map(|d| d.join("Library/Application Support/Emmy Noether"))
    } else {
        var("XDG_DATA_HOME").or_else(|| var("HOME").map(|d| d.join(".local/share"))).map(|d| d.join("emmy-noether"))
    };
    dir.unwrap_or_default().join("noether.db")
}

/// Is an emmy-noether server listening on `addr`?
pub fn is_running(addr: SocketAddr) -> bool {
    let ask = || -> std::io::Result<String> {
        let mut s = TcpStream::connect_timeout(&addr, Duration::from_millis(500))?;
        s.set_read_timeout(Some(Duration::from_secs(1)))?;
        s.set_write_timeout(Some(Duration::from_secs(1)))?;
        write!(s, "GET /health HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n")?;
        let mut out = Vec::new();
        s.take(4096).read_to_end(&mut out)?;
        Ok(String::from_utf8_lossy(&out).into_owned())
    };
    ask().is_ok_and(|r| r.contains(HEALTH))
}

/// Keeps the console window of a double-clicked program open.
pub fn wait_for_enter() {
    if std::io::stdin().is_terminal() {
        println!("\nPress Enter to close.");
        let _ = std::io::stdin().read_line(&mut String::new());
    }
}
