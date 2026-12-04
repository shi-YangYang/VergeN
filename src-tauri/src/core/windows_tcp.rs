//! Read only LISTEN rows: a closed port on Windows can take seconds to refuse a connect.
use std::{
    io,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    time::Duration,
};
use windows_sys::Win32::{
    Foundation::ERROR_NOT_SUPPORTED,
    NetworkManagement::IpHelper::{MIB_TCP6ROW_OWNER_PID, MIB_TCPROW_OWNER_PID},
    Networking::WinSock::{AF_INET, AF_INET6},
};

pub(super) fn wildcard_listener_exists(address: IpAddr, port: u16) -> io::Result<bool> {
    family_listener_exists(
        if address.is_ipv4() {
            Ipv4Addr::UNSPECIFIED.into()
        } else {
            Ipv6Addr::UNSPECIFIED.into()
        },
        port,
    )
}

fn family_listener_exists(address: IpAddr, port: u16) -> io::Result<bool> {
    match address {
        IpAddr::V4(ip) => {
            let table = windows_tcp_listener_table(u32::from(AF_INET))?;
            Ok(windows_tcp_listener_rows::<MIB_TCPROW_OWNER_PID>(&table)?
                .iter()
                .any(|row| {
                    (row.dwLocalAddr == 0 || row.dwLocalAddr.to_ne_bytes() == ip.octets())
                        && windows_tcp_port(row.dwLocalPort) == port
                }))
        }
        IpAddr::V6(ip) => {
            let table = match windows_tcp_listener_table(u32::from(AF_INET6)) {
                Ok(table) => table,
                Err(error) if error.raw_os_error() == Some(ERROR_NOT_SUPPORTED.cast_signed()) => return Ok(false),
                Err(error) => return Err(error),
            };
            Ok(windows_tcp_listener_rows::<MIB_TCP6ROW_OWNER_PID>(&table)?
                .iter()
                .any(|row| {
                    (row.ucLocalAddr == [0; 16] || row.ucLocalAddr == ip.octets())
                        && windows_tcp_port(row.dwLocalPort) == port
                }))
        }
    }
}

pub(super) fn loopback_listener_exists(endpoint: SocketAddr) -> io::Result<bool> {
    if family_listener_exists(endpoint.ip(), endpoint.port())? {
        return Ok(true);
    }
    let IpAddr::V4(ip) = endpoint.ip() else {
        return Ok(false);
    };
    if !family_listener_exists(ip.to_ipv6_mapped().into(), endpoint.port())? {
        return Ok(false);
    }
    // IP Helper does not expose IPV6_V6ONLY: an IPv6 wildcard might or might not
    // serve this IPv4 endpoint. Connect only in that ambiguous case; a timeout is not proof.
    probe_mapped_v4(endpoint)
}

fn probe_mapped_v4(endpoint: SocketAddr) -> io::Result<bool> {
    use socket2::{Domain, Protocol, SockAddr, Socket, Type};
    use std::{mem::size_of_val, os::windows::io::AsRawSocket as _, ptr::null_mut};
    use windows_sys::Win32::Networking::WinSock::{
        SIO_TCP_INITIAL_RTO, SOCKET, TCP_INITIAL_RTO_NO_SYN_RETRANSMISSIONS, TCP_INITIAL_RTO_PARAMETERS, WSAIoctl,
    };
    let socket = Socket::new(Domain::IPV4, Type::STREAM, Some(Protocol::TCP))?;
    let initial_rto = TCP_INITIAL_RTO_PARAMETERS {
        Rtt: 0, // system default
        MaxSynRetransmissions: TCP_INITIAL_RTO_NO_SYN_RETRANSMISSIONS as u8,
    };
    let mut returned = 0;
    // SAFETY: the socket and in/out buffers remain valid throughout this synchronous call.
    // Applies to this disposable loopback socket only. Unsupported overrides fall back to
    // the normal bounded connect; a timeout still cannot authorize a restore.
    unsafe {
        WSAIoctl(
            socket.as_raw_socket() as SOCKET,
            SIO_TCP_INITIAL_RTO,
            (&raw const initial_rto).cast(),
            size_of_val(&initial_rto) as u32,
            null_mut(),
            0,
            &raw mut returned,
            null_mut(),
            None,
        );
    }
    match socket.connect_timeout(&SockAddr::from(endpoint), Duration::from_secs(1)) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::ConnectionRefused => Ok(false),
        Err(error) => Err(error),
    }
}

