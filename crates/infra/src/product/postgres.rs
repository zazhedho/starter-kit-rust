use async_trait::async_trait;
use domain::product::{Product, ProductError, ProductQuery, ProductRepository, ValidProduct};
use domain::shared::Page;
use sqlx::PgPool;
use uuid::Uuid;

pub struct PgProductRepository {
    pool: PgPool,
}

impl PgProductRepository {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

#[async_trait]
impl ProductRepository for PgProductRepository {
    async fn insert(&self, id: Uuid, product: &ValidProduct) -> Result<Product, ProductError> {
        sqlx::query_as!(
            Product,
            "INSERT INTO products (id, sku, name, price)
             VALUES ($1, $2, $3, $4)
             RETURNING id, sku, name, price, created_at, updated_at",
            id,
            product.sku(),
            product.name(),
            product.price(),
        )
        .fetch_one(&self.pool)
        .await
        .map_err(product_error)
    }

    async fn find(&self, id: Uuid) -> Result<Product, ProductError> {
        sqlx::query_as!(
            Product,
            "SELECT id, sku, name, price, created_at, updated_at
             FROM products
             WHERE id = $1",
            id,
        )
        .fetch_one(&self.pool)
        .await
        .map_err(product_error)
    }

    async fn list(&self, query: &ProductQuery) -> Result<Page<Product>, ProductError> {
        let request = query.page();
        let pattern = query.search().map(contains_pattern);
        let items = sqlx::query_as!(
            Product,
            "SELECT id, sku, name, price, created_at, updated_at
             FROM products
             WHERE $1::text IS NULL OR sku ILIKE $1 OR name ILIKE $1
             ORDER BY created_at DESC, id DESC
             LIMIT $2 OFFSET $3",
            pattern,
            request.limit(),
            request.offset(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(product_error)?;
        let total = sqlx::query_scalar!(
            r#"SELECT count(*) AS "count!"
             FROM products
             WHERE $1::text IS NULL OR sku ILIKE $1 OR name ILIKE $1"#,
            pattern,
        )
        .fetch_one(&self.pool)
        .await
        .map_err(product_error)?;
        Ok(Page {
            items,
            total,
            request,
        })
    }

    async fn update(&self, id: Uuid, product: &ValidProduct) -> Result<Product, ProductError> {
        sqlx::query_as!(
            Product,
            "UPDATE products
             SET sku = $2, name = $3, price = $4, updated_at = now()
             WHERE id = $1
             RETURNING id, sku, name, price, created_at, updated_at",
            id,
            product.sku(),
            product.name(),
            product.price(),
        )
        .fetch_one(&self.pool)
        .await
        .map_err(product_error)
    }

    async fn delete(&self, id: Uuid) -> Result<(), ProductError> {
        let result = sqlx::query!("DELETE FROM products WHERE id = $1", id)
            .execute(&self.pool)
            .await
            .map_err(product_error)?;
        if result.rows_affected() == 0 {
            return Err(ProductError::NotFound);
        }
        Ok(())
    }
}

fn product_error(error: sqlx::Error) -> ProductError {
    match &error {
        sqlx::Error::RowNotFound => ProductError::NotFound,
        sqlx::Error::Database(e) if e.constraint() == Some("products_sku_key") => {
            ProductError::SkuTaken
        }
        _ => ProductError::Repository(Box::new(error)),
    }
}

fn contains_pattern(search: &str) -> String {
    let escaped = search
        .replace('\\', r"\\")
        .replace('%', r"\%")
        .replace('_', r"\_");
    format!("%{escaped}%")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::database::migrate_for_test;
    use domain::product::ProductInput;
    use domain::shared::PageRequest;

    fn valid(sku: &str, name: &str, price: i64) -> ValidProduct {
        ProductInput {
            sku: sku.into(),
            name: name.into(),
            price,
        }
        .validate()
        .unwrap()
    }

    fn query(page: i64, limit: i64, search: Option<&str>) -> ProductQuery {
        let page = PageRequest::new(page, limit).unwrap();
        ProductQuery::new(page, search.map(Into::into)).unwrap()
    }

    async fn insert(repository: &PgProductRepository, sku: &str, name: &str) -> Product {
        repository
            .insert(Uuid::now_v7(), &valid(sku, name, 1))
            .await
            .unwrap()
    }

    #[sqlx::test(migrations = false)]
    async fn insert_then_find_returns_the_same_product(pool: PgPool) {
        migrate_for_test(&pool).await;
        let repository = PgProductRepository::new(pool);
        let id = Uuid::now_v7();
        let product = repository
            .insert(id, &valid("abc", "Kopi", 15_000))
            .await
            .unwrap();
        assert_eq!(
            (product.id, &*product.sku, &*product.name, product.price),
            (id, "ABC", "Kopi", 15_000)
        );
        assert_eq!(repository.find(id).await.unwrap(), product);
    }

    #[sqlx::test(migrations = false)]
    async fn concurrent_inserts_with_one_sku_store_one_product(pool: PgPool) {
        migrate_for_test(&pool).await;
        let repository = PgProductRepository::new(pool);
        let product = valid("abc", "Kopi", 1);
        let (first, second) = tokio::join!(
            repository.insert(Uuid::now_v7(), &product),
            repository.insert(Uuid::now_v7(), &product),
        );
        let (stored, rejected) = if first.is_ok() {
            (first, second)
        } else {
            (second, first)
        };
        assert!(stored.is_ok());
        assert!(matches!(rejected, Err(ProductError::SkuTaken)));
    }

    #[sqlx::test(migrations = false)]
    async fn update_changes_the_fields_and_updated_at(pool: PgPool) {
        migrate_for_test(&pool).await;
        let repository = PgProductRepository::new(pool);
        let before = insert(&repository, "abc", "Kopi").await;
        let after = repository
            .update(before.id, &valid("abc", "Teh", 2))
            .await
            .unwrap();
        assert_eq!((&*after.name, after.price), ("Teh", 2));
        assert_eq!(after.created_at, before.created_at);
        assert!(after.updated_at > before.updated_at);
        assert_eq!(repository.find(before.id).await.unwrap(), after);
    }

    #[sqlx::test(migrations = false)]
    async fn update_to_another_products_sku_is_taken(pool: PgPool) {
        migrate_for_test(&pool).await;
        let repository = PgProductRepository::new(pool);
        insert(&repository, "abc", "Kopi").await;
        let other = insert(&repository, "xyz", "Teh").await;
        let result = repository.update(other.id, &valid("abc", "Teh", 1)).await;
        assert!(matches!(result, Err(ProductError::SkuTaken)));
    }

    #[sqlx::test(migrations = false)]
    async fn delete_removes_the_product(pool: PgPool) {
        migrate_for_test(&pool).await;
        let repository = PgProductRepository::new(pool);
        let product = insert(&repository, "abc", "Kopi").await;
        repository.delete(product.id).await.unwrap();
        let result = repository.find(product.id).await;
        assert!(matches!(result, Err(ProductError::NotFound)));
    }

    #[sqlx::test(migrations = false)]
    async fn missing_rows_are_not_found(pool: PgPool) {
        migrate_for_test(&pool).await;
        let repository = PgProductRepository::new(pool);
        let id = Uuid::now_v7();
        let find = repository.find(id).await;
        assert!(matches!(find, Err(ProductError::NotFound)));
        let update = repository.update(id, &valid("abc", "Kopi", 1)).await;
        assert!(matches!(update, Err(ProductError::NotFound)));
        let delete = repository.delete(id).await;
        assert!(matches!(delete, Err(ProductError::NotFound)));
    }

    #[sqlx::test(migrations = false)]
    async fn list_is_newest_first_and_paged(pool: PgPool) {
        migrate_for_test(&pool).await;
        let repository = PgProductRepository::new(pool);
        for sku in ["A", "B", "C"] {
            insert(&repository, sku, "Kopi").await;
        }
        let skus = |page: &Page<Product>| -> Vec<String> {
            page.items.iter().map(|p| p.sku.clone()).collect()
        };

        let first = repository.list(&query(1, 2, None)).await.unwrap();
        assert_eq!(
            (skus(&first), first.total),
            (vec!["C".into(), "B".into()], 3)
        );
        let second = repository.list(&query(2, 2, None)).await.unwrap();
        assert_eq!((skus(&second), second.total), (vec!["A".into()], 3));
        let past_the_end = repository.list(&query(9, 2, None)).await.unwrap();
        assert_eq!((past_the_end.items.len(), past_the_end.total), (0, 3));
    }

    #[sqlx::test(migrations = false)]
    async fn search_ignores_case_and_covers_sku_and_name(pool: PgPool) {
        migrate_for_test(&pool).await;
        let repository = PgProductRepository::new(pool);
        insert(&repository, "KP-1", "Arabika").await;
        insert(&repository, "TH-1", "Teh kp").await;
        insert(&repository, "SU-1", "Susu").await;
        let found = repository.list(&query(1, 20, Some("kP"))).await.unwrap();
        assert_eq!((found.items.len(), found.total), (2, 2));
    }

    #[sqlx::test(migrations = false)]
    async fn search_treats_wildcards_as_text(pool: PgPool) {
        migrate_for_test(&pool).await;
        let repository = PgProductRepository::new(pool);
        for (sku, name) in [
            ("A", "100% kopi"),
            ("B", "a_b"),
            ("C", r"c\d"),
            ("D", "polos"),
        ] {
            insert(&repository, sku, name).await;
        }
        for (search, sku) in [("%", "A"), ("_", "B"), (r"\", "C")] {
            let found = repository.list(&query(1, 20, Some(search))).await.unwrap();
            let skus: Vec<_> = found.items.iter().map(|p| &*p.sku).collect();
            assert_eq!(skus, [sku], "search {search}");
        }
    }

    #[sqlx::test(migrations = false)]
    async fn a_closed_pool_is_a_repository_error(pool: PgPool) {
        migrate_for_test(&pool).await;
        let repository = PgProductRepository::new(pool.clone());
        pool.close().await;
        let result = repository.find(Uuid::now_v7()).await;
        assert!(matches!(result, Err(ProductError::Repository(_))));
    }
}
