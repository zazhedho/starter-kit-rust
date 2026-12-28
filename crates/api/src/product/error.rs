use domain::product::ProductError;
use domain::shared::FieldError;

use crate::error::ApiError;

impl From<ProductError> for ApiError {
    fn from(error: ProductError) -> Self {
        match error {
            ProductError::NotFound => Self::NotFound("Product not found"),
            ProductError::SkuTaken => Self::Conflict(FieldError {
                field: "sku",
                code: "conflict",
                message: "sku is already used".to_owned(),
            }),
            ProductError::Invalid(errors) => Self::BadRequest(errors),
            ProductError::Repository(source) => Self::Internal(source),
        }
    }
}
