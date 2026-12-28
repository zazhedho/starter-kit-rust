use std::error::Error;

use crate::shared::FieldError;

#[derive(Debug, thiserror::Error)]
pub enum ProductError {
    #[error("product not found")]
    NotFound,
    #[error("sku is already used")]
    SkuTaken,
    #[error("product input is invalid")]
    Invalid(Vec<FieldError>),
    #[error("product repository failed")]
    Repository(#[source] Box<dyn Error + Send + Sync>),
}
