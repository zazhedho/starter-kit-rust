use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::str::FromStr;
use std::time::Duration;

use api::{HeaderValue, HttpOptions};
use infra::database::{DatabaseConnection, DatabaseOptions, PgSslMode};
use infra::redis::RedisConnection;
use tracing_subscriber::EnvFilter;
use tracing_subscriber::filter::LevelFilter;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Environment {
    Development,
    Production,
}

impl FromStr for Environment {
    type Err = ();

    fn from_str(value: &str) -> Result<Self, ()> {
        match value {
            "development" => Ok(Self::Development),
            "production" => Ok(Self::Production),
            _ => Err(()),
        }
    }
}

/// Holds passwords, so it must not implement `Debug`.
pub struct Config {
    pub app_name: String,
    pub environment: Environment,
    pub address: SocketAddr,
    pub log_filter: String,
    pub database: DatabaseOptions,
    pub redis: Option<RedisConnection>,
    pub product_cache_ttl: Duration,
    pub run_migration: bool,
    pub http: HttpOptions,
    pub shutdown_delay: Duration,
    pub shutdown_timeout: Duration,
}

/// Names every variable with a problem and never quotes a value.
#[derive(Debug, thiserror::Error)]
#[error("{}", .0.join("\n"))]
pub struct ConfigError(Vec<String>);

impl Config {
    pub fn from_lookup(lookup: impl Fn(&str) -> Option<String>) -> Result<Self, ConfigError> {
        let mut reader = Reader {
            lookup,
            problems: Vec::new(),
        };
        let config = reader.config();
        if reader.problems.is_empty() {
            Ok(config)
        } else {
            Err(ConfigError(reader.problems))
        }
    }
}

struct Reader<F> {
    lookup: F,
    problems: Vec<String>,
}

impl<F: Fn(&str) -> Option<String>> Reader<F> {
    fn config(&mut self) -> Config {
        let host = IpAddr::V4(Ipv4Addr::LOCALHOST);
        let host = self.parse("HOST", host, "must be an IP address");
        let shutdown_delay = self.seconds("HTTP_SHUTDOWN_DELAY_SECONDS", 5, 0);
        let shutdown_timeout = self.seconds("HTTP_SHUTDOWN_TIMEOUT_SECONDS", 15, 1);
        if shutdown_delay >= shutdown_timeout {
            self.problem(
                "HTTP_SHUTDOWN_DELAY_SECONDS",
                "must be below HTTP_SHUTDOWN_TIMEOUT_SECONDS",
            );
        }
        Config {
            app_name: self.required("APP_NAME", "is required"),
            environment: self.parse(
                "APP_ENV",
                Environment::Development,
                "must be development or production",
            ),
            address: SocketAddr::new(host, self.port("PORT", Some(8080))),
            log_filter: self.log_filter(),
            database: DatabaseOptions {
                connection: self.database_connection(),
                max_connections: self.at_least("DB_MAX_CONNECTIONS", 10, 1),
                acquire_timeout: self.seconds("DB_ACQUIRE_TIMEOUT_SECONDS", 5, 1),
            },
            redis: self.redis_connection(),
            product_cache_ttl: self.seconds("PRODUCT_CACHE_TTL_SECONDS", 60, 1),
            run_migration: self.parse("RUN_MIGRATION", true, "must be true or false"),
            http: HttpOptions {
                request_timeout: self.seconds("HTTP_REQUEST_TIMEOUT_SECONDS", 30, 1),
                max_body_bytes: self.at_least("HTTP_MAX_BODY_BYTES", 1_048_576, 1),
                cors_allowed_origins: self.cors_origins(),
            },
            shutdown_delay,
            shutdown_timeout,
        }
    }

