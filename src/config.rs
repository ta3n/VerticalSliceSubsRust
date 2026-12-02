//! Settings read once at startup from the environment, using the configuration keys the .NET service already
//! uses (`ConnectionStrings__Postgres`, `Cache__SubscriptionTtl`, …) so compose files, Helm values and the Aspire
//! AppHost keep working. Keys are matched case-insensitively, as .NET configuration does. Invalid values fail
//! startup instead of the first request.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::str::FromStr;
use std::time::Duration;

use sqlx::postgres::{PgConnectOptions, PgSslMode};

#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct ConfigError(String);

impl ConfigError {
    fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

/// A snapshot of configuration values with case-insensitive keys (`Section__Key`).
#[derive(Debug, Clone, Default)]
pub struct Env(HashMap<String, String>);

impl Env {
    pub fn from_process() -> Self {
        Self::from_pairs(std::env::vars())
    }

    pub fn from_pairs<K: AsRef<str>, V: Into<String>>(pairs: impl IntoIterator<Item = (K, V)>) -> Self {
        Self(
            pairs
                .into_iter()
                .map(|(k, v)| (k.as_ref().to_ascii_lowercase(), v.into()))
                .collect(),
        )
    }

    pub fn set(&mut self, key: &str, value: impl Into<String>) {
        self.0.insert(key.to_ascii_lowercase(), value.into());
    }

    /// The value, or `None` when it is missing or blank (`string.IsNullOrWhiteSpace` in the source).
    pub fn get(&self, key: &str) -> Option<&str> {
        self.0
            .get(&key.to_ascii_lowercase())
            .map(|v| v.trim())
            .filter(|v| !v.is_empty())
    }

    fn bool(&self, key: &str, default: bool) -> Result<bool, ConfigError> {
        match self.get(key) {
            None => Ok(default),
            Some(v) if v.eq_ignore_ascii_case("true") => Ok(true),
            Some(v) if v.eq_ignore_ascii_case("false") => Ok(false),
            Some(v) => Err(ConfigError::new(format!(
                "{key} must be true or false, was '{v}'."
            ))),
        }
    }
}

#[derive(Debug, Clone)]
pub struct Settings {
    pub postgres: PostgresSettings,
    pub redis: Option<RedisSettings>,
    pub cache_ttl: Duration,
    pub outbox_enabled: bool,
    pub billing_address: Option<String>,
    pub openapi_enabled: bool,
    pub auth: Option<AuthSettings>,
    pub listen: SocketAddr,
}

#[derive(Debug, Clone)]
pub struct PostgresSettings {
    pub options: PgConnectOptions,
    pub max_connections: u32,
    pub min_connections: u32,
    pub acquire_timeout: Duration,
}

#[derive(Clone)]
pub struct RedisSettings {
    /// `redis://` or `rediss://` URL; may hold a password, so it is never logged.
    pub url: String,
    pub connect_timeout: Duration,
    pub response_timeout: Duration,
}

impl std::fmt::Debug for RedisSettings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RedisSettings")
            .field("url", &"<redacted>")
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone)]
pub struct AuthSettings {
    pub authority: String,
    /// Required: without it a token issued to any client of the same provider would be accepted.
    pub audience: String,
}

impl Settings {
    pub fn from_env(env: &Env) -> Result<Self, ConfigError> {
        let postgres = env
            .get("ConnectionStrings__Postgres")
            .ok_or_else(|| ConfigError::new("ConnectionStrings:Postgres is not configured."))
            .and_then(parse_postgres)?;
        let redis = env.get("ConnectionStrings__Redis").map(parse_redis).transpose()?;

        let cache_ttl = match env.get("Cache__SubscriptionTtl") {
            None => Duration::from_secs(300),
            Some(v) => parse_timespan(v).ok_or_else(|| {
                ConfigError::new(format!("Cache:SubscriptionTtl is not a TimeSpan: '{v}'."))
            })?,
        };
        if cache_ttl.is_zero() {
            return Err(ConfigError::new("Cache:SubscriptionTtl must be positive."));
        }

        let billing_address = env
            .get("Billing__GrpcAddress")
            .map(validate_billing_address)
            .transpose()?;

        let auth = match env.get("Auth__Authority") {
            None => None,
            Some(authority) => {
                let require_https = env.bool("Auth__RequireHttpsMetadata", true)?;
                if require_https && !authority.to_ascii_lowercase().starts_with("https://") {
                    return Err(ConfigError::new(
                        "Auth:Authority must use HTTPS unless Auth:RequireHttpsMetadata is false.",
                    ));
                }
                let audience = env.get("Auth__Audience").ok_or_else(|| {
                    ConfigError::new("Auth:Audience is required when Auth:Authority is set.")
                })?;
                Some(AuthSettings {
                    authority: authority.trim_end_matches('/').to_owned(),
                    audience: audience.to_owned(),
                })
            }
        };

        Ok(Self {
            postgres,
            redis,
            cache_ttl,
            outbox_enabled: env.bool("Outbox__Enabled", false)?,
            billing_address,
            openapi_enabled: env.bool("OpenApi__Enabled", false)?,
            auth,
            listen: listen_address(env)?,
        })
    }
}

