use std::io::ErrorKind;
use std::net::{IpAddr, SocketAddr, TcpStream, ToSocketAddrs};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// Result of a single target check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeResult {
    pub ok: bool,
    pub latency: Option<Duration>,
    pub error: Option<String>,
}

impl ProbeResult {
    pub fn up(latency: Option<Duration>) -> Self {
        Self {
            ok: true,
            latency,
            error: None,
        }
    }

    pub fn down(error: impl Into<String>) -> Self {
        Self {
            ok: false,
            latency: None,
            error: Some(error.into()),
        }
    }
}

/// Runs a check: ICMP ping when no port is given, TCP connect when a port is given.
pub fn check(host: &str, port: Option<u16>, timeout: Duration) -> ProbeResult {
    match port {
        Some(port) => tcp_check(host, port, timeout),
        None => ping_check(host, timeout),
    }
}

/// Timeout text for error messages: `2s` or `500ms`.
pub fn format_timeout(timeout: Duration) -> String {
    if timeout.as_millis() % 1000 == 0 {
        format!("{}s", timeout.as_secs())
    } else {
        format!("{}ms", timeout.as_millis())
    }
}

enum ResolveError {
    Timeout,
    Failed(String),
}

fn tcp_check(host: &str, port: u16, timeout: Duration) -> ProbeResult {
    let deadline = Instant::now() + timeout;
    let addrs = match resolve(host, port, timeout) {
        Ok(addrs) if !addrs.is_empty() => addrs,
        Ok(_) => return ProbeResult::down("dns: no addresses"),
        Err(ResolveError::Timeout) => return ProbeResult::down("timeout (DNS)"),
        Err(ResolveError::Failed(message)) => {
            return ProbeResult::down(format!("dns: {}", message));
        }
    };

    if addrs.len() == 1 {
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            return ProbeResult::down("timeout");
        };
        if remaining.is_zero() {
            return ProbeResult::down("timeout");
        }
        let started = Instant::now();
        return match TcpStream::connect_timeout(&addrs[0], remaining) {
            Ok(stream) => {
                drop(stream);
                ProbeResult::up(Some(started.elapsed()))
            }
            Err(error) => ProbeResult::down(classify_tcp_error(&error)),
        };
    }

    connect_any(addrs, deadline)
}

/// Tries all addresses of a host name in parallel and returns the first
/// successful connect. This way an address family that is unreachable
/// (for example IPv6) does not consume the whole timeout before the others.
fn connect_any(addrs: Vec<SocketAddr>, deadline: Instant) -> ProbeResult {
    let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
        return ProbeResult::down("timeout");
    };
    if remaining.is_zero() {
        return ProbeResult::down("timeout");
    }

    let attempts = addrs.len();
    let (tx, rx) = mpsc::channel();
    for addr in addrs {
        let tx = tx.clone();
        std::thread::spawn(move || {
            let started = Instant::now();
            let result = TcpStream::connect_timeout(&addr, remaining)
                .map(|stream| {
                    drop(stream);
                    started.elapsed()
                })
                .map_err(|error| classify_tcp_error(&error));
            let _ = tx.send(result);
        });
    }
    drop(tx);

    let mut last_error = None;
    for _ in 0..attempts {
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            return ProbeResult::down("timeout");
        };
        if remaining.is_zero() {
            return ProbeResult::down("timeout");
        }
        match rx.recv_timeout(remaining) {
            Ok(Ok(latency)) => return ProbeResult::up(Some(latency)),
            Ok(Err(error)) => last_error = Some(error),
            Err(_) => return ProbeResult::down("timeout"),
        }
    }

    ProbeResult::down(last_error.unwrap_or_else(|| "connect failed".into()))
}

