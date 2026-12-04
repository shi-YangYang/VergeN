//! Only consult the listener table when a local connect is inconclusive. Absence of the
//! port in a complete table is definitive; an unrelated or ambiguous listener is not.
use std::{
    fs::File,
    io::{self, Read as _},
    net::{SocketAddr, TcpStream},
    time::Duration,
};

pub(super) fn loopback_is_listening(endpoint: SocketAddr) -> io::Result<bool> {
    match TcpStream::connect_timeout(&endpoint, Duration::from_millis(180)) {
        Ok(_) => Ok(true),
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::ConnectionRefused | io::ErrorKind::AddrNotAvailable
            ) || error.raw_os_error() == Some(libc::EAFNOSUPPORT) =>
        {
            Ok(false)
        }
        Err(error) if matches!(error.kind(), io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock) => {
            if port_in_listener_table(endpoint.port())? {
                Err(error)
            } else {
                Ok(false)
            }
        }
        Err(error) => Err(error),
    }
}

fn invalid_table() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "incomplete or unrecognized TCP listener table",
    )
}

fn read_snapshot(file: File) -> io::Result<String> {
    const LIMIT: u64 = 4 * 1024 * 1024;
    let mut table = String::new();
    file.take(LIMIT + 1).read_to_string(&mut table)?;
    if table.len() as u64 > LIMIT || !table.ends_with('\n') {
        return Err(invalid_table());
    }
    Ok(table)
}

#[cfg(target_os = "macos")]
fn port_in_listener_table(port: u16) -> io::Result<bool> {
    use std::{
        io::{Seek as _, SeekFrom},
        process::{Command, Stdio},
        time::Instant,
    };
    // -L: only listening sockets, not connections. Keep pipes out of the wait loop so an
    // unexpectedly large inventory cannot block the child; the tempfile is private and unlinked.
    let mut output = tempfile::tempfile()?;
    let mut child = Command::new("/usr/sbin/netstat")
        .args(["-Lan", "-p", "tcp"])
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(output.try_clone()?)
        .stderr(output.try_clone()?)
        .spawn()?;
    let deadline = Instant::now() + Duration::from_millis(750);
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => break,
            Ok(Some(_)) => return Err(invalid_table()),
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(10)),
            status => {
                let _ = child.kill();
                // Reap away from the recovery lock, even if the native query was wedged.
                std::thread::spawn(move || {
                    let _ = child.wait();
                });
                return Err(status.err().unwrap_or_else(|| io::ErrorKind::TimedOut.into()));
            }
        }
    }
    output.seek(SeekFrom::Start(0))?;
    macos_table_contains(&read_snapshot(output)?, port)
}

#[cfg(any(target_os = "macos", test))]
fn macos_table_contains(table: &str, port: u16) -> io::Result<bool> {
    let mut lines = table.lines();
    if lines.next() != Some("Current listen queue sizes (qlen/incqlen/maxqlen)")
        || !lines
            .next()
            .is_some_and(|line| line.split_ascii_whitespace().eq(["Listen", "Local", "Address"]))
    {
        return Err(invalid_table());
    }
    for line in lines {
        let mut fields = line.split_ascii_whitespace();
        let queue = fields.next().ok_or_else(invalid_table)?;
        let local = fields.next().ok_or_else(invalid_table)?;
        if queue.split('/').count() != 3
            || !queue.split('/').all(|n| n.parse::<u32>().is_ok())
            || fields.next().is_some()
        {
            return Err(invalid_table());
        }
        let (_, raw_port) = local.rsplit_once('.').ok_or_else(invalid_table)?;
        if raw_port.parse::<u16>().map_err(|_| invalid_table())? == port {
            return Ok(true);
        }
    }
    Ok(false)
}

#[cfg(target_os = "linux")]
fn port_in_listener_table(port: u16) -> io::Result<bool> {
    for file in ["/proc/self/net/tcp", "/proc/self/net/tcp6"] {
        if linux_table_contains(&read_snapshot(File::open(file)?)?, port)? {
            return Ok(true);
        }
    }
    Ok(false)
}

#[cfg(any(target_os = "linux", test))]
fn linux_table_contains(table: &str, port: u16) -> io::Result<bool> {
    let mut lines = table.lines();
    let header = lines.next().ok_or_else(invalid_table)?;
    let mut labels = header.split_ascii_whitespace();
    if labels.next() != Some("sl")
        || labels.next() != Some("local_address")
        || !matches!(labels.next(), Some("rem_address" | "remote_address"))
        || labels.next() != Some("st")
    {
        return Err(invalid_table());
    }
    for line in lines {
        let mut fields = line.split_ascii_whitespace().skip(1);
        let local = fields.next().ok_or_else(invalid_table)?;
        let (_, raw_port) = local.split_once(':').ok_or_else(invalid_table)?;
        let local_port = u16::from_str_radix(raw_port, 16).map_err(|_| invalid_table())?;
        let state = u8::from_str_radix(fields.nth(1).ok_or_else(invalid_table)?, 16).map_err(|_| invalid_table())?;
        if local_port == port && state == 0x0a {
            return Ok(true);
        } // TCP_LISTEN
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_a_complete_no_listener_table_proves_absence() -> io::Result<()> {
        let mac = "Current listen queue sizes (qlen/incqlen/maxqlen)\nListen         Local Address\n0/0/128  *.7897\n0/0/10 ::1.7898\n";
        assert!(macos_table_contains(mac, 7897)?);
        assert!(!macos_table_contains(mac, 7900)?);
        assert!(macos_table_contains(&format!("{mac}incomplete row"), 7900).is_err());
        let linux = "sl local_address rem_address st tx_queue\n0: 0100007F:1ED9 00000000:0000 0A\n1: 0100007F:1EDA 0100007F:0101 01\n";
        assert!(linux_table_contains(linux, 7897)?);
        assert!(!linux_table_contains(linux, 7898)?);
        assert!(linux_table_contains("unrecognized table header\n", 7897).is_err());
        Ok(())
    }
}
