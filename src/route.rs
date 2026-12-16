use std::io::ErrorKind;
use std::net::{IpAddr, ToSocketAddrs};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

pub const ROUTE_MAX_HOPS: u32 = 20;
pub const ROUTE_CACHE_TTL: Duration = Duration::from_secs(60);
const ROUTE_TIMEOUT: Duration = Duration::from_secs(25);
const DNS_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteHop {
    pub ttl: u8,
    /// IP перехода; `None` — нет ответа на этом TTL.
    pub ip: Option<String>,
    pub rtt: Option<Duration>,
    /// Например, `!H` у traceroute.
    pub note: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteResult {
    pub destination: Option<String>,
    pub hops: Vec<RouteHop>,
    pub tool: Option<String>,
    pub error: Option<String>,
}

impl RouteResult {
    fn error(message: impl Into<String>) -> Self {
        Self {
            destination: None,
            hops: Vec::new(),
            tool: None,
            error: Some(message.into()),
        }
    }
}

/// Строит маршрут до цели. Сначала пробует `traceroute` (у него есть
/// таймаут на хоп и он работает поверх туннелей вроде tun0), затем
/// `tracepath`. Выполняется в фоне: может занять несколько секунд.
pub fn lookup(host: &str, port: Option<u16>) -> RouteResult {
    let dest_ip = match resolve_target(host, port.unwrap_or(0), DNS_TIMEOUT) {
        Ok(ip) => ip,
        Err(error) => {
            return RouteResult::error(format!("не удалось определить IP цели: {}", error));
        }
    };
    let destination = dest_ip.to_string();
    let family = if dest_ip.is_ipv6() { "-6" } else { "-4" };
    let deadline = Instant::now() + ROUTE_TIMEOUT;
    let mut last_error = None;

    for tool in ["traceroute", "tracepath"] {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining < Duration::from_millis(500) {
            last_error = Some(format!(
                "не удалось построить маршрут за {} с",
                ROUTE_TIMEOUT.as_secs()
            ));
            break;
        }

        let mut args = vec![
            family.to_string(),
            "-n".to_string(),
            "-m".to_string(),
            ROUTE_MAX_HOPS.to_string(),
        ];
        if tool == "traceroute" {
            args.extend([
                "-q".to_string(),
                "1".to_string(),
                "-w".to_string(),
                "1".to_string(),
            ]);
        }
        args.push(destination.clone());

        match run_command(tool, &args, remaining) {
            Err(RunError::NotFound) => {
                last_error = Some(format!("{} не найден", tool));
            }
            Err(RunError::Failed(message)) => {
                last_error = Some(message);
            }
            Ok(output) => {
                let hops = match tool {
                    "traceroute" => parse_traceroute(&output.stdout),
                    _ => parse_tracepath(&output.stdout),
                };
                if !hops.is_empty() {
                    let error = output.timed_out.then(|| {
                        format!(
                            "построение маршрута прервано по таймауту ({} с); вывод может быть неполным",
                            ROUTE_TIMEOUT.as_secs()
                        )
                    });
                    return RouteResult {
                        destination: Some(destination),
                        hops,
                        tool: Some(tool.to_string()),
                        error,
                    };
                }
                if output.timed_out {
                    last_error = Some(format!(
                        "{}: превышено время ожидания ({} с)",
                        tool,
                        remaining.as_secs().max(1)
                    ));
                } else {
                    last_error = Some(describe_failure(tool, &output));
                }
            }
        }
    }

    RouteResult {
        destination: Some(destination),
        hops: Vec::new(),
        tool: None,
        error: last_error.or_else(|| {
            Some("маршрут не построен: установите traceroute или iputils-tracepath".into())
        }),
    }
}

fn resolve_target(host: &str, port: u16, timeout: Duration) -> Result<IpAddr, String> {
    if let Ok(ip) = host.parse::<IpAddr>() {
        return Ok(ip);
    }

    let host_owned = host.to_string();
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let result = (host_owned.as_str(), port)
            .to_socket_addrs()
            .map(|iter| iter.map(|addr| addr.ip()).collect::<Vec<_>>())
            .map_err(|error| {
                let text = error.to_string();
                let text = text
                    .strip_prefix("failed to lookup address information: ")
                    .unwrap_or(&text);
                text.to_string()
            });
        let _ = tx.send(result);
    });

    let addrs = match rx.recv_timeout(timeout) {
        Ok(Ok(addrs)) => addrs,
        Ok(Err(message)) => return Err(message),
        Err(_) => return Err("таймаут DNS".into()),
    };

    // Как и traceroute по умолчанию, предпочитаем IPv4, если он есть.
    if let Some(ip) = addrs.iter().copied().find(IpAddr::is_ipv4) {
        return Ok(ip);
    }
    addrs.into_iter().next().ok_or_else(|| "нет адресов".into())
}

enum RunError {
    NotFound,
    Failed(String),
}

