use super::Endpoint;
use std::{
    io,
    net::{Ipv4Addr, Ipv6Addr, SocketAddr},
};

impl Endpoint {
    pub(super) fn is_listening(&self) -> io::Result<bool> {
        self.check_with(loopback_is_listening)
    }

    fn check_with(&self, probe: impl Fn(SocketAddr) -> io::Result<bool>) -> io::Result<bool> {
        match *self {
            Self::Loopback { address, port } if address.is_loopback() => probe(SocketAddr::new(address, port)),
            Self::Localhost(port) => {
                let v4 = probe((Ipv4Addr::LOCALHOST, port).into());
                if matches!(v4, Ok(true)) {
                    return Ok(true);
                }
                let v6 = probe((Ipv6Addr::LOCALHOST, port).into());
                // Either live family suffices. Require two definitive negatives before restoring.
                if matches!(v6, Ok(true)) { Ok(true) } else { v4.and(v6) }
            }
            // Including an invalid/legacy receipt with a non-loopback address: never probe the network.
            Self::Loopback { .. } | Self::Unverified => Ok(true),
        }
    }
}

#[cfg(windows)]
use crate::core::windows_tcp::loopback_listener_exists as loopback_is_listening;

#[cfg(unix)]
mod unix;
#[cfg(unix)]
use unix::loopback_is_listening;

#[cfg(test)]
mod tests {
    use super::*;
    use socket2::{Domain, Protocol, SockAddr, Socket, Type};
    use std::cell::Cell;

    #[test]
    fn bound_but_not_listening_and_listening_loopback_are_distinct() -> io::Result<()> {
        // Keep the port reserved so another test cannot acquire it between checks.
        let socket = Socket::new(Domain::IPV4, Type::STREAM, Some(Protocol::TCP))?;
        socket.bind(&SockAddr::from(SocketAddr::from((Ipv4Addr::LOCALHOST, 0))))?;
        let address = socket
            .local_addr()?
            .as_socket()
            .ok_or_else(|| io::Error::other("not a TCP socket"))?;
        let endpoint = Endpoint::Loopback {
            address: address.ip(),
            port: address.port(),
        };
        assert!(!endpoint.is_listening()?);
        socket.listen(1)?;
        assert!(endpoint.is_listening()?);
        Ok(())
    }

    #[test]
    fn uncertain_is_not_absent_and_one_live_address_is_sufficient() {
        let localhost = Endpoint::Localhost(7897);
        let timed_out = || Err(io::Error::from(io::ErrorKind::TimedOut));
        assert!(
            localhost
                .check_with(|addr| if addr.is_ipv4() { timed_out() } else { Ok(false) })
                .is_err()
        );
        assert!(matches!(
            localhost.check_with(|addr| if addr.is_ipv4() { timed_out() } else { Ok(true) }),
            Ok(true)
        ));
        assert!(matches!(localhost.check_with(|_| Ok(false)), Ok(false)));
        let calls = Cell::new(0);
        let untrusted = Endpoint::Loopback {
            address: Ipv4Addr::new(192, 0, 2, 1).into(),
            port: 8080,
        };
        for endpoint in [untrusted, Endpoint::Unverified] {
            assert!(matches!(
                endpoint.check_with(|_| {
                    calls.set(calls.get() + 1);
                    Ok(false)
                }),
                Ok(true)
            ));
        }
        assert_eq!(calls.get(), 0);
    }
}