    fn database_connection(&mut self) -> DatabaseConnection {
        const RULE: &str = "is required when DATABASE_URL is empty";
        if let Some(url) = self.get("DATABASE_URL") {
            return DatabaseConnection::Url(url);
        }
        // sqlx reads PGHOSTADDR itself and would connect there instead of to DB_HOST.
        if self.get("PGHOSTADDR").is_some() {
            self.problem("PGHOSTADDR", "must not be set together with DB_HOST");
        }
        let port = match self.get("DB_PORT") {
            Some(_) => self.port("DB_PORT", None),
            None => {
                self.problem("DB_PORT", RULE);
                0
            }
        };
        DatabaseConnection::Parts {
            host: self.required("DB_HOST", RULE),
            port,
            username: self.required("DB_USERNAME", RULE),
            password: (self.lookup)("DB_PASS").unwrap_or_default(),
            name: self.required("DB_NAME", RULE),
            ssl_mode: self.parse(
                "DB_SSLMODE",
                PgSslMode::Disable,
                "must be disable, allow, prefer, require, verify-ca or verify-full",
            ),
        }
    }

    fn redis_connection(&mut self) -> Option<RedisConnection> {
        if let Some(url) = self.get("REDIS_URL") {
            return Some(RedisConnection::Url(url));
        }
        let host = self.get("REDIS_HOST")?;
        Some(RedisConnection::Parts {
            host,
            port: self.port("REDIS_PORT", Some(6379)),
            password: (self.lookup)("REDIS_PASSWORD").filter(|p| !p.is_empty()),
            db: self.at_least("REDIS_DB", 0, 0),
        })
    }

    fn log_filter(&mut self) -> String {
        let filter = self.get("LOG_LEVEL").unwrap_or_else(|| "info".to_owned());
        // EnvFilter takes a mistyped level, or one after a space, for a target name and drops every other log.
        let mistyped =
            |part: &str| !part.contains(['=', '[']) && part.parse::<LevelFilter>().is_err();
        if EnvFilter::try_new(&filter).is_err() || filter.split(',').any(mistyped) {
            let rule =
                "must be off, error, warn, info, debug, trace or a filter such as info,sqlx=warn";
            self.problem("LOG_LEVEL", rule);
        }
        filter
    }

    fn cors_origins(&mut self) -> Vec<HeaderValue> {
        let list = self.get("CORS_ALLOWED_ORIGINS").unwrap_or_default();
        let origins: Option<Vec<_>> = list
            .split(',')
            .map(str::trim)
            .filter(|origin| !origin.is_empty())
            .map(parse_origin)
            .collect();
        origins.unwrap_or_else(|| {
            let rule = "must list origins such as https://app.example.com, without a path";
            self.problem("CORS_ALLOWED_ORIGINS", rule);
            Vec::new()
        })
    }

    fn get(&self, name: &str) -> Option<String> {
        (self.lookup)(name)
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty())
    }

    fn problem(&mut self, name: &str, rule: &str) {
        self.problems.push(format!("{name} {rule}"));
    }

    fn required(&mut self, name: &str, rule: &str) -> String {
        self.get(name).unwrap_or_else(|| {
            self.problem(name, rule);
            String::new()
        })
    }

    fn parse<T: FromStr>(&mut self, name: &str, default: T, rule: &str) -> T {
        match self.get(name).map(|value| value.parse()) {
            None => default,
            Some(Ok(value)) => value,
            Some(Err(_)) => {
                self.problem(name, rule);
                default
            }
        }
    }

    fn at_least<T>(&mut self, name: &str, default: T, min: T) -> T
    where
        T: FromStr + PartialOrd + std::fmt::Display,
    {
        let rule = format!("must be a whole number of at least {min}");
        let value = self.parse(name, default, &rule);
        if value < min {
            self.problem(name, &rule);
        }
        value
    }

    fn port(&mut self, name: &str, default: Option<u16>) -> u16 {
        const RULE: &str = "must be a number between 1 and 65535";
        let value = self.parse(name, default.unwrap_or(1), RULE);
        if value == 0 {
            self.problem(name, RULE);
        }
        value
    }

    fn seconds(&mut self, name: &str, default: u64, min: u64) -> Duration {
        Duration::from_secs(self.at_least(name, default, min))
    }
}

