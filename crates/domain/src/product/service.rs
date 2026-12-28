use std::sync::Arc;

use uuid::Uuid;

use super::{Product, ProductError, ProductInput, ProductQuery, ProductRepository};
use crate::shared::Page;

pub struct ProductService {
    repository: Arc<dyn ProductRepository>,
}

impl ProductService {
    pub fn new(repository: Arc<dyn ProductRepository>) -> Self {
        Self { repository }
    }

    pub async fn create(&self, input: ProductInput) -> Result<Product, ProductError> {
        let product = input.validate().map_err(ProductError::Invalid)?;
        self.repository.insert(Uuid::now_v7(), &product).await
    }

    pub async fn get(&self, id: Uuid) -> Result<Product, ProductError> {
        self.repository.find(id).await
    }

    pub async fn list(&self, query: ProductQuery) -> Result<Page<Product>, ProductError> {
        self.repository.list(&query).await
    }

    pub async fn update(&self, id: Uuid, input: ProductInput) -> Result<Product, ProductError> {
        let product = input.validate().map_err(ProductError::Invalid)?;
        self.repository.update(id, &product).await
    }

    pub async fn delete(&self, id: Uuid) -> Result<(), ProductError> {
        self.repository.delete(id).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::product::fake::FakeProductRepository;
    use crate::shared::PageRequest;

    fn service() -> ProductService {
        ProductService::new(Arc::new(FakeProductRepository::new()))
    }

    fn input(sku: &str) -> ProductInput {
        ProductInput {
            sku: sku.into(),
            name: "Kopi".into(),
            price: 15_000,
        }
    }

    fn everything() -> ProductQuery {
        ProductQuery::new(PageRequest::new(1, 20).unwrap(), None).unwrap()
    }

    #[tokio::test]
    async fn create_assigns_a_v7_id() {
        let product = service().create(input("abc")).await.unwrap();
        assert_eq!(product.id.get_version_num(), 7);
        assert_eq!(product.sku, "ABC");
    }

    #[tokio::test]
    async fn create_rejects_invalid_input_without_storing_it() {
        let service = service();
        let result = service.create(input("")).await;
        assert!(matches!(result, Err(ProductError::Invalid(_))));
        assert_eq!(service.list(everything()).await.unwrap().total, 0);
    }

    #[tokio::test]
    async fn create_with_a_used_sku_is_taken() {
        let service = service();
        service.create(input("abc")).await.unwrap();
        let result = service.create(input("ABC")).await;
        assert!(matches!(result, Err(ProductError::SkuTaken)));
    }

    #[tokio::test]
    async fn update_may_keep_its_own_sku() {
        let service = service();
        let product = service.create(input("abc")).await.unwrap();
        let change = ProductInput {
            price: 1,
            ..input("abc")
        };
        assert_eq!(service.update(product.id, change).await.unwrap().price, 1);
    }

    #[tokio::test]
    async fn update_to_another_products_sku_is_taken() {
        let service = service();
        service.create(input("abc")).await.unwrap();
        let other = service.create(input("xyz")).await.unwrap();
        let result = service.update(other.id, input("abc")).await;
        assert!(matches!(result, Err(ProductError::SkuTaken)));
    }

    #[tokio::test]
    async fn update_rejects_invalid_input() {
        let service = service();
        let product = service.create(input("abc")).await.unwrap();
        let result = service.update(product.id, input("")).await;
        assert!(matches!(result, Err(ProductError::Invalid(_))));
    }

    #[tokio::test]
    async fn missing_products_are_not_found() {
        let service = service();
        let id = Uuid::now_v7();
        assert!(matches!(service.get(id).await, Err(ProductError::NotFound)));
        let update = service.update(id, input("abc")).await;
        assert!(matches!(update, Err(ProductError::NotFound)));
        let delete = service.delete(id).await;
        assert!(matches!(delete, Err(ProductError::NotFound)));
    }

    #[tokio::test]
    async fn deleted_products_are_gone() {
        let service = service();
        let product = service.create(input("abc")).await.unwrap();
        service.delete(product.id).await.unwrap();
        let result = service.get(product.id).await;
        assert!(matches!(result, Err(ProductError::NotFound)));
    }

    #[tokio::test]
    async fn repository_failures_are_propagated() {
        let service = ProductService::new(Arc::new(FakeProductRepository::failing()));
        let result = service.create(input("abc")).await;
        assert!(matches!(result, Err(ProductError::Repository(_))));
    }
}