/// `ASPNETCORE_URLS` (first `http://` URL), else `ASPNETCORE_HTTP_PORTS` (first port, all interfaces), else :8080.
pub fn listen_address(env: &Env) -> Result<SocketAddr, ConfigError> {
    if let Some(urls) = env.get("ASPNETCORE_URLS") {
        let url = urls
            .split(';')
            .map(str::trim)
            .find(|u| u.to_ascii_lowercase().starts_with("http://"))
            .ok_or_else(|| ConfigError::new("ASPNETCORE_URLS has no http:// URL."))?;
        let rest = url["http://".len()..].trim_end_matches('/');
        let (host, port) = match rest.rsplit_once(':') {
            Some((host, port)) if !port.contains(']') => (
                host,
                port.parse::<u16>()
                    .map_err(|_| ConfigError::new(format!("Invalid port in '{url}'.")))?,
            ),
            _ => (rest, 80),
        };
        let ip = match host {
            "+" | "*" | "0.0.0.0" | "[::]" => IpAddr::V4(Ipv4Addr::UNSPECIFIED),
            "localhost" => IpAddr::V4(Ipv4Addr::LOCALHOST),
            other => other
                .trim_start_matches('[')
                .trim_end_matches(']')
                .parse()
                .map_err(|_| ConfigError::new(format!("Unsupported host in '{url}'.")))?,
        };
        return Ok(SocketAddr::new(ip, port));
    }
    let port = match env.get("ASPNETCORE_HTTP_PORTS") {
        Some(ports) => {
            let first = ports.split(';').next().unwrap_or_default().trim();
            first
                .parse::<u16>()
                .map_err(|_| ConfigError::new(format!("ASPNETCORE_HTTP_PORTS is not a port: '{first}'.")))?
        }
        None => 8080,
    };
    Ok(SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), port))
}

fn validate_billing_address(address: &str) -> Result<String, ConfigError> {
    let uri = tonic::transport::Uri::from_str(address)
        .map_err(|e| ConfigError::new(format!("Billing:GrpcAddress is not a URI: {e}.")))?;
    if uri.scheme_str() != Some("http") || uri.authority().is_none() {
        return Err(ConfigError::new(
            "Billing:GrpcAddress must be an http://host:port address.",
        ));
    }
    Ok(address.to_owned())
}