struct CommandOutput {
    stdout: String,
    stderr: String,
    status: std::process::ExitStatus,
    timed_out: bool,
}

fn run_command(program: &str, args: &[String], timeout: Duration) -> Result<CommandOutput, RunError> {
    let mut child = match Command::new(program)
        .args(args)
        .env("LC_ALL", "C")
        .env("LANG", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(child) => child,
        Err(error) if error.kind() == ErrorKind::NotFound => return Err(RunError::NotFound),
        Err(error) => {
            return Err(RunError::Failed(format!(
                "{}: не удалось запустить: {}",
                program, error
            )));
        }
    };

    let deadline = Instant::now() + timeout;
    let mut timed_out = false;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) => {
                let now = Instant::now();
                if now >= deadline {
                    timed_out = true;
                    let _ = child.kill();
                    let _ = child.wait();
                    break;
                }
                let remaining = deadline.saturating_duration_since(now);
                thread::sleep(Duration::from_millis(50).min(remaining));
            }
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(RunError::Failed(format!("{}: {}", program, error)));
            }
        }
    }

    let output = child.wait_with_output().map_err(|error| {
        RunError::Failed(format!(
            "{}: не удалось прочитать вывод: {}",
            program, error
        ))
    })?;

    Ok(CommandOutput {
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        status: output.status,
        timed_out,
    })
}

fn describe_failure(tool: &str, output: &CommandOutput) -> String {
    let detail = first_nonempty_line(&output.stderr)
        .or_else(|| first_nonempty_line(&output.stdout));
    match (output.status.code(), detail) {
        (Some(code), Some(line)) => format!("{}: {} (код {})", tool, line, code),
        (Some(code), None) => format!("{} завершился с кодом {}", tool, code),
        (None, Some(line)) => format!("{}: {}", tool, line),
        (None, None) => format!("{} аварийно завершился", tool),
    }
}

fn first_nonempty_line(text: &str) -> Option<&str> {
    text.lines().map(str::trim).find(|line| !line.is_empty())
}

fn parse_ms_token(token: &str) -> Option<f64> {
    let number = token.strip_suffix("ms")?;
    let value: f64 = number.parse().ok()?;
    (value.is_finite() && value >= 0.0).then_some(value)
}

fn duration_from_ms(ms: f64) -> Option<Duration> {
    (ms.is_finite() && ms >= 0.0)
        .then(|| Duration::try_from_secs_f64(ms / 1000.0).ok())
        .flatten()
}

/// Разбирает вывод `traceroute -n -q 1`.
pub fn parse_traceroute(output: &str) -> Vec<RouteHop> {
    let mut hops = Vec::new();
    for line in output.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with("traceroute") {
            continue;
        }
        let mut tokens = line.split_whitespace();
        let Some(ttl_token) = tokens.next() else {
            continue;
        };
        let Ok(ttl) = ttl_token.parse::<u8>() else {
            continue;
        };
        let rest: Vec<&str> = tokens.collect();
        let mut ip = None;
        let mut rtt = None;
        let mut note = None;
        let mut index = 0;

        while index < rest.len() {
            let token = rest[index];
            if ip.is_none() && token.parse::<IpAddr>().is_ok() {
                ip = Some(token.to_string());
            } else if let Some(ms) = parse_ms_token(token) {
                if rtt.is_none() {
                    rtt = duration_from_ms(ms);
                }
            } else if index + 1 < rest.len() && rest[index + 1] == "ms" {
                if let Ok(ms) = token.parse::<f64>() {
                    if rtt.is_none() {
                        rtt = duration_from_ms(ms);
                    }
                    index += 1;
                }
            } else if token.starts_with('!') {
                note = Some(token.to_string());
            } else if ip.is_none() && token.starts_with('(') && token.ends_with(')') {
                let inner = token.trim_matches(|c| c == '(' || c == ')');
                if inner.parse::<IpAddr>().is_ok() {
                    ip = Some(inner.to_string());
                }
            }
            index += 1;
        }

        hops.push(RouteHop {
            ttl,
            ip,
            rtt,
            note,
        });
    }
    hops
}

/// Разбирает вывод `tracepath -n`. tracepath может печатать один TTL
/// несколько раз (например, при обнаружении PMTU) — оставляем последний
/// ответ для этого TTL.
pub fn parse_tracepath(output: &str) -> Vec<RouteHop> {
    let mut hops: Vec<RouteHop> = Vec::new();
    for line in output.lines() {
        let Some((ttl, rest)) = split_tracepath_hop(line.trim()) else {
            continue;
        };
        let hop = parse_tracepath_hop(ttl, rest);
        if let Some(last) = hops.last_mut() {
            if last.ttl == ttl {
                if hop.ip.is_some() || last.ip.is_none() {
                    *last = hop;
                }
                continue;
            }
        }
        hops.push(hop);
    }
    hops
}

