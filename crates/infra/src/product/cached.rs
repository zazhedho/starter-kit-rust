use std::error::Error;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use domain::product::{Product, ProductError, ProductQuery, ProductRepository, ValidProduct};
use domain::shared::Page;
use redis::AsyncCommands;
use redis::aio::ConnectionManager;
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use uuid::Uuid;

const OPERATION_TIMEOUT: Duration = Duration::from_millis(500);

type CacheResult<T> = Result<T, Box<dyn Error + Send + Sync>>;

struct Unavailable;

/// Caches `find` only. Redis failures are logged and never fail a request.
pub struct CachedProductRepository {
    inner: Arc<dyn ProductRepository>,
    redis: ConnectionManager,
    key_prefix: String,
    ttl: Duration,
    operation_timeout: Duration,
}

// Changing these fields needs a new version in the key prefix.
#[derive(Serialize, Deserialize)]
struct CachedProduct {
    id: Uuid,
    sku: String,
    name: String,
    price: i64,
    #[serde(with = "time::serde::rfc3339")]
    created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    updated_at: OffsetDateTime,
}

impl CachedProductRepository {
    pub fn new(
        inner: Arc<dyn ProductRepository>,
        redis: ConnectionManager,
        app_name: &str,
        ttl: Duration,
    ) -> Self {
        Self::with_operation_timeout(inner, redis, app_name, ttl, OPERATION_TIMEOUT)
    }

    fn with_operation_timeout(
        inner: Arc<dyn ProductRepository>,
        redis: ConnectionManager,
        app_name: &str,
        ttl: Duration,
        operation_timeout: Duration,
    ) -> Self {
        Self {
            inner,
            redis,
            key_prefix: format!("{app_name}:product:v1:"),
            ttl,
            operation_timeout,
        }
    }

    fn key(&self, id: Uuid) -> String {
        format!("{}{id}", self.key_prefix)
    }

    /// `Err` means Redis is unavailable, so the caller should not try to write either.
    async fn read(&self, id: Uuid) -> Result<Option<Product>, Unavailable> {
        let read = async { Ok(self.redis.clone().get(self.key(id)).await?) };
        let json: Option<String> = attempt(self.operation_timeout, "read", id, read)
            .await
            .ok_or(Unavailable)?;
        let Some(json) = json else {
            return Ok(None);
        };
        match serde_json::from_str::<CachedProduct>(&json) {
            Ok(cached) => Ok(Some(cached.into())),
            Err(error) => {
                tracing::warn!(%id, %error, "product cache entry is corrupt");
                Ok(None)
            }
        }
    }

    async fn write(&self, product: Product) {
        let id = product.id;
        let write = async {
            let json = serde_json::to_string(&CachedProduct::from(product))?;
            let ttl = self.ttl.as_secs();
            let () = self.redis.clone().set_ex(self.key(id), json, ttl).await?;
            Ok(())
        };
        attempt(self.operation_timeout, "write", id, write).await;
    }

    async fn evict(&self, id: Uuid) {
        let evict = async {
            let () = self.redis.clone().del(self.key(id)).await?;
            Ok(())
        };
        attempt(self.operation_timeout, "evict", id, evict).await;
    }
}

async fn attempt<T>(
    timeout: Duration,
    operation: &str,
    id: Uuid,
    work: impl Future<Output = CacheResult<T>>,
) -> Option<T> {
    let result = match tokio::time::timeout(timeout, work).await {
        Ok(result) => result,
        Err(elapsed) => Err(elapsed.into()),
    };
    result
        .inspect_err(|error| tracing::warn!(operation, %id, %error, "product cache failed"))
        .ok()
}

#[async_trait]
impl ProductRepository for CachedProductRepository {
    async fn insert(&self, id: Uuid, product: &ValidProduct) -> Result<Product, ProductError> {
        self.inner.insert(id, product).await
    }

    async fn find(&self, id: Uuid) -> Result<Product, ProductError> {
        let cached = self.read(id).await;
        if let Ok(Some(product)) = cached {
            return Ok(product);
        }
        let product = self.inner.find(id).await?;
        if cached.is_ok() {
            self.write(product.clone()).await;
        }
        Ok(product)
    }

