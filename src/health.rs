//! Is anything listening at the far end of a running tunnel?
//! The app cannot ask the remote host, so it probes through the tunnel itself.

use std::io::Read;
use std::net::{TcpStream, ToSocketAddrs};
use std::time::Duration;

use crate::model::{Forward, Kind};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(2);
/// How long a connection must stay open to count as "the target accepted it".
const HOLD: Duration = Duration::from_secs(3);

fn connect(host: &str, port: u16) -> Option<TcpStream> {
    (host, port).to_socket_addrs().ok()?.find_map(|a| TcpStream::connect_timeout(&a, CONNECT_TIMEOUT).ok())
}

/// TCP connect time to the SSH server in ms; a cheap stand-in for tunnel latency.
pub fn latency(host: &str, port: u16) -> Option<u32> {
    let start = std::time::Instant::now();
    connect(host, port)?;
    Some(u32::try_from(start.elapsed().as_millis()).unwrap_or(u32::MAX))
}

/// `Some(true)`: a listener answers at the far end. `Some(false)`: nothing there. `None`: cannot tell.
pub fn probe(f: &Forward) -> Option<bool> {
    probe_with(f, HOLD)
}

fn probe_with(f: &Forward, hold: Duration) -> Option<bool> {
    match f.kind {
        Kind::Dynamic => None, // no fixed target
        // -R: the far end is the local target ssh connects to for each remote client.
        Kind::Remote => Some(connect(&f.target_host, f.target_port).is_some()),
        // -L: ssh accepts on the local port, then dials the target. A refused dial closes our socket at once.
        Kind::Local => {
            let host = match f.bind_addr.as_deref() {
                None | Some("" | "*" | "0.0.0.0" | "::") => "127.0.0.1",
                Some(a) => a,
            };
            let mut s = connect(host, f.bind_port)?;
            s.set_read_timeout(Some(hold)).ok()?;
            match s.read(&mut [0u8; 1]) {
                Ok(0) => Some(false),
                Ok(_) => Some(true), // the service spoke first
                Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => Some(true),
                Err(_) => Some(false), // reset
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use uuid::Uuid;

    fn fwd(kind: Kind, bind_port: u16, target_port: u16) -> Forward {
        Forward {
            id: Uuid::nil(),
            name: "t".into(),
            kind,
            bind_addr: None,
            bind_port,
            target_host: "127.0.0.1".into(),
            target_port,
            ssh_host: "h".into(),
            ssh_port: None,
            identity: None,
            extra_opts: vec![],
            auto_start: false,
            auto_reconnect: false,
        }
    }

    fn free_port() -> u16 {
        TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
    }

    #[test]
    fn latency_needs_a_listener() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        assert!(latency("127.0.0.1", l.local_addr().unwrap().port()).is_some());
        assert_eq!(latency("127.0.0.1", free_port()), None);
    }

    #[test]
    fn remote_checks_the_local_target() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        assert_eq!(probe_with(&fwd(Kind::Remote, 1, l.local_addr().unwrap().port()), HOLD), Some(true));
        assert_eq!(probe_with(&fwd(Kind::Remote, 1, free_port()), HOLD), Some(false));
    }

    #[test]
    fn local_reads_ssh_closing_the_socket_as_no_listener() {
        let short = Duration::from_millis(300);
        // ssh whose target refused: accepts, then drops the connection.
        let closer = TcpListener::bind("127.0.0.1:0").unwrap();
        let p = closer.local_addr().unwrap().port();
        std::thread::spawn(move || drop(closer.accept()));
        assert_eq!(probe_with(&fwd(Kind::Local, p, 1), short), Some(false));
        // ssh whose target accepted: connection stays open.
        let holder = TcpListener::bind("127.0.0.1:0").unwrap();
        let p = holder.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let _keep = holder.accept();
            std::thread::sleep(Duration::from_secs(2));
        });
        assert_eq!(probe_with(&fwd(Kind::Local, p, 1), short), Some(true));
        // ssh itself not listening, and -D: cannot tell.
        assert_eq!(probe_with(&fwd(Kind::Local, free_port(), 1), short), None);
        assert_eq!(probe_with(&fwd(Kind::Dynamic, 1, 0), short), None);
    }
}
