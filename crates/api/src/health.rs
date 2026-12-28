use std::sync::Arc;

use async_trait::async_trait;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use serde::Serialize;

pub(crate) const HEALTHCHECK: &str = "/healthcheck";
pub(crate) const READYZ: &str = "/readyz";

#[async_trait]
pub trait Readiness: Send + Sync {
    async fn is_ready(&self) -> bool;
}

#[derive(Serialize)]
struct Health {
    message: &'static str,
}

#[derive(Serialize)]
struct Ready {
    status: &'static str,
}

pub(crate) fn routes(readiness: Arc<dyn Readiness>) -> Router {
    Router::new()
        .route(HEALTHCHECK, get(healthcheck))
        .route(READYZ, get(readyz))
        .with_state(readiness)
}

async fn healthcheck() -> Json<Health> {
    Json(Health { message: "OK!!" })
}

async fn readyz(State(readiness): State<Arc<dyn Readiness>>) -> Response {
    let (code, status) = if readiness.is_ready().await {
        (StatusCode::OK, "ok")
    } else {
        (StatusCode::SERVICE_UNAVAILABLE, "unavailable")
    };
    (code, Json(Ready { status })).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{get, send};
    use serde_json::json;

    struct Fixed(bool);

    #[async_trait]
    impl Readiness for Fixed {
        async fn is_ready(&self) -> bool {
            self.0
        }
    }

    #[tokio::test]
    async fn healthcheck_does_not_ask_for_readiness() {
        let reply = send(&routes(Arc::new(Fixed(false))), get("/healthcheck")).await;
        assert_eq!(
            (reply.status.as_u16(), reply.body),
            (200, json!({"message": "OK!!"}))
        );
    }

    #[tokio::test]
    async fn readyz_follows_readiness() {
        let ready = send(&routes(Arc::new(Fixed(true))), get("/readyz")).await;
        assert_eq!(
            (ready.status.as_u16(), ready.body),
            (200, json!({"status": "ok"}))
        );
        let not_ready = send(&routes(Arc::new(Fixed(false))), get("/readyz")).await;
        assert_eq!(
            (not_ready.status.as_u16(), not_ready.body),
            (503, json!({"status": "unavailable"}))
        );
    }
}