fn resolve(host: &str, port: u16, timeout: Duration) -> Result<Vec<SocketAddr>, ResolveError> {
    if let Ok(ip) = host.parse::<IpAddr>() {
        return Ok(vec![SocketAddr::new(ip, port)]);
    }

    // getaddrinfo has no timeout, so resolve in a separate thread.
    // If the thread hangs, it will finish on its own while the check times out.
    let host_owned = host.to_string();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let result = (host_owned.as_str(), port)
            .to_socket_addrs()
            .map(|iter| iter.collect::<Vec<_>>())
            .map_err(clean_dns_error);
        let _ = tx.send(result);
    });

    match rx.recv_timeout(timeout) {
        Ok(Ok(addrs)) => Ok(addrs),
        Ok(Err(message)) => Err(ResolveError::Failed(message)),
        Err(mpsc::RecvTimeoutError::Timeout) => Err(ResolveError::Timeout),
        Err(mpsc::RecvTimeoutError::Disconnected) => {
            Err(ResolveError::Failed("resolver terminated unexpectedly".into()))
        }
    }
}

fn clean_dns_error(error: std::io::Error) -> String {
    let text = error.to_string();
    let text = text
        .strip_prefix("failed to lookup address information: ")
        .unwrap_or(&text);
    text.to_string()
}

fn classify_tcp_error(error: &std::io::Error) -> String {
    match error.kind() {
        ErrorKind::ConnectionRefused => "connection refused".into(),
        ErrorKind::TimedOut => "timeout".into(),
        ErrorKind::NetworkUnreachable => "network unreachable".into(),
        ErrorKind::HostUnreachable => "host unreachable".into(),
        ErrorKind::ConnectionReset => "connection reset".into(),
        _ => format!("connect: {}", error),
    }
}

fn ping_check(host: &str, timeout: Duration) -> ProbeResult {
    let wait_secs = timeout.as_secs_f64().ceil().max(1.0) as u64;
    let mut child = match Command::new("ping")
        .args(["-n", "-c", "1", "-W", &wait_secs.to_string(), host])
        .env("LC_ALL", "C")
        .env("LANG", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(child) => child,
        Err(error) => return ProbeResult::down(classify_spawn_error(&error)),
    };

    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) => {
                let now = Instant::now();
                if now >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return ProbeResult::down(format!(
                        "timeout ({})",
                        format_timeout(timeout)
                    ));
                }
                let remaining = deadline.saturating_duration_since(now);
                std::thread::sleep(Duration::from_millis(10).min(remaining));
            }
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return ProbeResult::down(format!("ping: {}", error));
            }
        }
    }

    let output = match child.wait_with_output() {
        Ok(output) => output,
        Err(error) => return ProbeResult::down(format!("ping: {}", error)),
    };
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);

    if output.status.success() {
        ProbeResult::up(parse_ping_latency(&stdout))
    } else {
        ProbeResult::down(classify_ping_failure(
            &stdout,
            &stderr,
            output.status.code(),
        ))
    }
}

fn classify_spawn_error(error: &std::io::Error) -> String {
    match error.kind() {
        ErrorKind::NotFound => "ping not found (install iputils-ping)".into(),
        ErrorKind::PermissionDenied => "ping: permission denied".into(),
        _ => format!("ping: {}", error),
    }
}

/// Extracts RTT from iputils ping output: `time=8.44 ms` or `time<1 ms`.
fn parse_ping_latency(output: &str) -> Option<Duration> {
    let index = output.find("time=").or_else(|| output.find("time<"))?;
    let rest = &output[index + 5..];
    let number: String = rest
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.')
        .collect();
    let millis: f64 = number.parse().ok()?;
    if !millis.is_finite() || millis < 0.0 {
        return None;
    }
    Duration::try_from_secs_f64(millis / 1000.0).ok()
}

