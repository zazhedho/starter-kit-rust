use std::sync::Arc;

use authkit::{Kit, signed_in};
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

pub fn router(
    services: Services,
    kit: &Kit,
    options: &HttpOptions,
    readiness: Arc<dyn Readiness>,
) -> Router {
    let project_routes = Router::new()
        .nest("/products", product::routes(services.product))
        .route_layer(signed_in());
    let routes = Router::new()
        .nest("/api", kit.routes().merge(project_routes))
        .merge(health::routes(readiness));
    middleware::with_middleware(routes, kit.layer(), options)
}
