mod entity;
mod error;
mod repository;
mod service;

#[cfg(any(test, feature = "testing"))]
pub mod fake;

pub use entity::{Product, ProductInput, ProductQuery, ValidProduct};
pub use error::ProductError;
pub use repository::ProductRepository;
pub use service::ProductService;
