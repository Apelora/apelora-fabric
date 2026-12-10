// SPDX-License-Identifier: AGPL-3.0-only
//! Answers an application's service names and forwards every other lookup.
//!
//! Runs inside the resolver module, not on the cluster members. It reads
//! `/etc/apelora-dns.records` (`name address` lines, the same text as `user.apelora.dns`)
//! and `/etc/apelora-dns.upstream` (the resolvers the instance had before it took over)
//! on every query, so a rewrite of either file is picked up without a restart.
//! Listens on UDP and TCP port 53. The environment variables
//! `APELORA_DNS_RECORDS_FILE` and `APELORA_DNS_UPSTREAM_FILE` override the paths.

use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener, UdpSocket};
use std::time::{Duration, Instant};

use apelora_domain::dns::{self, Decision};

const RECORDS: &str = "/etc/apelora-dns.records";
const UPSTREAM: &str = "/etc/apelora-dns.upstream";

fn main() {
    let records = std::env::var("APELORA_DNS_RECORDS_FILE").unwrap_or_else(|_| RECORDS.to_owned());
    let upstream =
        std::env::var("APELORA_DNS_UPSTREAM_FILE").unwrap_or_else(|_| UPSTREAM.to_owned());
    let udp = match UdpSocket::bind("0.0.0.0:53") {
        Ok(socket) => socket,
        Err(e) => {
            eprintln!("apelora-dns: UDP port 53: {e}");
            std::process::exit(1);
        }
    };
    eprintln!("apelora-dns: serving service names from {records}");
    let records_tcp = records.clone();
    let upstream_tcp = upstream.clone();
    std::thread::spawn(move || serve_tcp(&records_tcp, &upstream_tcp));
    if let Ok(v6) = UdpSocket::bind("[::]:53") {
        let records_v6 = records.clone();
        let upstream_v6 = upstream.clone();
        std::thread::spawn(move || serve_udp(v6, &records_v6, &upstream_v6));
    }
    serve_udp(udp, &records, &upstream);
}

fn serve_udp(socket: UdpSocket, records: &str, upstream: &str) {
    let mut buf = [0u8; 4096];
    loop {
        let Ok((n, from)) = socket.recv_from(&mut buf) else {
            continue;
        };
        if let Some(response) = answer(&buf[..n], records, upstream) {
            let _ = socket.send_to(&response, from);
        }
    }
}

fn serve_tcp(records: &str, upstream: &str) {
    let Ok(listener) = TcpListener::bind("0.0.0.0:53") else {
        eprintln!("apelora-dns: TCP port 53 is not available; UDP still answers");
        return;
    };
    for conn in listener.incoming() {
        let Ok(mut stream) = conn else {
            continue;
        };
        let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
        let mut len = [0u8; 2];
        if stream.read_exact(&mut len).is_err() {
            continue;
        }
        let n = usize::from(u16::from_be_bytes(len));
        if !(12..=4096).contains(&n) {
            continue;
        }
        let mut query = vec![0u8; n];
        if stream.read_exact(&mut query).is_err() {
            continue;
        }
        if let Some(response) = answer(&query, records, upstream) {
            let size = u16::try_from(response.len()).unwrap_or(u16::MAX);
            let _ = stream.write_all(&size.to_be_bytes());
            let _ = stream.write_all(&response[..usize::from(size)]);
        }
    }
}

fn answer(query: &[u8], records_path: &str, upstream_path: &str) -> Option<Vec<u8>> {
    let text = std::fs::read_to_string(records_path).unwrap_or_default();
    let records = dns::parse_records(&text);
    match dns::decide(query, &records)? {
        Decision::Packet(packet) => Some(packet),
        Decision::Forward => Some(forward(
            query,
            &upstreams(upstream_path)
                .into_iter()
                .map(|ip| SocketAddr::new(ip, 53))
                .collect::<Vec<_>>(),
        )),
    }
}

fn upstreams(path: &str) -> Vec<IpAddr> {
    std::fs::read_to_string(path)
        .map(|text| dns::parse_address_list(&text))
        .unwrap_or_default()
}

