use async_trait::async_trait;
use uuid::Uuid;

use super::{Product, ProductError, ProductQuery, ValidProduct};
use crate::shared::Page;

#[async_trait]
pub trait ProductRepository: Send + Sync {
    async fn insert(&self, id: Uuid, product: &ValidProduct) -> Result<Product, ProductError>;
    async fn find(&self, id: Uuid) -> Result<Product, ProductError>;
    /// Newest first.
    async fn list(&self, query: &ProductQuery) -> Result<Page<Product>, ProductError>;
    async fn update(&self, id: Uuid, product: &ValidProduct) -> Result<Product, ProductError>;
    async fn delete(&self, id: Uuid) -> Result<(), ProductError>;
}