/// Parses an Npgsql connection string (`Host=…;Database=…`) or a `postgres://` URL.
pub fn parse_postgres(value: &str) -> Result<PostgresSettings, ConfigError> {
    let mut settings = PostgresSettings {
        options: PgConnectOptions::new_without_pgpass(),
        // Npgsql defaults: pool of 100, 15 s to obtain a connection.
        max_connections: 100,
        min_connections: 0,
        acquire_timeout: Duration::from_secs(15),
    };

    let lower = value.to_ascii_lowercase();
    if lower.starts_with("postgres://") || lower.starts_with("postgresql://") {
        settings.options = PgConnectOptions::from_str(value)
            .map_err(|e| ConfigError::new(format!("Invalid PostgreSQL URL: {e}.")))?;
        return Ok(settings);
    }

    let mut options = PgConnectOptions::new_without_pgpass().port(5432);
    let mut has_host = false;
    for part in entries(value)
        .into_iter()
        .map(str::trim)
        .filter(|p| !p.is_empty())
    {
        let (key, raw) = part
            .split_once('=')
            .ok_or_else(|| ConfigError::new("ConnectionStrings:Postgres has an entry without '='."))?;
        let key: String = key
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect::<String>()
            .to_ascii_lowercase();
        let unquoted = unquote(raw.trim());
        let value: &str = &unquoted;
        let int = |name: &str| {
            value
                .parse::<u32>()
                .map_err(|_| ConfigError::new(format!("ConnectionStrings:Postgres {name} must be a number.")))
        };
        options = match key.as_str() {
            "host" | "server" => {
                // Npgsql allows a list of hosts; the first one is used (no failover here).
                let first = value.split(',').next().unwrap_or_default().trim();
                has_host = true;
                match first.rsplit_once(':') {
                    Some((host, port)) if port.parse::<u16>().is_ok() => {
                        options.host(host).port(port.parse().expect("checked above"))
                    }
                    _ => options.host(first),
                }
            }
            "port" => options.port(
                value
                    .parse()
                    .map_err(|_| ConfigError::new("ConnectionStrings:Postgres Port must be a number."))?,
            ),
            "database" | "db" => options.database(value),
            "username" | "userid" | "user" | "uid" | "username(userid)" => options.username(value),
            "password" | "pwd" | "psw" => options.password(value),
            "applicationname" => options.application_name(value),
            "sslmode" => options.ssl_mode(parse_ssl_mode(value)?),
            "maximumpoolsize" | "maxpoolsize" => {
                settings.max_connections = int("Maximum Pool Size")?.max(1);
                options
            }
            "minimumpoolsize" | "minpoolsize" => {
                settings.min_connections = int("Minimum Pool Size")?;
                options
            }
            "timeout" => {
                settings.acquire_timeout = Duration::from_secs(u64::from(int("Timeout")?.max(1)));
                options
            }
            // Npgsql-only tuning knobs (pooling, prepared statements, keepalive, …) have no equivalent here.
            _ => options,
        };
    }
    if !has_host {
        return Err(ConfigError::new("ConnectionStrings:Postgres has no Host."));
    }
    settings.min_connections = settings.min_connections.min(settings.max_connections);
    settings.options = options;
    Ok(settings)
}

fn parse_ssl_mode(value: &str) -> Result<PgSslMode, ConfigError> {
    Ok(
        match value.to_ascii_lowercase().replace(['-', '_'], "").as_str() {
            "disable" => PgSslMode::Disable,
            "allow" => PgSslMode::Allow,
            "prefer" => PgSslMode::Prefer,
            "require" => PgSslMode::Require,
            "verifyca" => PgSslMode::VerifyCa,
            "verifyfull" => PgSslMode::VerifyFull,
            _ => return Err(ConfigError::new(format!("Unsupported SSL Mode '{value}'."))),
        },
    )
}

