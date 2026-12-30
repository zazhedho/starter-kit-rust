use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::str::FromStr;
use std::time::Duration;

use api::{HeaderValue, HttpOptions};
use authkit::{Config as AuthConfig, IpNet, Registration, SmtpOptions, SmtpTls};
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
    pub redis: RedisConnection,
    pub auth: AuthConfig,
    pub smtp: Option<SmtpOptions>,
    pub sender: Option<ServiceSenderOptions>,
    pub product_cache_ttl: Duration,
    pub run_migration: bool,
    pub http: HttpOptions,
    pub shutdown_delay: Duration,
    pub shutdown_timeout: Duration,
}

/// Holds an API key, so it must not implement `Debug`.
pub struct ServiceSenderOptions {
    pub url: String,
    pub api_key: String,
    pub sender_id: Option<String>,
    pub app_name: String,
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
        let app_name = self.required("APP_NAME", "is required");
        let (auth, smtp, sender) = self.auth(&app_name);
        let redis = self.redis_connection();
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
            app_name,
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
            redis,
            auth,
            smtp,
            sender,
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

    fn redis_connection(&mut self) -> RedisConnection {
        if let Some(url) = self.get("REDIS_URL") {
            return RedisConnection::Url(url);
        }
        let Some(host) = self.get("REDIS_HOST") else {
            self.problem(
                "REDIS_URL and REDIS_HOST",
                "must provide a Redis connection",
            );
            return RedisConnection::Parts {
                host: String::new(),
                port: 6379,
                password: None,
                db: 0,
            };
        };
        RedisConnection::Parts {
            host,
            port: self.port("REDIS_PORT", Some(6379)),
            password: (self.lookup)("REDIS_PASSWORD").filter(|p| !p.is_empty()),
            db: self.at_least("REDIS_DB", 0, 0),
        }
    }

    fn auth(
        &mut self,
        app_name: &str,
    ) -> (
        AuthConfig,
        Option<SmtpOptions>,
        Option<ServiceSenderOptions>,
    ) {
        let jwt_secret = (self.lookup)("JWT_SECRET").unwrap_or_default();
        if jwt_secret.chars().count() < 32 {
            self.problem("JWT_SECRET", "must contain at least 32 characters");
        }
        let registration_enabled =
            self.parse("REGISTRATION_ENABLED", true, "must be true or false");
        let register_otp_enabled =
            self.parse("REGISTER_OTP_ENABLED", true, "must be true or false");
        let (smtp, sender, reset_url) = if let Some(url) = self.get("SENDER_URL") {
            if !valid_sender_url(&url) {
                self.problem(
                    "SENDER_URL",
                    "must be an HTTP or HTTPS URL without user information, a query or a fragment",
                );
            }
            if app_name.chars().count() > 100 {
                self.problem(
                    "APP_NAME",
                    "must be at most 100 characters when SENDER_URL is set",
                );
            }
            let api_key = self.sender_api_key();
            let sender_id = self.get("SENDER_ID");
            if sender_id
                .as_ref()
                .is_some_and(|sender_id| sender_id.chars().count() > 100)
            {
                self.problem("SENDER_ID", "must be at most 100 characters");
            }
            let reset_url = self.get("PASSWORD_RESET_URL");
            if reset_url.is_none() {
                self.problem("PASSWORD_RESET_URL", "is required when SENDER_URL is set");
            }
            (
                None,
                Some(ServiceSenderOptions {
                    url,
                    api_key,
                    sender_id,
                    app_name: app_name.to_owned(),
                }),
                reset_url,
            )
        } else {
            let smtp_host = self.get("SMTP_HOST");
            let smtp_port = self.port("SMTP_PORT", Some(587));
            let smtp_tls = self.smtp_tls();
            let reset_url = self.get("PASSWORD_RESET_URL");
            let from = self.get("SMTP_FROM");
            if smtp_host.is_some() {
                if from.is_none() {
                    self.problem("SMTP_FROM", "is required when SMTP_HOST is set");
                }
                if reset_url.is_none() {
                    self.problem("PASSWORD_RESET_URL", "is required when SMTP_HOST is set");
                }
            } else if registration_enabled && register_otp_enabled {
                self.problem(
                    "SENDER_URL and SMTP_HOST",
                    "must provide a mail sender when REGISTRATION_ENABLED and REGISTER_OTP_ENABLED are true",
                );
            }
            let (username, password) = self.smtp_credentials();
            if smtp_host.as_deref().is_some_and(|host| {
                smtp_tls == SmtpTls::None && username.is_some() && !is_loopback(host)
            }) {
                self.problem(
                    "SMTP_HOST, SMTP_TLS and SMTP_USERNAME",
                    "require TLS when SMTP credentials use a non-loopback host",
                );
            }
            let smtp = smtp_host.map(|host| SmtpOptions {
                host,
                port: smtp_port,
                username,
                password,
                from: from.unwrap_or_default(),
                tls: smtp_tls,
                app_name: app_name.to_owned(),
            });
            (smtp, None, reset_url)
        };
        let mut auth = AuthConfig::new(app_name, jwt_secret);
        auth.registration = if !registration_enabled {
            Registration::Closed
        } else if register_otp_enabled {
            Registration::OpenWithOtp
        } else {
            Registration::Open
        };
        auth.password_reset_url = reset_url;
        auth.trusted_proxies = self.trusted_proxies();
        (auth, smtp, sender)
    }

