use std::sync::{Mutex, MutexGuard, PoisonError};

use async_trait::async_trait;
use time::OffsetDateTime;
use uuid::Uuid;

use super::{Product, ProductError, ProductQuery, ProductRepository, ValidProduct};
use crate::shared::Page;

#[derive(Default)]
pub struct FakeProductRepository {
    products: Mutex<Vec<Product>>,
    failing: bool,
}

impl FakeProductRepository {
    pub fn new() -> Self {
        Self::default()
    }

    /// Every operation returns `ProductError::Repository`.
    pub fn failing() -> Self {
        Self {
            failing: true,
            ..Self::default()
        }
    }

    fn products(&self) -> Result<MutexGuard<'_, Vec<Product>>, ProductError> {
        if self.failing {
            return Err(ProductError::Repository("fake failure".into()));
        }
        Ok(self.products.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

fn sku_taken(products: &[Product], id: Uuid, sku: &str) -> bool {
    products.iter().any(|p| p.sku == sku && p.id != id)
}

#[async_trait]
impl ProductRepository for FakeProductRepository {
    async fn insert(&self, id: Uuid, product: &ValidProduct) -> Result<Product, ProductError> {
        let mut products = self.products()?;
        if sku_taken(&products, id, product.sku()) {
            return Err(ProductError::SkuTaken);
        }
        let now = OffsetDateTime::now_utc();
        let stored = Product {
            id,
            sku: product.sku().to_owned(),
            name: product.name().to_owned(),
            price: product.price(),
            created_at: now,
            updated_at: now,
        };
        products.push(stored.clone());
        Ok(stored)
    }

    async fn find(&self, id: Uuid) -> Result<Product, ProductError> {
        self.products()?
            .iter()
            .find(|p| p.id == id)
            .cloned()
            .ok_or(ProductError::NotFound)
    }

    async fn list(&self, query: &ProductQuery) -> Result<Page<Product>, ProductError> {
        let search = query.search().unwrap_or_default().to_lowercase();
        let matches = |text: &str| text.to_lowercase().contains(&search);
        let mut found: Vec<_> = self
            .products()?
            .iter()
            .filter(|p| matches(&p.sku) || matches(&p.name))
            .cloned()
            .collect();
        found.sort_by_key(|p| std::cmp::Reverse((p.created_at, p.id)));

        let request = query.page();
        let total = i64::try_from(found.len()).unwrap_or(i64::MAX);
        let skip = usize::try_from(request.offset()).unwrap_or(usize::MAX);
        let take = usize::try_from(request.limit()).unwrap_or(usize::MAX);
        let items = found.into_iter().skip(skip).take(take).collect();
        Ok(Page {
            items,
            total,
            request,
        })
    }

    async fn update(&self, id: Uuid, product: &ValidProduct) -> Result<Product, ProductError> {
        let mut products = self.products()?;
        if !products.iter().any(|p| p.id == id) {
            return Err(ProductError::NotFound);
        }
        if sku_taken(&products, id, product.sku()) {
            return Err(ProductError::SkuTaken);
        }
        let stored = products
            .iter_mut()
            .find(|p| p.id == id)
            .ok_or(ProductError::NotFound)?;
        product.sku().clone_into(&mut stored.sku);
        product.name().clone_into(&mut stored.name);
        stored.price = product.price();
        stored.updated_at = OffsetDateTime::now_utc();
        Ok(stored.clone())
    }

    async fn delete(&self, id: Uuid) -> Result<(), ProductError> {
        let mut products = self.products()?;
        let index = products
            .iter()
            .position(|p| p.id == id)
            .ok_or(ProductError::NotFound)?;
        products.remove(index);
        Ok(())
    }
}