/// Asks the upstreams in turn and returns the first answer to this query, or SERVFAIL.
fn forward(query: &[u8], upstreams: &[SocketAddr]) -> Vec<u8> {
    let id = u16::from_be_bytes([
        query.first().copied().unwrap_or(0),
        query.get(1).copied().unwrap_or(0),
    ]);
    upstreams
        .iter()
        .find_map(|upstream| ask(query, *upstream, Duration::from_secs(2)))
        .unwrap_or_else(|| dns::servfail(id))
}

/// Sends the query to one upstream and waits up to `wait` for its answer. The socket is
/// connected to the upstream, so the system drops datagrams from any other address, and only a
/// reply with the query's id and question is taken (`dns::answers`): anything else is skipped,
/// so a forged datagram that arrives first cannot become the answer.
fn ask(query: &[u8], upstream: SocketAddr, wait: Duration) -> Option<Vec<u8>> {
    let local = match upstream {
        SocketAddr::V4(_) => SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0)),
        SocketAddr::V6(_) => SocketAddr::from((Ipv6Addr::UNSPECIFIED, 0)),
    };
    let socket = UdpSocket::bind(local).ok()?;
    socket.connect(upstream).ok()?;
    socket.send(query).ok()?;
    let deadline = Instant::now() + wait;
    let mut buf = [0u8; 4096];
    loop {
        let left = deadline
            .checked_duration_since(Instant::now())
            .filter(|d| !d.is_zero())?;
        socket.set_read_timeout(Some(left)).ok()?;
        match socket.recv(&mut buf) {
            Ok(n) if dns::answers(query, &buf[..n]) => return Some(buf[..n].to_vec()),
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => return None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A query for `name`, type A, recursion desired.
    fn query(id: u16, name: &str) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend(id.to_be_bytes());
        out.extend([0x01, 0x00, 0x00, 0x01, 0, 0, 0, 0, 0, 0]);
        for label in name.split('.') {
            out.push(u8::try_from(label.len()).expect("label"));
            out.extend(label.as_bytes());
        }
        out.extend([0, 0x00, 0x01, 0x00, 0x01]);
        out
    }

    #[test]
    fn a_forwarded_query_takes_only_the_upstreams_answer_to_it() {
        let upstream = UdpSocket::bind("127.0.0.1:0").expect("upstream");
        let at = upstream.local_addr().expect("address");
        let spoofer = UdpSocket::bind("127.0.0.1:0").expect("spoofer");
        let asked = query(0x1234, "example.org");
        let seen = asked.clone();
        let answer = |id, name, a: [u8; 4]| dns::a_response(id, name, Ipv4Addr::from(a));
        let genuine = answer(0x1234, "example.org", [192, 0, 2, 10]);
        let reply = genuine.clone();
        let server = std::thread::spawn(move || {
            let mut buf = [0u8; 512];
            let (n, from) = upstream.recv_from(&mut buf).expect("query");
            assert_eq!(&buf[..n], &seen[..]);
            // First, from another address: a forged answer to exactly this query.
            spoofer
                .send_to(&answer(0x1234, "example.org", [203, 0, 113, 66]), from)
                .expect("spoof");
            std::thread::sleep(Duration::from_millis(100));
            // Then, from the upstream itself: another id, another question, the answer.
            for wrong in [
                answer(0x4321, "example.org", [203, 0, 113, 67]),
                answer(0x1234, "example.com", [203, 0, 113, 68]),
            ] {
                upstream.send_to(&wrong, from).expect("wrong");
            }
            std::thread::sleep(Duration::from_millis(50));
            upstream.send_to(&reply, from).expect("answer");
        });
        let got = forward(&asked, &[at]);
        server.join().expect("server");
        assert_eq!(got, genuine);
    }

    #[test]
    fn an_upstream_that_never_answers_the_query_ends_in_servfail() {
        let upstream = UdpSocket::bind("127.0.0.1:0").expect("upstream");
        let at = upstream.local_addr().expect("address");
        let asked = query(0x0042, "example.org");
        let server = std::thread::spawn(move || {
            let mut buf = [0u8; 512];
            let (_, from) = upstream.recv_from(&mut buf).expect("query");
            let wrong = dns::a_response(0x0043, "example.org", Ipv4Addr::new(203, 0, 113, 1));
            upstream.send_to(&wrong, from).expect("wrong");
        });
        assert_eq!(forward(&asked, &[at]), dns::servfail(0x0042));
        server.join().expect("server");
    }
}
