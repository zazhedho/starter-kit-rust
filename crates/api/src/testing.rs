use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use authkit::{Kit, Scope};
use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{HeaderMap, Request, StatusCode};
use domain::product::{ProductService, fake::FakeProductRepository};
use serde_json::Value;
use tower::ServiceExt;

use crate::{HttpOptions, Readiness, Services};

pub(crate) struct Reply {
    pub(crate) status: StatusCode,
    pub(crate) headers: HeaderMap,
    pub(crate) body: Value,
}

pub(crate) fn options() -> HttpOptions {
    HttpOptions {
        request_timeout: Duration::from_secs(5),
        max_body_bytes: 1024,
        cors_allowed_origins: Vec::new(),
    }
}

struct Ready;

#[async_trait]
impl Readiness for Ready {
    async fn is_ready(&self) -> bool {
        true
    }
}

/// Every module on an empty fake. A module's tests replace their own field, so they never name another module.
pub(crate) fn services() -> Services {
    Services {
        product: Arc::new(ProductService::new(Arc::new(FakeProductRepository::new()))),
    }
}

pub(crate) fn router(services: Services) -> Router {
    router_as(
        services,
        Some(Scope::for_test(&[
            ("products", "list"),
            ("products", "view"),
            ("products", "create"),
            ("products", "update"),
            ("products", "delete"),
        ])),
    )
}

pub(crate) fn router_as(services: Services, scope: Option<Scope>) -> Router {
    let kit = Kit::for_test(scope);
    crate::router(services, &kit, &options(), Arc::new(Ready))
}

pub(crate) async fn send(router: &Router, request: Request<Body>) -> Reply {
    let response = router.clone().oneshot(request).await.unwrap();
    let (parts, body) = response.into_parts();
    let bytes = to_bytes(body, usize::MAX).await.unwrap();
    Reply {
        status: parts.status,
        headers: parts.headers,
        body: serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    }
}

pub(crate) fn get(uri: &str) -> Request<Body> {
    request("GET", uri, "")
}

pub(crate) fn request(method: &str, uri: &str, json: &str) -> Request<Body> {
    Request::builder()
        .method(method)
        .uri(uri)
        .header("content-type", "application/json")
        .body(Body::from(json.to_owned()))
        .unwrap()
}

/// Checks everything that error responses have in common.
pub(crate) fn assert_error(reply: &Reply, status: u16, message: &str, code: &str) {
    assert_eq!(reply.status, status);
    assert_eq!(reply.body["code"], status);
    assert_eq!(reply.body["status"], false);
    assert_eq!(reply.body["message"], message);
    assert_eq!(reply.body["error"][0]["code"], code);
    assert!(reply.body.get("data").is_none());
    let request_id = reply.headers["x-request-id"].to_str().unwrap();
    assert_eq!(reply.body["log_id"], request_id);
}

#[cfg(test)]
mod tests {
    use axum::http::StatusCode;

    use super::{get, router_as, send, services};

    #[tokio::test]
    async fn health_routes_are_public_and_project_routes_require_sign_in() {
        let app = router_as(services(), None);
        assert_eq!(send(&app, get("/healthcheck")).await.status, StatusCode::OK);
        assert_eq!(send(&app, get("/readyz")).await.status, StatusCode::OK);
        assert_eq!(
            send(&app, get("/api/products")).await.status,
            StatusCode::UNAUTHORIZED
        );
    }
}
