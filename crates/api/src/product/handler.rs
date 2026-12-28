use std::sync::Arc;

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Response;
use domain::product::ProductService;
use uuid::Uuid;

use super::dto::{ListParams, ProductRequest, ProductResponse};
use crate::error::ApiError;
use crate::extract::{Json, Path, Query};
use crate::response::{paginated, success, success_empty};

type Service = State<Arc<ProductService>>;

pub(super) async fn create(
    State(service): Service,
    Json(request): Json<ProductRequest>,
) -> Result<Response, ApiError> {
    let input = request.try_into().map_err(ApiError::BadRequest)?;
    let product = service.create(input).await?;
    Ok(success(StatusCode::CREATED, ProductResponse::from(product)))
}

pub(super) async fn list(
    State(service): Service,
    Query(params): Query<ListParams>,
) -> Result<Response, ApiError> {
    let query = params.try_into().map_err(ApiError::BadRequest)?;
    let page = service.list(query).await?;
    Ok(paginated(page, ProductResponse::from))
}

pub(super) async fn get(
    State(service): Service,
    Path(id): Path<Uuid>,
) -> Result<Response, ApiError> {
    let product = service.get(id).await?;
    Ok(success(StatusCode::OK, ProductResponse::from(product)))
}

pub(super) async fn update(
    State(service): Service,
    Path(id): Path<Uuid>,
    Json(request): Json<ProductRequest>,
) -> Result<Response, ApiError> {
    let input = request.try_into().map_err(ApiError::BadRequest)?;
    let product = service.update(id, input).await?;
    Ok(success(StatusCode::OK, ProductResponse::from(product)))
}

pub(super) async fn delete(
    State(service): Service,
    Path(id): Path<Uuid>,
) -> Result<Response, ApiError> {
    service.delete(id).await?;
    Ok(success_empty())
}