    fn sender_api_key(&mut self) -> String {
        match (self.lookup)("SENDER_API_KEY") {
            Some(api_key) if !api_key.is_empty() => {
                if reqwest::header::HeaderValue::from_bytes(api_key.as_bytes()).is_err() {
                    self.problem("SENDER_API_KEY", "must be a valid HTTP header value");
                }
                api_key
            }
            _ => {
                self.problem("SENDER_API_KEY", "is required when SENDER_URL is set");
                String::new()
            }
        }
    }

    fn smtp_tls(&mut self) -> SmtpTls {
        match self.get("SMTP_TLS").as_deref() {
            None | Some("starttls") => SmtpTls::StartTls,
            Some("tls") => SmtpTls::Tls,
            Some("none") => SmtpTls::None,
            Some(_) => {
                self.problem("SMTP_TLS", "must be starttls, tls or none");
                SmtpTls::StartTls
            }
        }
    }

    fn smtp_credentials(&mut self) -> (Option<String>, Option<String>) {
        let username = self.get("SMTP_USERNAME");
        let password = (self.lookup)("SMTP_PASSWORD").filter(|password| !password.is_empty());
        match (username, password) {
            (Some(username), Some(password)) => (Some(username), Some(password)),
            (None, None) => (None, None),
            _ => {
                self.problem("SMTP_USERNAME and SMTP_PASSWORD", "must be set together");
                (None, None)
            }
        }
    }

