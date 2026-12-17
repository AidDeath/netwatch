use std::collections::HashSet;
use std::ffi::OsStr;
use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};

pub const DEFAULT_INTERVAL: Duration = Duration::from_secs(5);
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(2);
pub const DEFAULT_HISTORY: usize = 60;
/// Legacy system path: used only for one-time migration of an existing
/// config into the user home directory.
const LEGACY_CONFIG_PATH: &str = "/etc/netwatch/config.toml";

/// Default user config path: `$XDG_CONFIG_HOME/netwatch/config.toml` when the
/// variable is set and absolute, otherwise `$HOME/.config/netwatch/config.toml`.
pub fn default_config_path() -> Result<PathBuf, String> {
    let xdg = std::env::var_os("XDG_CONFIG_HOME");
    let home = std::env::var_os("HOME");
    default_config_path_from(xdg.as_deref(), home.as_deref())
}

fn default_config_path_from(xdg: Option<&OsStr>, home: Option<&OsStr>) -> Result<PathBuf, String> {
    if let Some(xdg) = xdg {
        let path = Path::new(xdg);
        if !xdg.is_empty() && path.is_absolute() {
            return Ok(path.join("netwatch").join("config.toml"));
        }
    }
    if let Some(home) = home {
        if !home.is_empty() {
            return Ok(Path::new(home)
                .join(".config")
                .join("netwatch")
                .join("config.toml"));
        }
    }
    Err("could not determine the user config directory \
         (HOME and XDG_CONFIG_HOME are not set); specify a path with --config"
        .into())
}