    async fn list(&self, query: &ProductQuery) -> Result<Page<Product>, ProductError> {
        self.inner.list(query).await
    }

    async fn update(&self, id: Uuid, product: &ValidProduct) -> Result<Product, ProductError> {
        let updated = self.inner.update(id, product).await?;
        self.evict(id).await;
        Ok(updated)
    }

    async fn delete(&self, id: Uuid) -> Result<(), ProductError> {
        self.inner.delete(id).await?;
        self.evict(id).await;
        Ok(())
    }
}

impl From<CachedProduct> for Product {
    fn from(cached: CachedProduct) -> Self {
        Self {
            id: cached.id,
            sku: cached.sku,
            name: cached.name,
            price: cached.price,
            created_at: cached.created_at,
            updated_at: cached.updated_at,
        }
    }
}

impl From<Product> for CachedProduct {
    fn from(product: Product) -> Self {
        Self {
            id: product.id,
            sku: product.sku,
            name: product.name,
            price: product.price,
            created_at: product.created_at,
            updated_at: product.updated_at,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use domain::product::ProductInput;
    use domain::product::fake::FakeProductRepository;
    use domain::shared::PageRequest;
    use redis::aio::ConnectionManager;
    use redis::{AsyncCommands, Client};
    use tokio::net::{TcpListener, TcpStream};

    use super::*;

    fn redis_url() -> String {
        std::env::var("TEST_REDIS_URL").expect("TEST_REDIS_URL is set by `make test`")
    }

    fn lazy(url: &str) -> ConnectionManager {
        crate::redis::lazy_manager(Client::open(url).unwrap()).unwrap()
    }

    fn valid(sku: &str, price: i64) -> ValidProduct {
        ProductInput {
            sku: sku.into(),
            name: "Kopi".into(),
            price,
        }
        .validate()
        .unwrap()
    }

    struct Setup {
        inner: Arc<FakeProductRepository>,
        cached: CachedProductRepository,
        app: String,
    }

    // A new application name per test keeps parallel tests apart in one Redis.
    fn setup(url: &str) -> Setup {
        setup_with_timeout(url, Duration::from_secs(5))
    }

    fn setup_with_timeout(url: &str, operation_timeout: Duration) -> Setup {
        let inner = Arc::new(FakeProductRepository::new());
        let app = format!("test-{}", Uuid::now_v7());
        let ttl = Duration::from_secs(60);
        let cached = CachedProductRepository::with_operation_timeout(
            inner.clone(),
            lazy(url),
            &app,
            ttl,
            operation_timeout,
        );
        Setup { inner, cached, app }
    }

    async fn insert(setup: &Setup) -> Product {
        let id = Uuid::now_v7();
        setup.cached.insert(id, &valid("A", 1)).await.unwrap()
    }

    #[tokio::test]
    async fn find_is_served_from_the_cache() {
        let setup = setup(&redis_url());
        let product = insert(&setup).await;
        assert_eq!(setup.cached.find(product.id).await.unwrap(), product);
        setup
            .inner
            .update(product.id, &valid("A", 2))
            .await
            .unwrap();
        assert_eq!(setup.cached.find(product.id).await.unwrap(), product);
    }

    #[tokio::test]
    async fn entries_have_the_documented_key_and_a_ttl() {
        let setup = setup(&redis_url());
        let product = insert(&setup).await;
        setup.cached.find(product.id).await.unwrap();
        let key = format!("{}:product:v1:{}", setup.app, product.id);
        let ttl: i64 = lazy(&redis_url()).ttl(key).await.unwrap();
        assert!((1..=60).contains(&ttl), "ttl {ttl}");
    }

    #[tokio::test]
    async fn update_evicts_the_entry() {
        let setup = setup(&redis_url());
        let product = insert(&setup).await;
        setup.cached.find(product.id).await.unwrap();
        setup
            .cached
            .update(product.id, &valid("A", 2))
            .await
            .unwrap();
        assert_eq!(setup.cached.find(product.id).await.unwrap().price, 2);
    }

    #[tokio::test]
    async fn delete_evicts_the_entry() {
        let setup = setup(&redis_url());
        let product = insert(&setup).await;
        setup.cached.find(product.id).await.unwrap();
        setup.cached.delete(product.id).await.unwrap();
        let result = setup.cached.find(product.id).await;
        assert!(matches!(result, Err(ProductError::NotFound)));
    }

    #[tokio::test]
    async fn not_found_is_not_cached() {
        let setup = setup(&redis_url());
        let id = Uuid::now_v7();
        let missing = setup.cached.find(id).await;
        assert!(matches!(missing, Err(ProductError::NotFound)));
        setup.inner.insert(id, &valid("A", 1)).await.unwrap();
        assert!(setup.cached.find(id).await.is_ok());
    }

    #[tokio::test]
    async fn a_corrupt_entry_falls_back_and_is_replaced() {
        let setup = setup(&redis_url());
        let product = insert(&setup).await;
        let key = format!("{}:product:v1:{}", setup.app, product.id);
        let mut redis = lazy(&redis_url());
        let () = redis.set_ex(&key, "{", 60).await.unwrap();
        assert_eq!(setup.cached.find(product.id).await.unwrap(), product);
        let stored: String = redis.get(&key).await.unwrap();
        assert_ne!(stored, "{");
    }

    #[tokio::test]
    async fn list_is_not_cached() {
        let setup = setup(&redis_url());
        let query = || ProductQuery::new(PageRequest::new(1, 20).unwrap(), None).unwrap();
        assert_eq!(setup.cached.list(&query()).await.unwrap().total, 0);
        setup
            .inner
            .insert(Uuid::now_v7(), &valid("A", 1))
            .await
            .unwrap();
        assert_eq!(setup.cached.list(&query()).await.unwrap().total, 1);
    }

    #[tokio::test]
    async fn a_silent_redis_does_not_block_requests() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("redis://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            let mut open = Vec::new();
            while let Ok((stream, _)) = listener.accept().await {
                open.push(stream);
            }
        });
        let setup = setup_with_timeout(&url, OPERATION_TIMEOUT);
        let product = insert(&setup).await;
        let started = Instant::now();
        assert_eq!(setup.cached.find(product.id).await.unwrap(), product);
        // One timed-out read, and no second wait for a write.
        assert!(started.elapsed() < Duration::from_millis(900));
    }

