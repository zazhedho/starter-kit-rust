use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::Context;
use api::{HttpOptions, Readiness, Services};
use async_trait::async_trait;
use authkit::{Kit, Mailer, SmtpMailer, SmtpOptions};
use domain::product::{ProductRepository, ProductService};
use infra::database::{self, PgPool};
use infra::product::{CachedProductRepository, PgProductRepository};
use infra::redis::{self, ConnectionManager};
use tokio::net::TcpListener;
use tokio::sync::oneshot;
use tokio::time::Instant;

use crate::config::{Config, ServiceSenderOptions};
use crate::sender::SenderMailer;

const READY_TIMEOUT: Duration = Duration::from_secs(2);

pub struct App {
    pool: PgPool,
    kit: Kit,
    services: Services,
    http: HttpOptions,
    shutdown_delay: Duration,
    shutdown_timeout: Duration,
}

struct ServerReadiness {
    pool: PgPool,
    kit: Kit,
    draining: Arc<AtomicBool>,
}

#[async_trait]
impl Readiness for ServerReadiness {
    async fn is_ready(&self) -> bool {
        if self.draining.load(Ordering::Relaxed) {
            return false;
        }
        tokio::time::timeout(READY_TIMEOUT, async {
            let (database, redis) = tokio::join!(database::ping(&self.pool), self.kit.ping());
            database && redis.is_ok()
        })
        .await
        .unwrap_or(false)
    }
}

impl App {
    pub async fn build(mut config: Config) -> anyhow::Result<Self> {
        let pool = database::connect(&config.database).await?;
        let redis = redis::connect(&config.redis).await?;
        if config.run_migration {
            authkit::migrate(&pool).await?;
            database::migrate(&pool).await?;
        }
        let kit = make_kit(&mut config, &pool, redis.clone())?;
        let services = Services {
            product: product_service(&pool, redis, &config),
        };
        Ok(Self {
            pool,
            kit,
            services,
            http: config.http,
            shutdown_delay: config.shutdown_delay,
            shutdown_timeout: config.shutdown_timeout,
        })
    }