fn split_tracepath_hop(line: &str) -> Option<(u8, &str)> {
    let digits = line.chars().take_while(|c| c.is_ascii_digit()).count();
    if digits == 0 {
        return None;
    }
    let ttl: u8 = line[..digits].parse().ok()?;
    let rest = line[digits..].strip_prefix(':')?.trim();
    Some((ttl, rest))
}

fn parse_tracepath_hop(ttl: u8, rest: &str) -> RouteHop {
    let lower = rest.to_lowercase();
    if rest.is_empty() || lower.starts_with("no reply") {
        return RouteHop {
            ttl,
            ip: None,
            rtt: None,
            note: None,
        };
    }

    let tokens: Vec<&str> = rest.split_whitespace().collect();
    let mut ip = None;
    let mut rtt = None;
    for (index, token) in tokens.iter().enumerate() {
        let token = *token;
        if ip.is_none() && token.parse::<IpAddr>().is_ok() {
            ip = Some(token.to_string());
        }
        if rtt.is_none() {
            if let Some(ms) = parse_ms_token(token) {
                rtt = duration_from_ms(ms);
            } else if token == "ms" && index > 0 {
                if let Ok(ms) = tokens[index - 1].parse::<f64>() {
                    rtt = duration_from_ms(ms);
                }
            }
        }
    }

    RouteHop {
        ttl,
        ip,
        rtt,
        note: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_traceroute_output() {
        let output = "traceroute to example.com (104.20.23.154), 20 hops max, 60 byte packets\n\
 1  192.168.1.1  0.353 ms\n\
 2  93.85.208.1  23.451 ms\n\
 3  *\n\
 4  10.0.0.1  1.200 ms !H\n\
 5  2001:db8::1  2.5 ms\n";
        let hops = parse_traceroute(output);
        assert_eq!(hops.len(), 5);
        assert_eq!(hops[0].ttl, 1);
        assert_eq!(hops[0].ip.as_deref(), Some("192.168.1.1"));
        assert_eq!(hops[0].rtt, duration_from_ms(0.353));
        assert_eq!(hops[2].ip, None);
        assert_eq!(hops[2].rtt, None);
        assert_eq!(hops[3].note.as_deref(), Some("!H"));
        assert_eq!(hops[4].ip.as_deref(), Some("2001:db8::1"));
        assert_eq!(hops[4].rtt, duration_from_ms(2.5));
    }

    #[test]
    fn parses_tracepath_output_and_deduplicates_ttl() {
        let output = " 1?: [LOCALHOST]                      pmtu 1500\n\
 1:  192.168.1.1                                           0.514ms\n\
 1:  192.168.1.1                                           0.456ms\n\
 2:  192.168.1.1                                           0.478ms pmtu 1492\n\
 2:  93.85.208.1                                          26.219ms\n\
 3:  93.84.80.226                                         24.715ms asymm  4\n\
 4:  no reply\n\
 5:  2001:db8::1                                           1.250ms reached\n\
     Too many hops: pmtu 1492\n\
     Resume: pmtu 1492\n";
        let hops = parse_tracepath(output);
        assert_eq!(hops.len(), 5);
        assert_eq!(hops[0].ttl, 1);
        assert_eq!(hops[0].ip.as_deref(), Some("192.168.1.1"));
        assert_eq!(hops[0].rtt, duration_from_ms(0.456));
        assert_eq!(hops[1].ttl, 2);
        assert_eq!(hops[1].ip.as_deref(), Some("93.85.208.1"));
        assert_eq!(hops[1].rtt, duration_from_ms(26.219));
        assert_eq!(hops[2].note, None);
        assert_eq!(hops[3].ip, None);
        assert_eq!(hops[3].rtt, None);
        assert_eq!(hops[4].ip.as_deref(), Some("2001:db8::1"));
        assert_eq!(hops[4].rtt, duration_from_ms(1.25));
    }

    #[test]
    fn tracepath_empty_reply_does_not_erase_previous_reply_for_same_ttl() {
        let output = " 1:  192.168.1.1  0.500ms\n 1:  no reply\n";
        let hops = parse_tracepath(output);
        assert_eq!(hops.len(), 1);
        assert_eq!(hops[0].ip.as_deref(), Some("192.168.1.1"));
    }

    #[test]
    fn ignores_garbage_lines() {
        assert!(parse_traceroute("traceroute: unknown host\n").is_empty());
        assert!(parse_tracepath("tracepath: socket: Operation not permitted\n").is_empty());
    }

    #[test]
    #[ignore = "требует traceroute или tracepath"]
    fn lookup_localhost_works() {
        let result = lookup("127.0.0.1", None);
        assert!(result.error.is_none(), "ошибка: {:?}", result.error);
        assert_eq!(result.destination.as_deref(), Some("127.0.0.1"));
        assert!(!result.hops.is_empty());
        assert_eq!(
            result.hops.last().and_then(|hop| hop.ip.as_deref()),
            Some("127.0.0.1")
        );
    }
}
