//! The owner of a local socket from the IP helper's tables, which name the
//! process of every socket, whoever runs it.
use super::{App, Executable, Owners, Result, Socket, socket_rank};
use rivulet_windows::{
    process::Process,
    sockets::{self, Owned},
};
use std::{collections::HashMap, net::SocketAddr};

/// Programs here have no name but their own.
pub(crate) fn app_name(_: &str) -> Option<String> {
    None
}

pub(super) fn path(socket: Socket) -> Result<Executable> {
    paths(&[socket]).remove(0)
}

/// The executables of `sockets`, reading each table once.
pub(super) fn paths(wanted: &[Socket]) -> Vec<Result<Executable>> {
    let mut found = vec![Err("process_owner_not_found"); wanted.len()];
    let mut executables = HashMap::new();
    for protocol in [6, 17] {
        if !wanted.iter().any(|socket| socket.protocol == protocol) {
            continue;
        }
        let table = if protocol == 6 {
            sockets::tcp()
        } else {
            sockets::udp()
        };
        let by_port = table.map(|table| {
            let mut by_port: HashMap<u16, Vec<Owned>> = HashMap::new();
            for owned in table {
                by_port.entry(owned.local.port()).or_default().push(owned);
            }
            by_port
        });
        for (socket, found) in wanted.iter().zip(&mut found) {
            if socket.protocol != protocol {
                continue;
            }
            *found = match &by_port {
                Ok(by_port) => {
                    let rows = by_port.get(&socket.source.port());
                    owner(rows.map_or(&[], Vec::as_slice), *socket).and_then(|pid| {
                        executables
                            .entry(pid)
                            .or_insert_with(|| executable(pid))
                            .clone()
                    })
                }
                Err(_) => Err("process_lookup_failed"),
            };
        }
    }
    found
}

fn owner(rows: &[Owned], socket: Socket) -> Result<u32> {
    let mut owners = Owners::new();
    for row in rows {
        let unconnected = || match row.local {
            SocketAddr::V4(_) => SocketAddr::from(([0; 4], 0)),
            SocketAddr::V6(_) => SocketAddr::from(([0; 16], 0)),
        };
        let remote = row.remote.unwrap_or_else(unconnected);
        if let Some(rank) = socket_rank(socket, row.local, remote) {
            owners.add(rank, row.pid);
        }
    }
    owners.finish(socket)
}

fn executable(pid: u32) -> Result<Executable> {
    let path = Process::open(pid)
        .and_then(|process| process.path())
        .map_err(|_| "process_path_unavailable")?;
    Ok(Executable {
        pid,
        uid: None,
        path,
        app: App::default(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{TcpListener, TcpStream, UdpSocket};

    #[test]
    fn finds_this_process_for_tcp_and_udp() {
        let me = std::fs::canonicalize(std::env::current_exe().unwrap()).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let tcp = Socket {
            protocol: 6,
            source: client.local_addr().unwrap(),
            destination: client.peer_addr().unwrap(),
        };
        // Bound to every address, as most programs do.
        let udp = UdpSocket::bind("0.0.0.0:0").unwrap();
        let udp = Socket {
            protocol: 17,
            source: ([127, 0, 0, 1], udp.local_addr().unwrap().port()).into(),
            destination: "192.0.2.1:53".parse().unwrap(),
        };
        let closed = Socket {
            protocol: 6,
            source: "127.0.0.1:1".parse().unwrap(),
            destination: "192.0.2.1:53".parse().unwrap(),
        };
        let found = paths(&[tcp, udp, closed]);
        for found in &found[..2] {
            let found = found.as_ref().unwrap();
            assert_eq!(found.pid, std::process::id());
            assert_eq!(std::fs::canonicalize(&found.path).unwrap(), me);
        }
        assert_eq!(found[2], Err("process_owner_not_found"));
        assert_eq!(path(tcp).unwrap().pid, std::process::id());
    }
}