/// Returns the config path: explicit `--config` or the user default.
pub fn resolve_config_path(explicit: Option<PathBuf>) -> Result<PathBuf, String> {
    match explicit {
        Some(path) => Ok(path),
        None => default_config_path(),
    }
}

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
    /// Check type for display in the interface.
    pub fn check_kind(&self) -> &'static str {
        if self.port.is_some() { "TCP" } else { "ICMP" }
    }

    /// Target address for display (IPv6 in brackets).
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
    /// Loads the default user config. If it does not exist yet, copies a valid
    /// legacy `/etc/netwatch/config.toml` when present; otherwise creates an
    /// empty file (0 bytes).
    pub fn load_or_create_default(path: &Path) -> Result<Self, String> {
        Self::load_or_create_with_legacy(path, Path::new(LEGACY_CONFIG_PATH))
    }

    fn load_or_create_with_legacy(path: &Path, legacy: &Path) -> Result<Self, String> {
        if !path.exists() {
            Self::migrate_legacy_if_valid(path, legacy)?;
        }
        Self::load_or_create(path)
    }

    fn migrate_legacy_if_valid(path: &Path, legacy: &Path) -> Result<(), String> {
        let Ok(text) = fs::read_to_string(legacy) else {
            return Ok(());
        };
        if text.trim().is_empty() || Self::from_toml(&text).is_err() {
            return Ok(());
        }

        Self::ensure_parent_dir(path)?;
        match OpenOptions::new().write(true).create_new(true).open(path) {
            Ok(mut file) => {
                file.write_all(text.as_bytes())
                    .and_then(|_| file.flush())
                    .map_err(|e| {
                        format!("failed to write config {}: {}", path.display(), e)
                    })?;
                Ok(())
            }
            // The user config already exists; leave it untouched.
            Err(error) if error.kind() == ErrorKind::AlreadyExists => Ok(()),
            Err(error) => Err(format!(
                "failed to create config {}: {}",
                path.display(),
                error
            )),
        }
    }

    /// Loads the config; if the file does not exist, creates an empty file
    /// (0 bytes) and starts with default settings and an empty target list.
    pub fn load_or_create(path: &Path) -> Result<Self, String> {
        if !path.exists() {
            Self::create_empty_file(path)?;
        }
        Self::load(path)
    }

    fn ensure_parent_dir(path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() && !parent.exists() {
                fs::create_dir_all(parent).map_err(|e| {
                    format!("failed to create directory {}: {}", parent.display(), e)
                })?;
            }
        }
        Ok(())
    }

    fn create_empty_file(path: &Path) -> Result<(), String> {
        Self::ensure_parent_dir(path)?;

        match OpenOptions::new().write(true).create_new(true).open(path) {
            Ok(_) => Ok(()),
            // The file was created concurrently; this is not an error.
            Err(error) if error.kind() == ErrorKind::AlreadyExists => Ok(()),
            Err(error) => Err(format!(
                "failed to create config {}: {}",
                path.display(),
                error
            )),
        }
    }

    pub fn load(path: &Path) -> Result<Self, String> {
        let text = fs::read_to_string(path).map_err(|e| {
            format!("failed to read config {}: {}", path.display(), e)
        })?;
        Self::from_toml(&text)
            .map_err(|e| format!("config error in {}: {}", path.display(), e))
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
            return Err("settings.history: must be at least 1".into());
        }

        let mut names = HashSet::new();
        let mut targets = Vec::with_capacity(raw.targets.len());
        for (index, raw_target) in raw.targets.into_iter().enumerate() {
            let pos = format!("targets[{}]", index + 1);
            let target = validate_target(&raw_target.name, &raw_target.host, raw_target.port)
                .map_err(|e| format!("{}: {}", pos, e))?;
            if !names.insert(target.name.clone()) {
                return Err(format!(
                    "{}: target name \"{}\" is already used",
                    pos, target.name
                ));
            }
            targets.push(target);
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

/// Validates and normalizes new target fields (trims surrounding whitespace).
pub fn validate_target(name: &str, host: &str, port: Option<u16>) -> Result<Target, String> {
    let name = name.trim();
    let host = host.trim();

    if name.is_empty() {
        return Err("target name is empty (name)".into());
    }
    if host.is_empty() {
        return Err(format!("target \"{}\": host is empty", name));
    }
    if host.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(format!(
            "target \"{}\": host must not contain spaces or control characters",
            name
        ));
    }
    if host.starts_with('-') {
        return Err(format!("target \"{}\": host must not start with '-'", name));
    }
    if host.contains("://") || host.contains('/') {
        return Err(format!(
            "target \"{}\": host must be a name or IP without scheme or path",
            name
        ));
    }
    if host.contains('[') || host.contains(']') {
        return Err(format!(
            "target \"{}\": specify an IPv6 address without square brackets",
            name
        ));
    }
    if port == Some(0) {
        return Err(format!(
            "target \"{}\": port must be in range 1..65535",
            name
        ));
    }

    Ok(Target {
        name: name.to_string(),
        host: host.to_string(),
        port,
    })
}

#[derive(Serialize)]
struct TargetFields<'a> {
    name: &'a str,
    host: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    port: Option<u16>,
}

/// Appends a new target to the end of the config file while preserving the
/// existing text and comments. Validates the resulting file before writing.
pub fn append_target_to_file(path: &Path, target: &Target) -> Result<(), String> {
    let existing = fs::read_to_string(path)
        .map_err(|e| format!("failed to read {}: {}", path.display(), e))?;

    let fields = toml::to_string(&TargetFields {
        name: &target.name,
        host: &target.host,
        port: target.port,
    })
    .map_err(|e| format!("failed to serialize target: {}", e))?;

    let separator = if existing.is_empty() {
        ""
    } else if existing.ends_with('\n') {
        "\n"
    } else {
        "\n\n"
    };
    let block = format!("{}[[targets]]\n{}", separator, fields);
    let combined = format!("{}{}", existing, block);

    Config::from_toml(&combined)
        .map_err(|e| format!("new config failed validation: {}", e))?;

    let mut file = OpenOptions::new()
        .append(true)
        .open(path)
        .map_err(|e| format!("no write access to {}: {}", path.display(), e))?;
    file.write_all(block.as_bytes())
        .and_then(|_| file.flush())
        .map_err(|e| format!("failed to write {}: {}", path.display(), e))?;
    Ok(())
}

