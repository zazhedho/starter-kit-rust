use std::sync::Arc;

use axum::Router;
use domain::product::ProductService;

mod error;
mod extract;
mod health;
mod middleware;
mod product;
mod response;

#[cfg(test)]
mod testing;

pub use axum::http::HeaderValue;
pub use health::Readiness;
pub use middleware::HttpOptions;

/// One field per module.
pub struct Services {
    pub product: Arc<ProductService>,
}

pub fn router(services: Services, options: &HttpOptions, readiness: Arc<dyn Readiness>) -> Router {
    let routes = Router::new()
        .nest("/api/products", product::routes(services.product))
        .merge(health::routes(readiness));
    middleware::with_middleware(routes, options)
}