    /// Serves until `shutdown` resolves, then drains within one deadline.
    pub async fn serve(
        self,
        listener: TcpListener,
        shutdown: impl Future<Output = ()> + Send + 'static,
    ) -> anyhow::Result<()> {
        let draining = Arc::new(AtomicBool::new(false));
        let readiness = ServerReadiness {
            pool: self.pool.clone(),
            kit: self.kit.clone(),
            draining: draining.clone(),
        };
        let router = api::router(self.services, &self.kit, &self.http, Arc::new(readiness));
        let (stop, stopped) = oneshot::channel::<()>();
        let server = axum::serve(
            listener,
            router.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .with_graceful_shutdown(async {
            let _ = stopped.await;
        });
        let server = tokio::spawn(server.into_future());

        shutdown.await;
        let deadline = Instant::now() + self.shutdown_timeout;
        tracing::info!("shutting down");
        draining.store(true, Ordering::Relaxed);

        tokio::time::timeout_at(deadline, async {
            tokio::time::sleep(self.shutdown_delay).await;
            drop(stop);
            server.await??;
            self.kit.close().await;
            self.pool.close().await;
            anyhow::Ok(())
        })
        .await
        .context("shutdown timed out")?
    }
}

fn product_service(
    pool: &PgPool,
    redis: ConnectionManager,
    config: &Config,
) -> Arc<ProductService> {
    let postgres = Arc::new(PgProductRepository::new(pool.clone()));
    let repository: Arc<dyn ProductRepository> = Arc::new(CachedProductRepository::new(
        postgres,
        redis,
        &config.app_name,
        config.product_cache_ttl,
    ));
    Arc::new(ProductService::new(repository))
}

pub async fn account_kit(mut config: Config) -> anyhow::Result<(PgPool, Kit)> {
    let pool = database::connect(&config.database).await?;
    let redis = redis::connect(&config.redis).await?;
    let kit = make_kit(&mut config, &pool, redis)?;
    Ok((pool, kit))
}

fn make_kit(config: &mut Config, pool: &PgPool, redis: ConnectionManager) -> anyhow::Result<Kit> {
    Kit::new(
        config.auth.clone(),
        pool.clone(),
        redis,
        mailer(config.smtp.take(), config.sender.take())?,
    )
    .context("cannot initialize authkit")
}

fn mailer(
    smtp: Option<SmtpOptions>,
    sender: Option<ServiceSenderOptions>,
) -> anyhow::Result<Option<Arc<dyn Mailer>>> {
    if let Some(sender) = sender {
        return SenderMailer::new(
            sender.url,
            sender.api_key,
            sender.sender_id,
            sender.app_name,
        )
        .map(|mailer| Some(Arc::new(mailer) as Arc<dyn Mailer>))
        .context("cannot configure service-sender");
    }
    smtp.map(|options| SmtpMailer::new(options).map(|mailer| Arc::new(mailer) as Arc<dyn Mailer>))
        .transpose()
        .context("cannot configure SMTP")
}

pub async fn migrate_only(config: &Config) -> anyhow::Result<()> {
    let pool = database::connect(&config.database).await?;
    authkit::migrate(&pool).await?;
    database::migrate(&pool).await?;
    pool.close().await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::net::SocketAddr;

    use api::HttpOptions;
    use infra::database::{DatabaseConnection, DatabaseOptions};
    use infra::redis::RedisConnection;
    use serde_json::Value;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpStream;
    use tokio::sync::oneshot;
    use tokio::task::JoinHandle;

    use super::*;
    use crate::config::Environment;

    const PRODUCT: &str = r#"{"sku":"A","name":"Kopi","price":1}"#;

    fn test_url(name: &str) -> String {
        std::env::var(name).unwrap_or_else(|_| panic!("{name} is set by `make test`"))
    }

    /// Points at the throwaway database that `#[sqlx::test]` created.
    fn config(pool: &PgPool) -> Config {
        let url = test_url("DATABASE_URL");
        let (server, _) = url.rsplit_once('/').unwrap();
        let options = pool.connect_options();
        let name = options.get_database().unwrap();
        let app_name = format!("test-{}", uuid::Uuid::new_v4());
        let mut auth =
            authkit::Config::new(app_name.clone(), "authkit-test-secret-long-enough-000");
        auth.registration = authkit::Registration::Closed;
        Config {
            app_name,
            environment: Environment::Development,
            address: "127.0.0.1:0".parse().unwrap(),
            log_filter: "info".into(),
            database: DatabaseOptions {
                connection: DatabaseConnection::Url(format!("{server}/{name}")),
                max_connections: 2,
                acquire_timeout: Duration::from_secs(5),
            },
            redis: RedisConnection::Url(test_url("TEST_REDIS_URL")),
            auth,
            smtp: None,
            sender: None,
            product_cache_ttl: Duration::from_secs(60),
            run_migration: true,
            http: HttpOptions {
                request_timeout: Duration::from_secs(30),
                max_body_bytes: 1024,
                cors_allowed_origins: Vec::new(),
            },
            shutdown_delay: Duration::from_millis(300),
            shutdown_timeout: Duration::from_secs(5),
        }
    }

    #[test]
    fn service_sender_takes_precedence_over_smtp() {
        let smtp = SmtpOptions {
            host: "localhost".to_owned(),
            port: 0,
            username: None,
            password: None,
            from: "not-an-address".to_owned(),
            tls: authkit::SmtpTls::None,
            app_name: "Shop".to_owned(),
        };
        let sender = ServiceSenderOptions {
            url: "http://sender.test".to_owned(),
            api_key: "api-key-secret".to_owned(),
            sender_id: None,
            app_name: "Shop".to_owned(),
        };

        assert!(mailer(Some(smtp), Some(sender)).is_ok_and(|mailer| mailer.is_some()));
    }

    struct Running {
        address: SocketAddr,
        kit: Kit,
        stop: oneshot::Sender<()>,
        server: JoinHandle<anyhow::Result<()>>,
    }

    async fn start(config: Config) -> Running {
        let app = App::build(config).await.unwrap();
        let kit = app.kit.clone();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (stop, stopped) = oneshot::channel();
        let shutdown = async {
            let _ = stopped.await;
        };
        let server = tokio::spawn(app.serve(listener, shutdown));
        Running {
            address,
            kit,
            stop,
            server,
        }
    }

    async fn send(address: SocketAddr, method: &str, path: &str, body: &str) -> String {
        send_with_token(address, method, path, body, None).await
    }

    async fn send_with_token(
        address: SocketAddr,
        method: &str,
        path: &str,
        body: &str,
        token: Option<&str>,
    ) -> String {
        let mut stream = TcpStream::connect(address).await.unwrap();
        let length = body.len();
        let authorization = token
            .map(|token| format!("authorization: Bearer {token}\r\n"))
            .unwrap_or_default();
        let request = format!(
            "{method} {path} HTTP/1.1\r\nhost: test\r\nconnection: close\r\n\
             {authorization}content-type: application/json\r\ncontent-length: {length}\r\n\r\n{body}"
        );
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).await.unwrap();
        response
    }