fn classify_ping_failure(stdout: &str, stderr: &str, code: Option<i32>) -> String {
    let combined = format!("{}\n{}", stdout, stderr);
    let lower = combined.to_lowercase();

    if lower.contains("name or service not known")
        || lower.contains("temporary failure in name resolution")
        || lower.contains("unknown host")
        || lower.contains("cannot resolve")
        || lower.contains("no address associated")
    {
        return "dns: could not resolve host name".into();
    }
    if lower.contains("destination host unreachable") {
        return "host unreachable".into();
    }
    if lower.contains("network is unreachable") {
        return "network unreachable".into();
    }
    if lower.contains("packet loss") || code == Some(1) {
        return "timeout".into();
    }
    if let Some(line) = combined.lines().map(str::trim).find(|line| !line.is_empty()) {
        if line.starts_with("ping: ") {
            return line.to_string();
        }
        return format!("ping: {}", line);
    }
    match code {
        Some(code) => format!("ping: exit code {}", code),
        None => "ping: terminated by signal".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn parses_ping_latency_ipv4() {
        let output = "PING 1.1.1.1 (1.1.1.1) 56(84) bytes of data.\n\
                      64 bytes from 1.1.1.1: icmp_seq=1 ttl=57 time=8.44 ms\n\
                      \n--- 1.1.1.1 ping statistics ---\n\
                      1 packets transmitted, 1 received, 0% packet loss, time 0ms\n\
                      rtt min/avg/max/mdev = 8.440/8.440/8.440/0.000 ms\n";
        let latency = parse_ping_latency(output).unwrap();
        assert_eq!(latency, Duration::from_secs_f64(8.44 / 1000.0));
    }

    #[test]
    fn parses_ping_latency_ipv6_and_fractional() {
        let output = "64 bytes from ::1: icmp_seq=1 ttl=64 time=0.031 ms\n";
        assert_eq!(
            parse_ping_latency(output).unwrap(),
            Duration::from_secs_f64(0.031 / 1000.0)
        );

        let output = "64 bytes from 127.0.0.1: icmp_seq=1 ttl=64 time<1 ms\n";
        assert_eq!(parse_ping_latency(output).unwrap(), Duration::from_millis(1));
    }

    #[test]
    fn returns_none_without_time() {
        assert_eq!(parse_ping_latency("100% packet loss"), None);
        assert_eq!(parse_ping_latency("time=abc ms"), None);
    }

    #[test]
    fn classifies_ping_failures() {
        assert_eq!(
            classify_ping_failure(
                "",
                "ping: nonexistent.invalid: Name or service not known\n",
                Some(2)
            ),
            "dns: could not resolve host name"
        );
        assert_eq!(
            classify_ping_failure(
                "From 192.168.1.1 icmp_seq=1 Destination Host Unreachable\n",
                "",
                Some(1)
            ),
            "host unreachable"
        );
        assert_eq!(
            classify_ping_failure(
                "ping: connect: Network is unreachable\n",
                "",
                Some(2)
            ),
            "network unreachable"
        );
        assert_eq!(
            classify_ping_failure(
                "1 packets transmitted, 0 received, 100% packet loss, time 0ms\n",
                "",
                Some(1)
            ),
            "timeout"
        );
        assert_eq!(
            classify_ping_failure("", "ping: socket: Operation not permitted\n", Some(2)),
            "ping: socket: Operation not permitted"
        );
    }

    #[test]
    fn tcp_connect_success() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let handle = std::thread::spawn(move || {
            let _ = listener.accept();
        });

        let result = check("127.0.0.1", Some(port), Duration::from_millis(500));
        assert!(result.ok, "expected success, got: {:?}", result.error);
        assert!(result.latency.is_some());
        assert!(result.error.is_none());
        handle.join().unwrap();
    }

    #[test]
    fn connect_any_uses_reachable_address() {
        let open = TcpListener::bind("127.0.0.1:0").unwrap();
        let open_addr = open.local_addr().unwrap();
        let handle = std::thread::spawn(move || {
            let _ = open.accept();
        });

        let closed = TcpListener::bind("127.0.0.1:0").unwrap();
        let closed_addr = closed.local_addr().unwrap();
        drop(closed);

        let result = connect_any(
            vec![closed_addr, open_addr],
            Instant::now() + Duration::from_millis(500),
        );
        assert!(result.ok, "expected success, got: {:?}", result.error);
        assert!(result.latency.is_some());
        handle.join().unwrap();
    }

    #[test]
    fn tcp_connection_refused() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);

        let result = check("127.0.0.1", Some(port), Duration::from_millis(500));
        assert!(!result.ok);
        assert_eq!(result.error.as_deref(), Some("connection refused"));
    }

    #[test]
    #[ignore = "requires system ping and ICMP permission"]
    fn ping_localhost_works() {
        let result = check("127.0.0.1", None, Duration::from_secs(2));
        assert!(result.ok, "expected success, got: {:?}", result.error);
        assert!(result.latency.is_some());
    }
}