fn parse_origin(origin: &str) -> Option<HeaderValue> {
    let host = origin
        .strip_prefix("https://")
        .or_else(|| origin.strip_prefix("http://"))?;
    if host.is_empty() || host.contains(['/', '?', '#', '*']) {
        return None;
    }
    origin.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    const URL: (&str, &str) = ("DATABASE_URL", "postgres://localhost/app");
    const PARTS: [(&str, &str); 4] = [
        ("DB_HOST", "db"),
        ("DB_PORT", "5433"),
        ("DB_USERNAME", "user"),
        ("DB_NAME", "app"),
    ];

    fn load(values: &[(&str, &str)]) -> Result<Config, String> {
        let lookup = |name: &str| {
            let found = values.iter().rev().find(|(key, _)| *key == name);
            match (name, found) {
                (_, Some((_, value))) => Some((*value).to_owned()),
                ("APP_NAME", None) => Some("shop".to_owned()),
                _ => None,
            }
        };
        Config::from_lookup(lookup).map_err(|error| error.to_string())
    }

    fn with_url(extra: &[(&str, &str)]) -> Result<Config, String> {
        load(&[&[URL], extra].concat())
    }

    fn with_parts(extra: &[(&str, &str)]) -> Result<Config, String> {
        load(&[&PARTS[..], extra].concat())
    }

    fn problem(result: Result<Config, String>) -> String {
        result.err().expect("the configuration should be rejected")
    }

    #[test]
    fn defaults() {
        let config = with_url(&[]).unwrap();
        assert_eq!(config.app_name, "shop");
        assert_eq!(config.environment, Environment::Development);
        assert_eq!(config.address.to_string(), "127.0.0.1:8080");
        assert_eq!(config.log_filter, "info");
        assert!(
            matches!(&config.database.connection, DatabaseConnection::Url(url) if url == URL.1)
        );
        assert_eq!(config.database.max_connections, 10);
        assert_eq!(config.database.acquire_timeout, Duration::from_secs(5));
        assert!(config.redis.is_none());
        assert_eq!(config.product_cache_ttl, Duration::from_secs(60));
        assert!(config.run_migration);
        assert_eq!(config.http.request_timeout, Duration::from_secs(30));
        assert_eq!(config.http.max_body_bytes, 1_048_576);
        assert!(config.http.cors_allowed_origins.is_empty());
        assert_eq!(config.shutdown_delay, Duration::from_secs(5));
        assert_eq!(config.shutdown_timeout, Duration::from_secs(15));
    }

    #[test]
    fn database_parts() {
        let config = with_parts(&[]).unwrap();
        let DatabaseConnection::Parts {
            host,
            port,
            username,
            password,
            name,
            ssl_mode,
        } = config.database.connection
        else {
            panic!("expected parts");
        };
        assert_eq!(
            (&*host, port, &*username, &*name),
            ("db", 5433, "user", "app")
        );
        assert_eq!(password, "");
        assert!(matches!(ssl_mode, PgSslMode::Disable));
    }

    #[test]
    fn a_password_is_kept_as_it_is() {
        let config = with_parts(&[("DB_PASS", r#" p@ss:/ '" "#)]).unwrap();
        let DatabaseConnection::Parts { password, .. } = config.database.connection else {
            panic!("expected parts");
        };
        assert_eq!(password, r#" p@ss:/ '" "#);
    }

    #[test]
    fn a_database_url_turns_the_parts_off() {
        let config = with_url(&[("DB_PORT", "abc"), ("DB_SSLMODE", "bad"), ("DB_HOST", "db")]);
        let connection = config.unwrap().database.connection;
        assert!(matches!(connection, DatabaseConnection::Url(_)));
    }

    #[test]
    fn an_empty_database_url_uses_the_parts() {
        let config = with_parts(&[("DATABASE_URL", " ")]).unwrap();
        let connection = config.database.connection;
        assert!(matches!(connection, DatabaseConnection::Parts { .. }));
    }

    #[test]
    fn every_missing_database_part_is_reported() {
        let problem = problem(load(&[]));
        for (name, _) in PARTS {
            assert!(problem.contains(name), "{problem}");
        }
        assert!(problem.contains("DATABASE_URL"), "{problem}");
    }

    #[test]
    fn pool_settings_apply_with_a_url() {
        let config = with_url(&[("DB_MAX_CONNECTIONS", "3")]).unwrap();
        assert_eq!(config.database.max_connections, 3);
        assert!(problem(with_url(&[("DB_MAX_CONNECTIONS", "0")])).contains("DB_MAX_CONNECTIONS"));
    }

    // sqlx lets PGHOSTADDR win over the host, which would silently ignore DB_HOST.
    #[test]
    fn pghostaddr_conflicts_with_the_parts() {
        let extra = [("PGHOSTADDR", "10.0.0.1")];
        assert!(problem(with_parts(&extra)).contains("PGHOSTADDR"));
        assert!(with_url(&extra).is_ok());
    }

    #[test]
    fn a_redis_url_turns_the_redis_parts_off() {
        let config = with_url(&[("REDIS_URL", "redis://cache"), ("REDIS_PORT", "abc")]).unwrap();
        assert!(matches!(config.redis, Some(RedisConnection::Url(url)) if url == "redis://cache"));
    }

    #[test]
    fn a_redis_host_enables_redis() {
        let config = with_url(&[("REDIS_HOST", "cache")]).unwrap();
        let Some(RedisConnection::Parts {
            host,
            port,
            password,
            db,
        }) = config.redis
        else {
            panic!("expected parts");
        };
        assert_eq!((&*host, port, password, db), ("cache", 6379, None, 0));
    }

    #[test]
    fn cors_origins_are_split_and_trimmed() {
        let origins = "https://a.test, http://localhost:3000 ,";
        let config = with_url(&[("CORS_ALLOWED_ORIGINS", origins)]).unwrap();
        assert_eq!(
            config.http.cors_allowed_origins,
            ["https://a.test", "http://localhost:3000"]
        );
    }

    #[test]
    fn log_filters_are_kept_as_they_are() {
        for filter in ["WARN", "off", "info,sqlx=warn", "api[request]=debug,info"] {
            let config = with_url(&[("LOG_LEVEL", filter)]).unwrap();
            assert_eq!(config.log_filter, filter);
        }
    }

    #[test]
    fn the_shutdown_delay_must_be_below_the_timeout() {
        let values = [
            ("HTTP_SHUTDOWN_DELAY_SECONDS", "15"),
            ("HTTP_SHUTDOWN_TIMEOUT_SECONDS", "15"),
        ];
        assert!(problem(with_url(&values)).contains("HTTP_SHUTDOWN_DELAY_SECONDS"));
        assert!(with_url(&[("HTTP_SHUTDOWN_DELAY_SECONDS", "0")]).is_ok());
    }

    #[test]
    fn invalid_values_name_their_variable() {
        for (name, value) in [
            ("APP_NAME", " "),
            ("APP_ENV", "staging"),
            ("HOST", "x"),
            ("PORT", "0"),
            ("PORT", "65536"),
            ("LOG_LEVEL", "a=b=c"),
            ("LOG_LEVEL", "warning"),
            ("LOG_LEVEL", "info,sqlx"),
            ("LOG_LEVEL", "sqlx=warn, info"),
            ("DB_ACQUIRE_TIMEOUT_SECONDS", "0"),
            ("RUN_MIGRATION", "yes"),
            ("PRODUCT_CACHE_TTL_SECONDS", "0"),
            ("HTTP_REQUEST_TIMEOUT_SECONDS", "-1"),
            ("HTTP_MAX_BODY_BYTES", "1MB"),
            ("CORS_ALLOWED_ORIGINS", "*"),
            ("CORS_ALLOWED_ORIGINS", "https://a.test/"),
        ] {
            assert!(
                problem(with_url(&[(name, value)])).contains(name),
                "{name}={value}"
            );
        }
        for (name, value) in [("DB_PORT", "0"), ("DB_SSLMODE", "on")] {
            assert!(
                problem(with_parts(&[(name, value)])).contains(name),
                "{name}={value}"
            );
        }
        for (name, value) in [("REDIS_PORT", "x"), ("REDIS_DB", "-1")] {
            let values = [("REDIS_HOST", "cache"), (name, value)];
            assert!(problem(with_url(&values)).contains(name), "{name}={value}");
        }
    }

    #[test]
    fn all_problems_are_reported_at_once_without_values() {
        let problem = problem(with_parts(&[("DB_PORT", "s3cret"), ("PORT", "s3cret")]));
        assert_eq!(problem.lines().count(), 2, "{problem}");
        assert!(!problem.contains("s3cret"));
    }
}