/// Splits `key=value;…` at the semicolons outside single- or double-quoted values.
fn entries(value: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let (mut start, mut quote) = (0, None);
    for (i, c) in value.char_indices() {
        match (c, quote) {
            ('\'' | '"', None) => quote = Some(c),
            (c, Some(q)) if c == q => quote = None,
            (';', None) => {
                parts.push(&value[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    parts.push(&value[start..]);
    parts
}

/// Strips the quotes of a quoted value; inside, a doubled quote stands for one.
fn unquote(value: &str) -> std::borrow::Cow<'_, str> {
    let bytes = value.as_bytes();
    if bytes.len() >= 2 && (bytes[0] == b'\'' || bytes[0] == b'"') && bytes[bytes.len() - 1] == bytes[0] {
        let quote = &value[..1];
        value[1..value.len() - 1].replace(&quote.repeat(2), quote).into()
    } else {
        value.into()
    }
}

/// Parses a StackExchange.Redis configuration string (`host:port,password=…,ssl=true`) or a `redis://` URL.
pub fn parse_redis(value: &str) -> Result<RedisSettings, ConfigError> {
    let mut settings = RedisSettings {
        url: String::new(),
        connect_timeout: Duration::from_secs(1),
        response_timeout: Duration::from_secs(1),
    };
    let lower = value.to_ascii_lowercase();
    if lower.starts_with("redis://") || lower.starts_with("rediss://") {
        settings.url = value.to_owned();
        return Ok(settings);
    }

    let mut endpoint = None;
    let (mut user, mut password, mut ssl, mut database) = (None, None, false, 0u32);
    let millis = |v: &str, name: &str| {
        v.parse::<u64>()
            .map(Duration::from_millis)
            .map_err(|_| ConfigError::new(format!("ConnectionStrings:Redis {name} must be milliseconds.")))
    };
    for part in value.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        match part.split_once('=') {
            None => {
                endpoint.get_or_insert(part.to_owned());
            }
            Some((key, v)) => match key.trim().to_ascii_lowercase().as_str() {
                "password" => password = Some(v.to_owned()),
                "user" => user = Some(v.to_owned()),
                "ssl" => ssl = v.eq_ignore_ascii_case("true"),
                "defaultdatabase" => {
                    database = v.parse().map_err(|_| {
                        ConfigError::new("ConnectionStrings:Redis defaultDatabase must be a number.")
                    })?
                }
                "connecttimeout" => settings.connect_timeout = millis(v, "connectTimeout")?,
                "asynctimeout" | "synctimeout" => settings.response_timeout = millis(v, "asyncTimeout")?,
                _ => {} // abortConnect, allowAdmin, name, …: client behaviour knobs without an equivalent
            },
        }
    }
    let endpoint = endpoint.ok_or_else(|| ConfigError::new("ConnectionStrings:Redis has no endpoint."))?;
    let host_port = if endpoint
        .rsplit_once(':')
        .is_some_and(|(_, p)| p.parse::<u16>().is_ok())
    {
        endpoint
    } else {
        format!("{endpoint}:{}", if ssl { 6380 } else { 6379 })
    };
    let credentials = match (user, password) {
        (None, None) => String::new(),
        (user, password) => format!(
            "{}:{}@",
            percent_encode(user.as_deref().unwrap_or_default()),
            percent_encode(password.as_deref().unwrap_or_default())
        ),
    };
    let scheme = if ssl { "rediss" } else { "redis" };
    settings.url = format!("{scheme}://{credentials}{host_port}/{database}");
    Ok(settings)
}

fn percent_encode(value: &str) -> String {
    value
        .bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// .NET `TimeSpan` text: `[-][d.]hh:mm[:ss[.fffffff]]` or a whole number of days.
pub fn parse_timespan(value: &str) -> Option<Duration> {
    let value = value.trim();
    if value.starts_with('-') {
        return Some(Duration::ZERO); // negative: rejected by the caller as not positive
    }
    if let Ok(days) = value.parse::<u64>() {
        return Some(Duration::from_secs(days.checked_mul(86_400)?));
    }
    let (days, clock) = match value.split_once(':') {
        Some((head, _)) if head.contains('.') => {
            let (d, rest) = value.split_once('.')?;
            (d.parse::<u64>().ok()?, rest)
        }
        _ => (0, value),
    };
    let mut parts = clock.split(':');
    let hours: u64 = parts.next()?.parse().ok()?;
    let minutes: u64 = parts.next()?.parse().ok()?;
    let (seconds, nanos) = match parts.next() {
        None => (0, 0),
        Some(s) => match s.split_once('.') {
            None => (s.parse().ok()?, 0),
            Some((whole, fraction)) => {
                if fraction.is_empty() || fraction.len() > 7 || !fraction.bytes().all(|b| b.is_ascii_digit())
                {
                    return None;
                }
                let padded = format!("{fraction:0<9}");
                (whole.parse().ok()?, padded.parse::<u32>().ok()?)
            }
        },
    };
    if parts.next().is_some() || hours > 23 || minutes > 59 || seconds > 59 {
        return None;
    }
    Some(Duration::new(
        days * 86_400 + hours * 3_600 + minutes * 60 + seconds,
        nanos,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(pairs: &[(&str, &str)]) -> Env {
        Env::from_pairs(pairs.iter().copied())
    }

    const PG: &str = "Host=db;Database=subscriptions;Username=subs;Password=p;Maximum Pool Size=900";

    #[test]
    fn npgsql_connection_strings_are_understood() {
        let s = parse_postgres(PG).unwrap();
        assert_eq!(s.options.get_host(), "db");
        assert_eq!(s.options.get_port(), 5432);
        assert_eq!(s.options.get_database(), Some("subscriptions"));
        assert_eq!(s.options.get_username(), "subs");
        assert_eq!(s.max_connections, 900);

        let s = parse_postgres("Server=h:6432; User ID='a;b'; Timeout=3").unwrap();
        assert_eq!((s.options.get_host(), s.options.get_port()), ("h", 6432));
        assert_eq!(s.acquire_timeout, Duration::from_secs(3));
        assert_eq!(s.options.get_username(), "a;b");
        assert_eq!(
            parse_postgres("Host=h;Password='it''s'")
                .unwrap()
                .options
                .get_host(),
            "h"
        );
        assert!(parse_postgres("Database=x").is_err());
        assert!(parse_postgres("postgres://u:p@h:1/d").is_ok());
    }

    #[test]
    fn stackexchange_redis_strings_become_urls() {
        assert_eq!(
            parse_redis("localhost:6379").unwrap().url,
            "redis://localhost:6379/0"
        );
        assert_eq!(parse_redis("redis").unwrap().url, "redis://redis:6379/0");
        let s = parse_redis("h,password=p@ss,ssl=true,defaultDatabase=2,connectTimeout=200").unwrap();
        assert_eq!(s.url, "rediss://:p%40ss@h:6380/2");
        assert_eq!(s.connect_timeout, Duration::from_millis(200));
    }

    #[test]
    fn timespans_follow_dotnet_syntax() {
        assert_eq!(parse_timespan("00:05:00"), Some(Duration::from_secs(300)));
        assert_eq!(
            parse_timespan("1.00:00:01.5"),
            Some(Duration::new(86_401, 500_000_000))
        );
        assert_eq!(parse_timespan("2"), Some(Duration::from_secs(172_800)));
        assert_eq!(parse_timespan("00:61:00"), None);
        assert_eq!(parse_timespan("abc"), None);
    }

    #[test]
    fn settings_validate_their_values() {
        let ok = Settings::from_env(&env(&[("CONNECTIONSTRINGS__POSTGRES", PG)])).unwrap();
        assert_eq!(ok.cache_ttl, Duration::from_secs(300));
        assert!(!ok.outbox_enabled && ok.redis.is_none() && ok.auth.is_none());
        assert_eq!(ok.listen.port(), 8080);

        let err = |pairs: &[(&str, &str)]| {
            let mut all = vec![("ConnectionStrings__Postgres", PG)];
            all.extend_from_slice(pairs);
            Settings::from_env(&env(&all)).unwrap_err().to_string()
        };
        assert!(Settings::from_env(&Env::default()).is_err());
        assert!(err(&[("Cache__SubscriptionTtl", "00:00:00")]).contains("positive"));
        assert!(err(&[("Outbox__Enabled", "yes")]).contains("true or false"));
        assert!(err(&[("Billing__GrpcAddress", "billing:5000")]).contains("http://"));
        assert!(err(&[("Auth__Authority", "http://kc/realms/x")]).contains("HTTPS"));
        assert!(err(&[("Auth__Authority", "https://kc/realms/x")]).contains("Auth:Audience is required"));

        let auth = Settings::from_env(&env(&[
            ("ConnectionStrings__Postgres", PG),
            ("Auth__Authority", "http://kc/realms/x/"),
            ("Auth__RequireHttpsMetadata", "false"),
            ("Auth__Audience", "api"),
        ]))
        .unwrap()
        .auth
        .unwrap();
        assert_eq!(auth.authority, "http://kc/realms/x");
        assert_eq!(auth.audience, "api");
    }

    #[test]
    fn listen_address_follows_aspnetcore_variables() {
        let addr = |pairs: &[(&str, &str)]| listen_address(&env(pairs)).unwrap().to_string();
        assert_eq!(addr(&[("ASPNETCORE_HTTP_PORTS", "5127;5128")]), "0.0.0.0:5127");
        assert_eq!(
            addr(&[("ASPNETCORE_URLS", "https://+:1;http://localhost:5127")]),
            "127.0.0.1:5127"
        );
        assert_eq!(addr(&[("ASPNETCORE_URLS", "http://+:80")]), "0.0.0.0:80");
    }
}
