use std::collections::HashSet;
use std::fs;
use std::path::Path;
use std::time::Duration;

use serde::Deserialize;

pub const DEFAULT_INTERVAL: Duration = Duration::from_secs(5);
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(2);
pub const DEFAULT_HISTORY: usize = 60;
pub const DEFAULT_CONFIG_PATH: &str = "/etc/netwatch/config.toml";

const MAX_DURATION_MS: f64 = 24.0 * 60.0 * 60.0 * 1000.0;

#[derive(Debug, Clone)]
pub struct Config {
    pub settings: Settings,
    pub targets: Vec<Target>,
}

#[derive(Debug, Clone)]
pub struct Settings {
    pub interval: Duration,
    pub timeout: Duration,
    pub history: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub name: String,
    pub host: String,
    pub port: Option<u16>,
}

impl Target {
    /// Тип проверки для отображения в интерфейсе.
    pub fn check_kind(&self) -> &'static str {
        if self.port.is_some() { "TCP" } else { "ICMP" }
    }

    /// Адрес цели в виде, удобном для отображения (IPv6 в скобках).
    pub fn address(&self) -> String {
        match self.port {
            None => self.host.clone(),
            Some(port) => {
                if self.host.contains(':') && !self.host.starts_with('[') {
                    format!("[{}]:{}", self.host, port)
                } else {
                    format!("{}:{}", self.host, port)
                }
            }
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawConfig {
    #[serde(default)]
    settings: RawSettings,
    #[serde(default)]
    targets: Vec<RawTarget>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawSettings {
    interval: Option<String>,
    timeout: Option<String>,
    history: Option<usize>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawTarget {
    name: String,
    host: String,
    port: Option<u16>,
}

impl Config {
    pub fn load(path: &Path) -> Result<Self, String> {
        let text = fs::read_to_string(path).map_err(|e| {
            format!("не удалось прочитать конфиг {}: {}", path.display(), e)
        })?;
        Self::from_toml(&text)
            .map_err(|e| format!("ошибка в конфиге {}: {}", path.display(), e))
    }

    pub fn from_toml(text: &str) -> Result<Self, String> {
        let raw: RawConfig = toml::from_str(text).map_err(|e| e.to_string())?;
        Self::validate(raw)
    }

    fn validate(raw: RawConfig) -> Result<Self, String> {
        let interval = match raw.settings.interval {
            Some(ref value) => parse_duration(value)
                .map_err(|e| format!("settings.interval: {}", e))?,
            None => DEFAULT_INTERVAL,
        };
        let timeout = match raw.settings.timeout {
            Some(ref value) => parse_duration(value)
                .map_err(|e| format!("settings.timeout: {}", e))?,
            None => DEFAULT_TIMEOUT,
        };
        let history = raw.settings.history.unwrap_or(DEFAULT_HISTORY);
        if history == 0 {
            return Err("settings.history: должно быть не меньше 1".into());
        }

        if raw.targets.is_empty() {
            return Err("не задано ни одной цели (добавьте [[targets]])".into());
        }

        let mut names = HashSet::new();
        let mut targets = Vec::with_capacity(raw.targets.len());
        for (index, raw_target) in raw.targets.into_iter().enumerate() {
            let pos = format!("targets[{}]", index + 1);
            let name = raw_target.name.trim().to_string();
            let host = raw_target.host.trim().to_string();

            if name.is_empty() {
                return Err(format!("{}: пустое имя (name)", pos));
            }
            if !names.insert(name.clone()) {
                return Err(format!("{}: имя «{}» уже используется", pos, name));
            }
            if host.is_empty() {
                return Err(format!("{} ({}): пустой host", pos, name));
            }
            if host.chars().any(|c| c.is_whitespace() || c.is_control()) {
                return Err(format!(
                    "{} ({}): host не должен содержать пробелы или управляющие символы",
                    pos, name
                ));
            }
            if host.starts_with('-') {
                return Err(format!(
                    "{} ({}): host не может начинаться с «-»",
                    pos, name
                ));
            }
            if host.contains("://") || host.contains('/') {
                return Err(format!(
                    "{} ({}): укажите в host только имя или IP без схемы и пути",
                    pos, name
                ));
            }
            if host.contains('[') || host.contains(']') {
                return Err(format!(
                    "{} ({}): укажите IPv6-адрес без квадратных скобок",
                    pos, name
                ));
            }
            if raw_target.port == Some(0) {
                return Err(format!(
                    "{} ({}): port должен быть в диапазоне 1..65535",
                    pos, name
                ));
            }

            targets.push(Target {
                name,
                host,
                port: raw_target.port,
            });
        }

        Ok(Config {
            settings: Settings {
                interval,
                timeout,
                history,
            },
            targets,
        })
    }
}

/// Разбирает длительность вида `500ms`, `2s`, `1.5s`, `1m`.
pub fn parse_duration(input: &str) -> Result<Duration, String> {
    let text = input.trim();
    if text.is_empty() {
        return Err("пустая длительность".into());
    }
    let hint = "примеры: 500ms, 2s, 1.5s, 1m";

    let Some(split_at) = text.find(|c: char| !(c.is_ascii_digit() || c == '.')) else {
        return Err(format!("не удалось разобрать длительность «{}» ({})", text, hint));
    };
    let (number, unit) = text.split_at(split_at);
    if number.is_empty() {
        return Err(format!("не удалось разобрать длительность «{}» ({})", text, hint));
    }
    let value: f64 = number
        .parse()
        .map_err(|_| format!("не удалось разобрать длительность «{}» ({})", text, hint))?;
    if !value.is_finite() || value <= 0.0 {
        return Err("длительность должна быть больше нуля".into());
    }

    let millis = match unit {
        "ms" => value,
        "s" => value * 1000.0,
        "m" => value * 60_000.0,
        _ => {
            return Err(format!(
                "неизвестная единица «{}» в «{}» (используйте ms, s или m)",
                unit, text
            ));
        }
    };

    if millis < 1.0 {
        return Err("минимальная длительность — 1ms".into());
    }
    if millis > MAX_DURATION_MS {
        return Err("максимальная длительность — 24h".into());
    }

    Duration::try_from_secs_f64(millis / 1000.0)
        .map_err(|_| format!("некорректная длительность «{}»", text))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"
[settings]
interval = "500ms"
timeout = "1.5s"
history = 10

[[targets]]
name = " Шлюз "
host = " 192.168.1.1 "

[[targets]]
name = "Веб"
host = "example.com"
port = 443
"#;

    #[test]
    fn parses_sample_config() {
        let config = Config::from_toml(SAMPLE).unwrap();
        assert_eq!(config.settings.interval, Duration::from_millis(500));
        assert_eq!(config.settings.timeout, Duration::from_millis(1500));
        assert_eq!(config.settings.history, 10);
        assert_eq!(config.targets.len(), 2);
        assert_eq!(config.targets[0].name, "Шлюз");
        assert_eq!(config.targets[0].host, "192.168.1.1");
        assert_eq!(config.targets[0].port, None);
        assert_eq!(config.targets[0].check_kind(), "ICMP");
        assert_eq!(config.targets[1].address(), "example.com:443");
        assert_eq!(config.targets[1].check_kind(), "TCP");
    }

    #[test]
    fn uses_defaults() {
        let config = Config::from_toml("[[targets]]\nname = \"a\"\nhost = \"127.0.0.1\"\n").unwrap();
        assert_eq!(config.settings.interval, DEFAULT_INTERVAL);
        assert_eq!(config.settings.timeout, DEFAULT_TIMEOUT);
        assert_eq!(config.settings.history, DEFAULT_HISTORY);
    }

    #[test]
    fn rejects_unknown_fields() {
        let err = Config::from_toml(
            "[[targets]]\nname = \"a\"\nhost = \"127.0.0.1\"\nportt = 80\n",
        )
        .unwrap_err();
        assert!(err.contains("portt"), "неожиданная ошибка: {err}");

        let err = Config::from_toml(
            "foo = 1\n[[targets]]\nname = \"a\"\nhost = \"127.0.0.1\"\n",
        )
        .unwrap_err();
        assert!(err.contains("foo"), "неожиданная ошибка: {err}");
    }

    #[test]
    fn rejects_empty_targets() {
        let err = Config::from_toml("[settings]\ninterval = \"1s\"\n").unwrap_err();
        assert!(err.contains("ни одной цели"), "неожиданная ошибка: {err}");
    }

    #[test]
    fn rejects_duplicate_names() {
        let err = Config::from_toml(
            "[[targets]]\nname = \"a\"\nhost = \"127.0.0.1\"\n[[targets]]\nname = \"a\"\nhost = \"127.0.0.2\"\n",
        )
        .unwrap_err();
        assert!(err.contains("уже используется"), "неожиданная ошибка: {err}");
    }

    #[test]
    fn rejects_zero_port() {
        let err = Config::from_toml(
            "[[targets]]\nname = \"a\"\nhost = \"127.0.0.1\"\nport = 0\n",
        )
        .unwrap_err();
        assert!(err.contains("port"), "неожиданная ошибка: {err}");
    }

    #[test]
    fn rejects_bad_host() {
        for host in ["-bad", "http://example.com", "a b", "[::1]"] {
            let text = format!("[[targets]]\nname = \"a\"\nhost = \"{}\"\n", host);
            assert!(Config::from_toml(&text).is_err(), "host {host:?} должен быть отклонён");
        }
    }

    #[test]
    fn rejects_bad_durations() {
        for value in ["", "abc", "0s", "-1s", "5h", "0.1ms", "2", "1.2.3s"] {
            assert!(parse_duration(value).is_err(), "{value:?} должен быть отклонён");
        }
        let err = Config::from_toml(
            "settings = { interval = \"0s\" }\n[[targets]]\nname = \"a\"\nhost = \"127.0.0.1\"\n",
        )
        .unwrap_err();
        assert!(err.contains("settings.interval"), "неожиданная ошибка: {err}");
    }

    #[test]
    fn parses_duration_units() {
        assert_eq!(parse_duration("250ms").unwrap(), Duration::from_millis(250));
        assert_eq!(parse_duration("2s").unwrap(), Duration::from_secs(2));
        assert_eq!(parse_duration("1.5s").unwrap(), Duration::from_millis(1500));
        assert_eq!(parse_duration("1m").unwrap(), Duration::from_secs(60));
        assert_eq!(parse_duration(" 3s ").unwrap(), Duration::from_secs(3));
    }

    #[test]
    fn formats_ipv6_address() {
        let target = Target {
            name: "v6".into(),
            host: "::1".into(),
            port: Some(443),
        };
        assert_eq!(target.address(), "[::1]:443");
        let target = Target {
            name: "v6".into(),
            host: "::1".into(),
            port: None,
        };
        assert_eq!(target.address(), "::1");
    }

    #[test]
    fn rejects_zero_history() {
        let err = Config::from_toml(
            "[settings]\nhistory = 0\n[[targets]]\nname = \"a\"\nhost = \"127.0.0.1\"\n",
        )
        .unwrap_err();
        assert!(err.contains("history"), "неожиданная ошибка: {err}");
    }
}