    #[tokio::test]
    async fn everything_works_while_redis_is_down() {
        let setup = setup_with_timeout("redis://127.0.0.1:1", OPERATION_TIMEOUT);
        let product = insert(&setup).await;
        assert!(setup.cached.find(product.id).await.is_ok());
        let update = setup.cached.update(product.id, &valid("A", 2)).await;
        assert_eq!(update.unwrap().price, 2);
        assert!(setup.cached.delete(product.id).await.is_ok());
    }

    #[tokio::test]
    async fn the_cache_recovers_when_redis_returns() {
        let reserved = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = reserved.local_addr().unwrap();
        drop(reserved);
        let setup = setup(&format!("redis://{address}"));
        let product = insert(&setup).await;
        setup.cached.find(product.id).await.unwrap();

        let target = redis_url();
        let target = target
            .trim_start_matches("redis://")
            .split('/')
            .next()
            .unwrap()
            .to_owned();
        let listener = TcpListener::bind(address).await.unwrap();
        tokio::spawn(async move {
            while let Ok((mut client, _)) = listener.accept().await {
                let mut server = TcpStream::connect(&target).await.unwrap();
                tokio::spawn(async move {
                    let _ = tokio::io::copy_bidirectional(&mut client, &mut server).await;
                });
            }
        });

        let key = format!("{}:product:v1:{}", setup.app, product.id);
        let mut redis = lazy(&redis_url());
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            setup.cached.find(product.id).await.unwrap();
            if redis.exists::<_, bool>(&key).await.unwrap() {
                break;
            }
            assert!(Instant::now() < deadline, "the cache did not recover");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
}
