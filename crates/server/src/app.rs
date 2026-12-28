use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::Context;
use api::{HttpOptions, Readiness, Services};
use async_trait::async_trait;
use domain::product::{ProductRepository, ProductService};
use infra::database::{self, PgPool};
use infra::product::{CachedProductRepository, PgProductRepository};
use infra::redis::{self, ConnectionManager};
use tokio::net::TcpListener;
use tokio::sync::oneshot;
use tokio::time::Instant;

use crate::config::Config;

const READY_TIMEOUT: Duration = Duration::from_secs(2);

pub struct App {
    pool: PgPool,
    services: Services,
    http: HttpOptions,
    shutdown_delay: Duration,
    shutdown_timeout: Duration,
}

struct ServerReadiness {
    pool: PgPool,
    draining: Arc<AtomicBool>,
}

// Redis is left out on purpose: it is only a cache, so losing it must not take the service offline.
#[async_trait]
impl Readiness for ServerReadiness {
    async fn is_ready(&self) -> bool {
        if self.draining.load(Ordering::Relaxed) {
            return false;
        }
        tokio::time::timeout(READY_TIMEOUT, database::ping(&self.pool))
            .await
            .unwrap_or(false)
    }
}

impl App {
    pub async fn build(config: Config) -> anyhow::Result<Self> {
        let pool = database::connect(&config.database).await?;
        let redis = match &config.redis {
            Some(connection) => Some(redis::connect(connection).await?),
            None => None,
        };
        if config.run_migration {
            database::migrate(&pool).await?;
        }
        let services = Services {
            product: product_service(&pool, redis, &config),
        };
        Ok(Self {
            pool,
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
            draining: draining.clone(),
        };
        let router = api::router(self.services, &self.http, Arc::new(readiness));
        let (stop, stopped) = oneshot::channel::<()>();
        let server = axum::serve(listener, router).with_graceful_shutdown(async {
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
            self.pool.close().await;
            anyhow::Ok(())
        })
        .await
        .context("shutdown timed out")?
    }
}

fn product_service(
    pool: &PgPool,
    redis: Option<ConnectionManager>,
    config: &Config,
) -> Arc<ProductService> {
    let postgres = Arc::new(PgProductRepository::new(pool.clone()));
    let repository: Arc<dyn ProductRepository> = match redis {
        Some(redis) => Arc::new(CachedProductRepository::new(
            postgres,
            redis,
            &config.app_name,
            config.product_cache_ttl,
        )),
        None => postgres,
    };
    Arc::new(ProductService::new(repository))
}

pub async fn migrate_only(config: &Config) -> anyhow::Result<()> {
    let pool = database::connect(&config.database).await?;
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
        Config {
            app_name: format!("test-{}", uuid::Uuid::new_v4()),
            environment: Environment::Development,
            address: "127.0.0.1:0".parse().unwrap(),
            log_filter: "info".into(),
            database: DatabaseOptions {
                connection: DatabaseConnection::Url(format!("{server}/{name}")),
                max_connections: 2,
                acquire_timeout: Duration::from_secs(5),
            },
            redis: None,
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

    struct Running {
        address: SocketAddr,
        stop: oneshot::Sender<()>,
        server: JoinHandle<anyhow::Result<()>>,
    }

    async fn start(config: Config) -> Running {
        let app = App::build(config).await.unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (stop, stopped) = oneshot::channel();
        let shutdown = async {
            let _ = stopped.await;
        };
        let server = tokio::spawn(app.serve(listener, shutdown));
        Running {
            address,
            stop,
            server,
        }
    }

    async fn send(address: SocketAddr, method: &str, path: &str, body: &str) -> String {
        let mut stream = TcpStream::connect(address).await.unwrap();
        let length = body.len();
        let request = format!(
            "{method} {path} HTTP/1.1\r\nhost: test\r\nconnection: close\r\n\
             content-type: application/json\r\ncontent-length: {length}\r\n\r\n{body}"
        );
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).await.unwrap();
        response
    }

    async fn status(address: SocketAddr, method: &str, path: &str, body: &str) -> u16 {
        let response = send(address, method, path, body).await;
        response.split(' ').nth(1).unwrap().parse().unwrap()
    }

    #[sqlx::test(migrations = false)]
    async fn serves_drains_and_stops(pool: PgPool) {
        let running = start(config(&pool)).await;
        let address = running.address;
        assert_eq!(status(address, "POST", "/api/products", PRODUCT).await, 201);
        assert_eq!(status(address, "GET", "/api/products", "").await, 200);
        assert_eq!(status(address, "GET", "/readyz", "").await, 200);

        running.stop.send(()).unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(status(address, "GET", "/readyz", "").await, 503);
        assert_eq!(status(address, "GET", "/healthcheck", "").await, 200);

        running.server.await.unwrap().unwrap();
        assert!(TcpStream::connect(address).await.is_err());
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
        let mut stuck = TcpStream::connect(running.address).await.unwrap();
        stuck
            .write_all(
                b"POST /api/products HTTP/1.1\r\nhost: test\r\n\
                  content-type: application/json\r\ncontent-length: 10\r\n\r\n",
            )
            .await
            .unwrap();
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

    fn unreachable_redis() -> Option<RedisConnection> {
        Some(RedisConnection::Url("redis://127.0.0.1:1".into()))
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
    async fn products_are_cached_when_redis_is_configured(pool: PgPool) {
        let running = start(Config {
            redis: Some(RedisConnection::Url(test_url("TEST_REDIS_URL"))),
            ..config(&pool)
        })
        .await;
        let created = send(running.address, "POST", "/api/products", PRODUCT).await;
        let (_, rest) = created.split_once(r#""id":""#).unwrap();
        let path = format!("/api/products/{}", &rest[..36]);
        assert_eq!(status(running.address, "GET", &path, "").await, 200);
        // Removed behind the cache's back, so only Redis can still answer.
        sqlx::query("DELETE FROM products")
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(status(running.address, "GET", &path, "").await, 200);
    }
}
