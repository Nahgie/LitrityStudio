//! Linux abstract sockets avoid path-length limits and do not depend on Unix
//! permission bits on a Windows-mounted project. Authenticate *both* ends.
//! On the other desktops, the capability is kept in the private app folder.

#[cfg(target_os = "linux")]
mod transport {
    pub(crate) use std::os::unix::net::UnixStream as Stream;
    use std::{
        io,
        os::{
            linux::net::SocketAddrExt,
            unix::net::{SocketAddr, UnixListener},
        },
    };

    fn address(key: &str) -> io::Result<SocketAddr> {
        SocketAddr::from_abstract_name(format!("litrity-studio-{key}"))
    }

    pub(crate) fn bind(key: &str) -> io::Result<(UnixListener, u16)> {
        Ok((UnixListener::bind_addr(&address(key)?)?, 0))
    }

    fn check(stream: &Stream) -> io::Result<()> {
        let peer = rustix::net::sockopt::socket_peercred(stream)?;
        if peer.uid != rustix::process::geteuid() {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        Ok(())
    }

    pub(crate) fn open(key: &str, _port: u16) -> io::Result<Stream> {
        let stream = Stream::connect_addr(&address(key)?)?;
        check(&stream)?;
        Ok(stream)
    }

    pub(crate) fn prepare(stream: &Stream) -> io::Result<()> {
        check(stream)
    }
}

#[cfg(not(target_os = "linux"))]
mod transport {
    pub(crate) use std::net::TcpStream as Stream;
    use std::{
        io,
        net::{Ipv4Addr, SocketAddr, TcpListener},
    };

    pub(crate) fn bind(_key: &str) -> io::Result<(TcpListener, u16)> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let port = listener.local_addr()?.port();
        Ok((listener, port))
    }

    pub(crate) fn open(_key: &str, port: u16) -> io::Result<Stream> {
        let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
        let stream = Stream::connect_timeout(&address, super::super::CONNECT_TIMEOUT)?;
        stream.set_nodelay(true)?;
        Ok(stream)
    }

    pub(crate) fn prepare(stream: &Stream) -> io::Result<()> {
        stream.set_nodelay(true)
    }
}

pub(crate) use transport::{Stream, bind, open, prepare};