fn windows_tcp_listener_table(family: u32) -> io::Result<Vec<u32>> {
    use std::{mem::size_of, ptr::null_mut};
    use windows_sys::Win32::{
        Foundation::ERROR_INSUFFICIENT_BUFFER,
        NetworkManagement::IpHelper::{GetExtendedTcpTable, TCP_TABLE_OWNER_PID_LISTENER},
    };

    let mut byte_count = 0;
    // SAFETY: a null table is the documented size-query form; `byte_count` is writable.
    let status = unsafe {
        GetExtendedTcpTable(
            null_mut(),
            &raw mut byte_count,
            0,
            family,
            TCP_TABLE_OWNER_PID_LISTENER,
            0,
        )
    };
    if status != ERROR_INSUFFICIENT_BUFFER {
        return Err(io::Error::from_raw_os_error(status.cast_signed()));
    }

    for _ in 0..4 {
        let word_count = (byte_count as usize).div_ceil(size_of::<u32>());
        let mut table = vec![0u32; word_count];
        // SAFETY: `table` has at least `byte_count` writable bytes and the API updates
        // `byte_count` when the listener table grows between calls.
        let status = unsafe {
            GetExtendedTcpTable(
                table.as_mut_ptr().cast(),
                &raw mut byte_count,
                0,
                family,
                TCP_TABLE_OWNER_PID_LISTENER,
                0,
            )
        };
        match status {
            0 => return Ok(table),
            ERROR_INSUFFICIENT_BUFFER => {}
            error => return Err(io::Error::from_raw_os_error(error.cast_signed())),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::WouldBlock,
        "TCP listener table kept changing",
    ))
}

fn windows_tcp_listener_rows<Row>(table: &[u32]) -> io::Result<&[Row]> {
    use std::mem::{align_of, size_of, size_of_val};

    let Some((&row_count, _)) = table.split_first() else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Windows returned an empty TCP listener table",
        ));
    };
    let row_count = row_count as usize;
    let required_bytes = row_count
        .checked_mul(size_of::<Row>())
        .and_then(|rows| size_of::<u32>().checked_add(rows))
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "Windows TCP listener table is too large"))?;
    if required_bytes > size_of_val(table) || align_of::<Row>() > align_of::<u32>() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Windows returned a malformed TCP listener table",
        ));
    }

    // SAFETY: the size and alignment checks above cover `row_count` complete rows;
    // the API places them immediately after its u32 entry count.
    Ok(unsafe { std::slice::from_raw_parts(table.as_ptr().add(1).cast(), row_count) })
}

const fn windows_tcp_port(raw_port: u32) -> u16 {
    u16::from_be(raw_port as u16)
}

#[cfg(test)]
mod tests {
    use super::*;
    use socket2::{Domain, Protocol, SockAddr, Socket, Type};
    use std::net::TcpListener;

    #[test]
    fn ip_helper_matches_the_address_not_just_the_port() -> io::Result<()> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let address = listener.local_addr()?;
        assert!(loopback_listener_exists(address)?);
        assert!(!family_listener_exists(
            Ipv4Addr::new(127, 0, 0, 2).into(),
            address.port()
        )?);
        assert!(!wildcard_listener_exists(address.ip(), address.port())?);
        let wildcard = TcpListener::bind((Ipv4Addr::UNSPECIFIED, 0))?;
        assert!(loopback_listener_exists(
            (Ipv4Addr::LOCALHOST, wildcard.local_addr()?.port()).into()
        )?);
        Ok(())
    }

    #[test]
    fn an_ipv6_wildcard_can_be_ipv6_only_or_dual_stack() -> io::Result<()> {
        for v6_only in [true, false] {
            let socket = Socket::new(Domain::IPV6, Type::STREAM, Some(Protocol::TCP))?;
            socket.set_only_v6(v6_only)?;
            socket.bind(&SockAddr::from(SocketAddr::from((Ipv6Addr::UNSPECIFIED, 0))))?;
            socket.listen(1)?;
            let port = socket
                .local_addr()?
                .as_socket()
                .ok_or_else(|| io::Error::other("expected IPv6 socket"))?
                .port();
            assert!(loopback_listener_exists((Ipv6Addr::LOCALHOST, port).into())?);
            assert_eq!(loopback_listener_exists((Ipv4Addr::LOCALHOST, port).into())?, !v6_only);
        }
        Ok(())
    }
}