    /// Every second letter only, so a random password never breaks the rule against sequences.
    fn random_password() -> String {
        let letters = uuid::Uuid::new_v4()
            .into_bytes()
            .map(|byte| char::from(b'a' + byte % 13 * 2));
        format!("T7!{}", String::from_iter(letters))
    }

    async fn create_admin(running: &Running) -> (String, String) {
        let email = format!("admin-{}@example.test", uuid::Uuid::new_v4());
        let password = random_password();
        running
            .kit
            .create_superadmin("Test Admin", &email, &password)
            .await
            .unwrap();
        (email, password)
    }

    async fn login(address: SocketAddr, email: &str, password: &str) -> String {
        let body = format!(r#"{{"email":"{email}","password":"{password}"}}"#);
        let response = send(address, "POST", "/api/auth/login", &body).await;
        assert_eq!(response.split(' ').nth(1), Some("200"), "{response}");
        let body: serde_json::Value =
            serde_json::from_str(response.split_once("\r\n\r\n").unwrap().1).unwrap();
        body["data"]["access_token"].as_str().unwrap().to_owned()
    }

    async fn status(address: SocketAddr, method: &str, path: &str, body: &str) -> u16 {
        let response = send(address, method, path, body).await;
        response.split(' ').nth(1).unwrap().parse().unwrap()
    }

    async fn mailpit_otp(base_url: &str, email: &str) -> String {
        let client = crate::sender::client_builder().unwrap().build().unwrap();
        let mut message_id = None;
        for _ in 0..100 {
            let summary = client
                .get(format!("{}/api/v1/search", base_url.trim_end_matches('/')))
                .query(&[("query", format!("to:{email}"))])
                .send()
                .await
                .unwrap()
                .error_for_status()
                .unwrap()
                .json::<Value>()
                .await
                .unwrap();
            message_id = summary["messages"].as_array().and_then(|messages| {
                messages
                    .iter()
                    .find(|message| {
                        message["To"].as_array().is_some_and(|recipients| {
                            recipients
                                .iter()
                                .any(|recipient| recipient["Address"].as_str() == Some(email))
                        })
                    })
                    .and_then(|message| message["ID"].as_str())
                    .map(str::to_owned)
            });
            if message_id.is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        let message_id = message_id.expect("Mailpit did not receive the registration message");
        let text = client
            .get(format!(
                "{}/view/{message_id}.txt",
                base_url.trim_end_matches('/')
            ))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .text()
            .await
            .unwrap();
        text.split_once("Your verification code is ")
            .and_then(|(_, message)| message.get(..6))
            .filter(|code| code.bytes().all(|byte| byte.is_ascii_digit()))
            .expect("Mailpit message did not contain the six-digit OTP")
            .to_owned()
    }

    #[sqlx::test(migrations = false)]
    async fn serves_drains_and_stops(pool: PgPool) {
        let running = start(config(&pool)).await;
        let address = running.address;
        let (email, password) = create_admin(&running).await;
        let token = login(address, &email, &password).await;
        let created =
            send_with_token(address, "POST", "/api/products", PRODUCT, Some(&token)).await;
        assert_eq!(created.split(' ').nth(1), Some("201"), "{created}");
        let listed = send_with_token(address, "GET", "/api/products", "", Some(&token)).await;
        assert_eq!(listed.split(' ').nth(1), Some("200"), "{listed}");
        assert_eq!(status(address, "GET", "/readyz", "").await, 200);

        running.stop.send(()).unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(status(address, "GET", "/readyz", "").await, 503);
        assert_eq!(status(address, "GET", "/healthcheck", "").await, 200);

        running.server.await.unwrap().unwrap();
        assert!(TcpStream::connect(address).await.is_err());
    }

    #[sqlx::test(migrations = false)]
    async fn set_password_ends_the_old_http_session(pool: PgPool) {
        let running = start(config(&pool)).await;
        let (email, password) = create_admin(&running).await;
        let token = login(running.address, &email, &password).await;
        running
            .kit
            .set_password(&email, "Newer-Password!42")
            .await
            .unwrap();
        let response =
            send_with_token(running.address, "GET", "/api/products", "", Some(&token)).await;
        assert_eq!(response.split(' ').nth(1), Some("401"), "{response}");
        running.stop.send(()).unwrap();
        running.server.await.unwrap().unwrap();
    }

    #[sqlx::test(migrations = false)]
    async fn an_idle_connection_does_not_hold_up_shutdown(pool: PgPool) {
        let running = start(config(&pool)).await;
        let mut idle = TcpStream::connect(running.address).await.unwrap();
        idle.write_all(b"GET /healthcheck HTTP/1.1\r\nhost: test\r\n\r\n")
            .await
            .unwrap();
        assert!(idle.read(&mut [0; 1024]).await.unwrap() > 0);

        let started = Instant::now();
        running.stop.send(()).unwrap();
        running.server.await.unwrap().unwrap();
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    #[sqlx::test(migrations = false)]
    async fn a_stuck_request_ends_at_the_deadline(pool: PgPool) {
        let running = start(Config {
            shutdown_timeout: Duration::from_secs(1),
            ..config(&pool)
        })
        .await;
        let (email, password) = create_admin(&running).await;
        let token = login(running.address, &email, &password).await;
        let mut stuck = TcpStream::connect(running.address).await.unwrap();
        let authorization = format!("authorization: Bearer {token}\r\n");
        let request = format!(
            "POST /api/products HTTP/1.1\r\nhost: test\r\n{authorization}\
             content-type: application/json\r\ncontent-length: 10\r\n\r\n"
        );
        stuck.write_all(request.as_bytes()).await.unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;

        let started = Instant::now();
        running.stop.send(()).unwrap();
        let error = running.server.await.unwrap().unwrap_err();
        assert_eq!(error.to_string(), "shutdown timed out");
        let elapsed = started.elapsed();
        assert!(elapsed >= Duration::from_millis(900) && elapsed < Duration::from_secs(2));
    }

    async fn has_products_table(pool: &PgPool) -> bool {
        sqlx::query("SELECT id FROM products")
            .execute(pool)
            .await
            .is_ok()
    }

    #[sqlx::test(migrations = false)]
    async fn startup_migration_can_be_turned_off(pool: PgPool) {
        let disabled = Config {
            run_migration: false,
            ..config(&pool)
        };
        App::build(disabled).await.unwrap();
        assert!(!has_products_table(&pool).await);
    }

    #[sqlx::test(migrations = false)]
    async fn readyz_reports_a_redis_failure(pool: PgPool) {
        let config = config(&pool);
        let redis = ::redis::Client::open("redis://127.0.0.1:1/0")
            .unwrap()
            .get_connection_manager_lazy(::redis::aio::ConnectionManagerConfig::new())
            .unwrap();
        let kit = Kit::new(config.auth.clone(), pool.clone(), redis.clone(), None).unwrap();
        let readiness = ServerReadiness {
            pool: pool.clone(),
            kit: kit.clone(),
            draining: Arc::new(AtomicBool::new(false)),
        };
        let services = Services {
            product: product_service(&pool, redis, &config),
        };
        let router = api::router(services, &kit, &config.http, Arc::new(readiness));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(axum::serve(listener, router).into_future());

        assert_eq!(status(address, "GET", "/readyz", "").await, 503);
        server.abort();
        let _ = server.await;
        kit.close().await;
        pool.close().await;
    }

    fn unreachable_redis() -> RedisConnection {
        RedisConnection::Url("redis://127.0.0.1:1".into())
    }

    #[sqlx::test(migrations = false)]
    async fn migrate_only_needs_no_redis(pool: PgPool) {
        let config = Config {
            redis: unreachable_redis(),
            ..config(&pool)
        };
        migrate_only(&config).await.unwrap();
        assert!(has_products_table(&pool).await);
    }

    #[sqlx::test(migrations = false)]
    async fn account_setup_does_not_run_migrations(pool: PgPool) {
        let (account_pool, kit) = account_kit(config(&pool)).await.unwrap();
        assert!(!has_products_table(&account_pool).await);
        kit.close().await;
        account_pool.close().await;
    }

    #[sqlx::test(migrations = false)]
    async fn an_unreachable_redis_stops_startup(pool: PgPool) {
        let config = Config {
            redis: unreachable_redis(),
            ..config(&pool)
        };
        let error = App::build(config).await.err().unwrap();
        assert_eq!(error.to_string(), "cannot connect to Redis");
        assert!(!has_products_table(&pool).await);
    }

    #[sqlx::test(migrations = false)]
    async fn products_are_cached(pool: PgPool) {
        let running = start(Config {
            redis: RedisConnection::Url(test_url("TEST_REDIS_URL")),
            ..config(&pool)
        })
        .await;
        let (email, password) = create_admin(&running).await;
        let token = login(running.address, &email, &password).await;
        let created = send_with_token(
            running.address,
            "POST",
            "/api/products",
            PRODUCT,
            Some(&token),
        )
        .await;
        let (_, rest) = created.split_once(r#""id":""#).unwrap();
        let path = format!("/api/products/{}", &rest[..36]);
        assert_eq!(
            send_with_token(running.address, "GET", &path, "", Some(&token))
                .await
                .split(' ')
                .nth(1),
            Some("200")
        );
        // Removed behind the cache's back, so only Redis can still answer.
        sqlx::query("DELETE FROM products")
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(
            send_with_token(running.address, "GET", &path, "", Some(&token))
                .await
                .split(' ')
                .nth(1),
            Some("200")
        );
    }

    #[sqlx::test(migrations = false)]
    async fn a_registered_user_gets_product_access_after_promotion_without_logging_in_again(
        pool: PgPool,
    ) {
        let mut config = config(&pool);
        config.auth.registration = authkit::Registration::Open;
        let running = start(config).await;
        let email = format!("user-{}@example.test", uuid::Uuid::new_v4());
        let password = random_password();
        let registration =
            format!(r#"{{"name":"Test User","email":"{email}","password":"{password}"}}"#);
        let registered = send(running.address, "POST", "/api/auth/register", &registration).await;
        assert_eq!(registered.split(' ').nth(1), Some("201"), "{registered}");
        let profile: Value =
            serde_json::from_str(registered.split_once("\r\n\r\n").unwrap().1).unwrap();
        let user_id = profile["data"]["id"].as_str().unwrap();
        let user_token = login(running.address, &email, &password).await;
        let denied = send_with_token(
            running.address,
            "POST",
            "/api/products",
            PRODUCT,
            Some(&user_token),
        )
        .await;
        assert_eq!(denied.split(' ').nth(1), Some("403"), "{denied}");

        let (admin_email, admin_password) = create_admin(&running).await;
        let admin_token = login(running.address, &admin_email, &admin_password).await;
        let update = format!(
            r#"{{"name":"Test User","role_id":"{}"}}"#,
            authkit::role::ADMIN
        );
        let promoted = send_with_token(
            running.address,
            "PUT",
            &format!("/api/users/{user_id}"),
            &update,
            Some(&admin_token),
        )
        .await;
        assert_eq!(promoted.split(' ').nth(1), Some("200"), "{promoted}");

        let allowed = send_with_token(
            running.address,
            "POST",
            "/api/products",
            PRODUCT,
            Some(&user_token),
        )
        .await;
        assert_eq!(allowed.split(' ').nth(1), Some("201"), "{allowed}");
        running.stop.send(()).unwrap();
        running.server.await.unwrap().unwrap();
    }

    #[sqlx::test(migrations = false)]
    async fn registration_otp_is_received_through_mailpit(pool: PgPool) {
        let mut config = config(&pool);
        config.auth.registration = authkit::Registration::OpenWithOtp;
        config.auth.password_reset_url = Some("http://localhost:3000/reset-password".to_owned());
        config.smtp = Some(SmtpOptions {
            host: "127.0.0.1".to_owned(),
            port: 11025,
            username: None,
            password: None,
            from: "Starter Kit <no-reply@example.test>".to_owned(),
            tls: authkit::SmtpTls::None,
            app_name: config.app_name.clone(),
        });
        let running = start(config).await;
        let email = format!("otp-{}@example.test", uuid::Uuid::new_v4());
        let request = format!(r#"{{"email":"{email}"}}"#);
        assert_eq!(
            status(running.address, "POST", "/api/auth/register/otp", &request).await,
            200
        );
        let otp = mailpit_otp(&test_url("TEST_MAILPIT_URL"), &email).await;
        let password = random_password();
        let registration = format!(
            r#"{{"name":"OTP User","email":"{email}","password":"{password}","otp":"{otp}"}}"#
        );
        let registered = send(running.address, "POST", "/api/auth/register", &registration).await;
        assert_eq!(registered.split(' ').nth(1), Some("201"), "{registered}");
        let token = login(running.address, &email, &password).await;
        assert!(!token.is_empty());
        running.stop.send(()).unwrap();
        running.server.await.unwrap().unwrap();
    }
}
