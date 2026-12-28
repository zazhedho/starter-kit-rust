use domain::product::{Product, ProductInput, ProductQuery};
use domain::shared::{FieldError, PageRequest};
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use uuid::Uuid;

/// Fields are optional so that every missing one is reported, not just the first.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ProductRequest {
    sku: Option<String>,
    name: Option<String>,
    price: Option<i64>,
}

impl TryFrom<ProductRequest> for ProductInput {
    type Error = Vec<FieldError>;

    fn try_from(request: ProductRequest) -> Result<Self, Self::Error> {
        match (request.sku, request.name, request.price) {
            (Some(sku), Some(name), Some(price)) => Ok(Self { sku, name, price }),
            (sku, name, price) => {
                let missing = [
                    ("sku", sku.is_none()),
                    ("name", name.is_none()),
                    ("price", price.is_none()),
                ];
                let errors = missing.into_iter().filter(|(_, missing)| *missing);
                Err(errors.map(|(f, _)| FieldError::required(f)).collect())
            }
        }
    }
}

#[derive(Deserialize)]
pub(super) struct ListParams {
    page: Option<i64>,
    limit: Option<i64>,
    search: Option<String>,
}

impl TryFrom<ListParams> for ProductQuery {
    type Error = Vec<FieldError>;

    fn try_from(params: ListParams) -> Result<Self, Self::Error> {
        let page = PageRequest::new(
            params.page.unwrap_or(1),
            params.limit.unwrap_or(PageRequest::DEFAULT_LIMIT),
        )?;
        Self::new(page, params.search)
    }
}

#[derive(Serialize)]
pub(super) struct ProductResponse {
    id: Uuid,
    sku: String,
    name: String,
    price: i64,
    #[serde(with = "time::serde::rfc3339")]
    created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    updated_at: OffsetDateTime,
}

impl From<Product> for ProductResponse {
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