/// Parses a duration such as `500ms`, `2s`, `1.5s`, `1m`.
pub fn parse_duration(input: &str) -> Result<Duration, String> {
    let text = input.trim();
    if text.is_empty() {
        return Err("empty duration".into());
    }
    let hint = "examples: 500ms, 2s, 1.5s, 1m";

    let Some(split_at) = text.find(|c: char| !(c.is_ascii_digit() || c == '.')) else {
        return Err(format!("failed to parse duration \"{}\" ({})", text, hint));
    };
    let (number, unit) = text.split_at(split_at);
    if number.is_empty() {
        return Err(format!("failed to parse duration \"{}\" ({})", text, hint));
    }
    let value: f64 = number
        .parse()
        .map_err(|_| format!("failed to parse duration \"{}\" ({})", text, hint))?;
    if !value.is_finite() || value <= 0.0 {
        return Err("duration must be greater than zero".into());
    }

    let millis = match unit {
        "ms" => value,
        "s" => value * 1000.0,
        "m" => value * 60_000.0,
        _ => {
            return Err(format!(
                "unknown unit \"{}\" in \"{}\" (use ms, s or m)",
                unit, text
            ));
        }
    };

    if millis < 1.0 {
        return Err("minimum duration is 1ms".into());
    }
    if millis > MAX_DURATION_MS {
        return Err("maximum duration is 24h".into());
    }

    Duration::try_from_secs_f64(millis / 1000.0)
        .map_err(|_| format!("invalid duration \"{}\"", text))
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
name = " Gateway "
host = " 192.168.1.1 "

[[targets]]
name = "Web"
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
        assert_eq!(config.targets[0].name, "Gateway");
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
        assert!(err.contains("portt"), "unexpected error: {err}");

        let err = Config::from_toml(
            "foo = 1\n[[targets]]\nname = \"a\"\nhost = \"127.0.0.1\"\n",
        )
        .unwrap_err();
        assert!(err.contains("foo"), "unexpected error: {err}");
    }

    #[test]
    fn accepts_empty_config_with_defaults() {
        for text in ["", "   \n", "[settings]\ninterval = \"1s\"\n"] {
            let config = Config::from_toml(text).unwrap();
            assert!(config.targets.is_empty(), "text: {text:?}");
        }
        let config = Config::from_toml("").unwrap();
        assert_eq!(config.settings.interval, DEFAULT_INTERVAL);
        assert_eq!(config.settings.timeout, DEFAULT_TIMEOUT);
        assert_eq!(config.settings.history, DEFAULT_HISTORY);
    }

    #[test]
    fn load_or_create_creates_empty_file_and_parent_dirs() {
        let base = temp_config_path("create-dir").with_extension("");
        let path = base.join("nested").join("config.toml");
        assert!(!base.exists());

        let config = Config::load_or_create(&path).unwrap();
        assert!(path.exists());
        assert_eq!(fs::read_to_string(&path).unwrap(), "");
        assert_eq!(fs::metadata(&path).unwrap().len(), 0);
        assert!(config.targets.is_empty());
        assert_eq!(config.settings.interval, DEFAULT_INTERVAL);

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn load_or_create_keeps_existing_file() {
        let path = temp_config_path("keep");
        let original = "[[targets]]\nname = \"a\"\nhost = \"127.0.0.1\"\n";
        fs::write(&path, original).unwrap();

        let config = Config::load_or_create(&path).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), original);
        assert_eq!(config.targets.len(), 1);
        assert_eq!(config.targets[0].name, "a");

        let _ = fs::remove_file(&path);
    }

    #[test]
    fn load_or_create_reports_invalid_existing_file_without_overwrite() {
        let path = temp_config_path("invalid");
        let original = "not = [";
        fs::write(&path, original).unwrap();

        let err = Config::load_or_create(&path).unwrap_err();
        assert!(err.contains("config error"), "unexpected error: {err}");
        assert_eq!(fs::read_to_string(&path).unwrap(), original);

        let _ = fs::remove_file(&path);
    }

    #[test]
    fn rejects_duplicate_names() {
        let err = Config::from_toml(
            "[[targets]]\nname = \"a\"\nhost = \"127.0.0.1\"\n[[targets]]\nname = \"a\"\nhost = \"127.0.0.2\"\n",
        )
        .unwrap_err();
        assert!(err.contains("already used"), "unexpected error: {err}");
    }

    #[test]
    fn rejects_zero_port() {
        let err = Config::from_toml(
            "[[targets]]\nname = \"a\"\nhost = \"127.0.0.1\"\nport = 0\n",
        )
        .unwrap_err();
        assert!(err.contains("port"), "unexpected error: {err}");
    }

    #[test]
    fn rejects_bad_host() {
        for host in ["-bad", "http://example.com", "a b", "[::1]"] {
            let text = format!("[[targets]]\nname = \"a\"\nhost = \"{}\"\n", host);
            assert!(Config::from_toml(&text).is_err(), "host {host:?} must be rejected");
        }
    }

    #[test]
    fn rejects_bad_durations() {
        for value in ["", "abc", "0s", "-1s", "5h", "0.1ms", "2", "1.2.3s"] {
            assert!(parse_duration(value).is_err(), "{value:?} must be rejected");
        }
        let err = Config::from_toml(
            "settings = { interval = \"0s\" }\n[[targets]]\nname = \"a\"\nhost = \"127.0.0.1\"\n",
        )
        .unwrap_err();
        assert!(err.contains("settings.interval"), "unexpected error: {err}");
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
        assert!(err.contains("history"), "unexpected error: {err}");
    }

    fn temp_config_path(tag: &str) -> std::path::PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!(
            "netwatch-test-{}-{}-{}.toml",
            tag,
            std::process::id(),
            nanos
        ))
    }

    #[test]
    fn validate_target_trims_and_checks_fields() {
        let target = validate_target("  Web  ", " example.com ", Some(443)).unwrap();
        assert_eq!(
            target,
            Target {
                name: "Web".into(),
                host: "example.com".into(),
                port: Some(443),
            }
        );
        assert!(validate_target("   ", "example.com", None).is_err());
        assert!(validate_target("Name", "  ", None).is_err());
        assert!(validate_target("Name", "http://example.com", None).is_err());
        assert!(validate_target("Name", "example.com", Some(0)).is_err());
    }

    #[test]
    fn append_target_preserves_comments_and_roundtrips() {
        let path = temp_config_path("append");
        let original = "# comment\n[settings]\ninterval = \"3s\"\n\n[[targets]]\nname = \"Gateway\"\nhost = \"192.168.1.1\" # gateway";
        fs::write(&path, original).unwrap();

        let target = validate_target(r#" Cable "A" \ B "#, " example.com ", Some(443)).unwrap();
        append_target_to_file(&path, &target).unwrap();

        let text = fs::read_to_string(&path).unwrap();
        assert!(text.starts_with(original), "original text was modified: {text}");
        assert!(text.contains("# comment"), "{text}");
        let config = Config::load(&path).unwrap();
        assert_eq!(config.settings.interval, Duration::from_secs(3));
        assert_eq!(config.targets.len(), 2);
        assert_eq!(config.targets[0].name, "Gateway");
        assert_eq!(config.targets[1], target);

        let _ = fs::remove_file(&path);
    }

    #[test]
    fn append_target_writes_into_empty_file() {
        let path = temp_config_path("empty");
        fs::write(&path, "").unwrap();
        let target = validate_target("DNS", "1.1.1.1", Some(53)).unwrap();
        append_target_to_file(&path, &target).unwrap();

        let config = Config::load(&path).unwrap();
        assert_eq!(config.targets, vec![target]);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn append_target_rejects_duplicate_without_changes() {
        let path = temp_config_path("duplicate");
        let original = "[[targets]]\nname = \"a\"\nhost = \"127.0.0.1\"\n";
        fs::write(&path, original).unwrap();

        let target = validate_target("a", "127.0.0.2", None).unwrap();
        let err = append_target_to_file(&path, &target).unwrap_err();
        assert!(err.contains("already used"), "unexpected error: {err}");
        assert_eq!(fs::read_to_string(&path).unwrap(), original);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn append_target_reports_missing_file() {
        let path = temp_config_path("missing");
        let target = validate_target("a", "127.0.0.1", None).unwrap();
        let err = append_target_to_file(&path, &target).unwrap_err();
        assert!(err.contains("failed to read"), "unexpected error: {err}");
    }

    #[test]
    fn default_config_path_prefers_xdg_then_home() {
        let xdg = OsStr::new("/tmp/xdg");
        let home = OsStr::new("/home/user");

        assert_eq!(
            default_config_path_from(Some(xdg), Some(home)).unwrap(),
            PathBuf::from("/tmp/xdg/netwatch/config.toml")
        );
        assert_eq!(
            default_config_path_from(None, Some(home)).unwrap(),
            PathBuf::from("/home/user/.config/netwatch/config.toml")
        );
        assert_eq!(
            default_config_path_from(Some(OsStr::new("relative")), Some(home)).unwrap(),
            PathBuf::from("/home/user/.config/netwatch/config.toml")
        );
        assert_eq!(
            default_config_path_from(Some(OsStr::new("")), Some(home)).unwrap(),
            PathBuf::from("/home/user/.config/netwatch/config.toml")
        );
        let err = default_config_path_from(None, None).unwrap_err();
        assert!(err.contains("--config"), "unexpected error: {err}");
    }

    #[test]
    fn load_or_create_default_migrates_valid_legacy_config() {
        let base = temp_config_path("legacy").with_extension("");
        let user_path = base.join("user").join("config.toml");
        let legacy_path = base.join("legacy.toml");
        fs::create_dir_all(&base).unwrap();
        let legacy_text =
            "[settings]\nhistory = 7\n\n[[targets]]\nname = \"old\"\nhost = \"127.0.0.1\"\n";
        fs::write(&legacy_path, legacy_text).unwrap();

        let config = Config::load_or_create_with_legacy(&user_path, &legacy_path).unwrap();
        assert_eq!(config.settings.history, 7);
        assert_eq!(config.targets.len(), 1);
        assert_eq!(config.targets[0].name, "old");
        assert_eq!(fs::read_to_string(&user_path).unwrap(), legacy_text);
        assert_eq!(fs::read_to_string(&legacy_path).unwrap(), legacy_text);

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn load_or_create_default_keeps_existing_user_config_over_legacy() {
        let base = temp_config_path("legacy-existing").with_extension("");
        let user_path = base.join("config.toml");
        let legacy_path = base.join("legacy.toml");
        fs::create_dir_all(&base).unwrap();
        let user_text = "[[targets]]\nname = \"new\"\nhost = \"127.0.0.1\"\n";
        let legacy_text = "[[targets]]\nname = \"old\"\nhost = \"127.0.0.2\"\n";
        fs::write(&user_path, user_text).unwrap();
        fs::write(&legacy_path, legacy_text).unwrap();

        let config = Config::load_or_create_with_legacy(&user_path, &legacy_path).unwrap();
        assert_eq!(config.targets.len(), 1);
        assert_eq!(config.targets[0].name, "new");
        assert_eq!(fs::read_to_string(&user_path).unwrap(), user_text);

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn load_or_create_default_ignores_invalid_legacy_and_creates_empty() {
        let base = temp_config_path("legacy-invalid").with_extension("");
        let user_path = base.join("config.toml");
        let legacy_path = base.join("legacy.toml");
        fs::create_dir_all(&base).unwrap();
        fs::write(&legacy_path, "not = [").unwrap();

        let config = Config::load_or_create_with_legacy(&user_path, &legacy_path).unwrap();
        assert!(config.targets.is_empty());
        assert_eq!(config.settings.interval, DEFAULT_INTERVAL);
        assert_eq!(fs::read_to_string(&user_path).unwrap(), "");

        let _ = fs::remove_dir_all(&base);
    }
}