    fn trusted_proxies(&mut self) -> Vec<IpNet> {
        let list = self.get("TRUSTED_PROXIES").unwrap_or_default();
        let proxies: Option<Vec<_>> = list
            .split(',')
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(parse_proxy)
            .collect();
        proxies.unwrap_or_else(|| {
            self.problem(
                "TRUSTED_PROXIES",
                "must be a comma-separated list of IPs or CIDRs",
            );
            Vec::new()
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

fn valid_sender_url(value: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(value) else {
        return false;
    };
    let authority = value
        .split_once("://")
        .map(|(_, rest)| rest.split(['/', '?', '#']).next().unwrap_or_default())
        .unwrap_or_default();
    matches!(url.scheme(), "http" | "https")
        && url.host_str().is_some()
        && url.username().is_empty()
        && url.password().is_none()
        && !authority.contains('@')
        && url.query().is_none()
        && url.fragment().is_none()
}

fn parse_proxy(value: &str) -> Option<IpNet> {
    if value.contains('/') {
        return value.parse().ok();
    }
    let address = value.parse::<IpAddr>().ok()?;
    let prefix = if address.is_ipv4() { 32 } else { 128 };
    format!("{address}/{prefix}").parse().ok()
}

fn is_loopback(host: &str) -> bool {
    host.eq_ignore_ascii_case("localhost")
        || host
            .parse::<IpAddr>()
            .is_ok_and(|address| address.is_loopback())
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
                ("JWT_SECRET", None) => Some("authkit-test-secret-long-enough-000".to_owned()),
                ("REDIS_URL", None) => Some("redis://cache/0".to_owned()),
                ("SMTP_HOST", None) => Some("localhost".to_owned()),
                ("SMTP_FROM", None) => Some("Authkit <no-reply@example.test>".to_owned()),
                ("PASSWORD_RESET_URL", None) => Some("https://app.example.test/reset".to_owned()),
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
        assert!(matches!(config.redis, RedisConnection::Url(ref url) if url == "redis://cache/0"));
        assert_eq!(config.auth.registration, Registration::OpenWithOtp);
        let smtp = config.smtp.as_ref().unwrap();
        assert_eq!(smtp.port, 587);
        assert!(matches!(smtp.tls, SmtpTls::StartTls));
        assert_eq!(config.product_cache_ttl, Duration::from_secs(60));
        assert!(config.run_migration);
        assert_eq!(config.http.request_timeout, Duration::from_secs(30));
        assert_eq!(config.http.max_body_bytes, 1_048_576);
        assert!(config.http.cors_allowed_origins.is_empty());
        assert_eq!(config.shutdown_delay, Duration::from_secs(5));
        assert_eq!(config.shutdown_timeout, Duration::from_secs(15));
    }

    #[test]
    fn redis_and_jwt_secret_are_required() {
        let result = with_url(&[("REDIS_URL", ""), ("REDIS_HOST", ""), ("JWT_SECRET", "")]);
        let Some(problem) = result.err() else {
            panic!("missing Redis and JWT configuration should be rejected");
        };
        assert!(problem.contains("REDIS_URL"), "{problem}");
        assert!(problem.contains("REDIS_HOST"), "{problem}");
        assert!(problem.contains("JWT_SECRET"), "{problem}");
    }

    #[test]
    fn otp_registration_requires_a_smtp_host_and_reports_missing_mail_fields() {
        let error = with_url(&[("SMTP_HOST", "")]).err();
        assert!(error.is_some(), "OTP registration without SMTP is invalid");
        let problem = problem(with_url(&[
            ("SMTP_HOST", "mail.example.test"),
            ("SMTP_FROM", ""),
            ("PASSWORD_RESET_URL", ""),
        ]));
        assert!(problem.contains("SMTP_FROM"), "{problem}");
        assert!(problem.contains("PASSWORD_RESET_URL"), "{problem}");
    }

    #[test]
    fn service_sender_reports_missing_key_and_reset_url_without_reading_smtp() {
        let problem = problem(with_url(&[
            ("SENDER_URL", "https://mail.example.test/prefix/"),
            ("SENDER_API_KEY", ""),
            ("PASSWORD_RESET_URL", ""),
            ("SMTP_HOST", ""),
            ("SMTP_TLS", "invalid"),
            ("SMTP_PORT", "invalid"),
            ("SMTP_USERNAME", "smtp-user"),
        ]));

        assert!(problem.contains("SENDER_API_KEY"), "{problem}");
        assert!(problem.contains("PASSWORD_RESET_URL"), "{problem}");
        assert!(!problem.contains("SMTP_"), "{problem}");
        assert!(!problem.contains("smtp-user"), "{problem}");
    }

    #[test]
    fn service_sender_url_rejects_unsupported_or_unsafe_urls_without_exposing_them() {
        for url in [
            "ftp://mail.example.test",
            "https://user:pass@mail.example.test",
            "https://@mail.example.test",
            "https://mail.example.test?secret=hidden",
            "https://mail.example.test#secret",
        ] {
            let problem = problem(with_url(&[("SENDER_URL", url)]));
            assert!(problem.contains("SENDER_URL"), "{problem}");
            assert!(!problem.contains(url), "{problem}");
        }
    }

    #[test]
    fn service_sender_preserves_the_api_key_and_checks_service_field_lengths() {
        let api_key = "  api-key-secret  ";
        let config = with_url(&[
            ("SENDER_URL", "https://mail.example.test/prefix/"),
            ("SENDER_API_KEY", api_key),
            ("SENDER_ID", "sender-42"),
        ])
        .unwrap();
        let sender = config.sender.as_ref().unwrap();
        assert_eq!(sender.api_key, api_key);
        assert_eq!(sender.sender_id.as_deref(), Some("sender-42"));
        assert!(config.smtp.is_none());

        let app_name = "a".repeat(100);
        let sender_id = "b".repeat(100);
        let config = with_url(&[
            ("APP_NAME", &app_name),
            ("SENDER_URL", "https://mail.example.test"),
            ("SENDER_API_KEY", "api-key-secret"),
            ("SENDER_ID", &sender_id),
        ])
        .unwrap();
        assert_eq!(config.app_name.chars().count(), 100);
        assert_eq!(
            config
                .sender
                .as_ref()
                .and_then(|sender| sender.sender_id.as_ref())
                .map(|sender_id| sender_id.chars().count()),
            Some(100)
        );

        let app_name = "a".repeat(101);
        let sender_id = "b".repeat(101);
        let problem = problem(with_url(&[
            ("APP_NAME", &app_name),
            ("SENDER_URL", "https://mail.example.test"),
            ("SENDER_API_KEY", "api-key-secret"),
            ("SENDER_ID", &sender_id),
        ]));
        assert!(problem.contains("APP_NAME"), "{problem}");
        assert!(problem.contains("SENDER_ID"), "{problem}");
        assert!(!problem.contains(&app_name), "{problem}");
        assert!(!problem.contains(&sender_id), "{problem}");
        assert!(!problem.contains("api-key-secret"), "{problem}");
    }

    #[test]
    fn service_sender_rejects_api_keys_that_cannot_be_http_headers() {
        let api_key = "api-key-secret\r\nInjected: value";
        let problem = problem(with_url(&[
            ("SENDER_URL", "https://mail.example.test"),
            ("SENDER_API_KEY", api_key),
        ]));
        assert!(problem.contains("SENDER_API_KEY"), "{problem}");
        assert!(!problem.contains(api_key), "{problem}");
        assert!(!problem.contains("api-key-secret"), "{problem}");
    }

    #[test]
    fn otp_registration_without_either_sender_names_both_options() {
        let problem = problem(with_url(&[
            ("SMTP_HOST", ""),
            ("SENDER_URL", ""),
            ("PASSWORD_RESET_URL", ""),
        ]));
        assert!(problem.contains("SENDER_URL"), "{problem}");
        assert!(problem.contains("SMTP_HOST"), "{problem}");
    }

    #[test]
    fn auth_secrets_and_smtp_credentials_are_validated_without_exposing_values() {
        let secret = problem(with_url(&[("JWT_SECRET", "s3cret")]));
        assert!(secret.contains("JWT_SECRET"), "{secret}");
        assert!(!secret.contains("s3cret"));

        let missing_pair = problem(with_url(&[("SMTP_USERNAME", "mailer")]));
        assert!(missing_pair.contains("SMTP_USERNAME"), "{missing_pair}");
        assert!(missing_pair.contains("SMTP_PASSWORD"), "{missing_pair}");

        let remote_without_tls = problem(with_url(&[
            ("SMTP_HOST", "smtp.example.test"),
            ("SMTP_TLS", "none"),
            ("SMTP_USERNAME", "mailer"),
            ("SMTP_PASSWORD", "s3cret"),
        ]));
        assert!(
            remote_without_tls.contains("SMTP_HOST"),
            "{remote_without_tls}"
        );
        assert!(
            remote_without_tls.contains("SMTP_TLS"),
            "{remote_without_tls}"
        );
        assert!(!remote_without_tls.contains("s3cret"));

        let config = with_url(&[
            ("SMTP_TLS", "none"),
            ("SMTP_USERNAME", "mailer"),
            ("SMTP_PASSWORD", "  s3cret!  "),
        ])
        .unwrap();
        assert_eq!(
            config.smtp.as_ref().unwrap().password.as_deref(),
            Some("  s3cret!  ")
        );

        // authkit counts characters, so 31 of them are too few however many bytes they take.
        let short = problem(with_url(&[("JWT_SECRET", &"é".repeat(31))]));
        assert!(short.contains("JWT_SECRET"), "{short}");

        let secret = format!("  {}  ", "x".repeat(32));
        let config = with_url(&[("JWT_SECRET", &secret)]).unwrap();
        assert_eq!(config.auth.jwt_secret, secret);
    }

    #[test]
    fn empty_smtp_credentials_are_unset_but_username_still_requires_password() {
        let config = with_url(&[("SMTP_USERNAME", ""), ("SMTP_PASSWORD", "")]).unwrap();
        let smtp = config.smtp.unwrap();
        assert!(smtp.username.is_none());
        assert!(smtp.password.is_none());

        let problem = problem(with_url(&[
            ("SMTP_USERNAME", "mailer"),
            ("SMTP_PASSWORD", ""),
        ]));
        assert!(
            problem.contains("SMTP_USERNAME and SMTP_PASSWORD"),
            "{problem}"
        );
    }

    #[test]
    fn registration_flags_select_the_authkit_mode() {
        let closed = with_url(&[("REGISTRATION_ENABLED", "false")]).unwrap();
        assert_eq!(closed.auth.registration, Registration::Closed);
        let open = with_url(&[("REGISTER_OTP_ENABLED", "false")]).unwrap();
        assert_eq!(open.auth.registration, Registration::Open);
    }

    #[test]
    fn trusted_proxy_ips_default_to_host_prefixes() {
        let config = with_url(&[("TRUSTED_PROXIES", "10.0.0.1,192.168.0.0/24,::1")]).unwrap();
        let proxies: Vec<_> = config
            .auth
            .trusted_proxies
            .iter()
            .map(ToString::to_string)
            .collect();
        assert_eq!(proxies, ["10.0.0.1/32", "192.168.0.0/24", "::1/128"]);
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
        assert!(matches!(config.redis, RedisConnection::Url(url) if url == "redis://cache"));
    }

    #[test]
    fn a_redis_host_enables_redis() {
        let config = with_url(&[("REDIS_URL", ""), ("REDIS_HOST", "cache")]).unwrap();
        let RedisConnection::Parts {
            host,
            port,
            password,
            db,
        } = config.redis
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
            let values = [("REDIS_URL", ""), ("REDIS_HOST", "cache"), (name, value)];
            assert!(problem(with_url(&values)).contains(name), "{name}={value}");
        }
        for (name, value) in [
            ("REGISTRATION_ENABLED", "yes"),
            ("REGISTER_OTP_ENABLED", "yes"),
            ("SMTP_TLS", "ssl"),
            ("SMTP_PORT", "0"),
            ("TRUSTED_PROXIES", "not-an-ip"),
        ] {
            assert!(
                problem(with_url(&[(name, value)])).contains(name),
                "{name}={value}"
            );
        }
    }

    #[test]
    fn all_problems_are_reported_at_once_without_values() {
        let problem = problem(with_parts(&[("DB_PORT", "s3cret"), ("PORT", "s3cret")]));
        assert_eq!(problem.lines().count(), 2, "{problem}");
        assert!(!problem.contains("s3cret"));
    }
}
