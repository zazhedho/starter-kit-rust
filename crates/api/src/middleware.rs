use std::any::Any;
use std::time::{Duration, Instant};

use authkit::AuthLayer;
use axum::Router;
use axum::extract::{DefaultBodyLimit, Request, State};
use axum::http::header::{AUTHORIZATION, CONTENT_TYPE};
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode};
use axum::middleware::{Next, from_fn, from_fn_with_state};
use axum::response::{IntoResponse, Response};
use tower_http::catch_panic::CatchPanicLayer;
use tower_http::cors::CorsLayer;
use uuid::Uuid;

use crate::error::ApiError;
use crate::health::{HEALTHCHECK, READYZ};
use crate::response::REQUEST_ID;

const REQUEST_ID_HEADER: HeaderName = HeaderName::from_static("x-request-id");

pub struct HttpOptions {
    pub request_timeout: Duration,
    pub max_body_bytes: usize,
    /// Empty turns CORS off.
    pub cors_allowed_origins: Vec<HeaderValue>,
}

/// Layers added later run earlier, so the request id covers every other layer.
pub(crate) fn with_middleware(routes: Router, auth: AuthLayer, options: &HttpOptions) -> Router {
    let router = routes
        .layer(auth)
        .fallback(async || ApiError::NotFound("The route does not exist"))
        .method_not_allowed_fallback(async || ApiError::MethodNotAllowed)
        .layer(DefaultBodyLimit::max(options.max_body_bytes))
        .layer(CatchPanicLayer::custom(panic_response))
        .layer(from_fn_with_state(options.request_timeout, timeout));
    let router = match cors(&options.cors_allowed_origins) {
        Some(cors) => router.layer(cors),
        None => router,
    };
    router.layer(from_fn(request_context))
}

fn cors(origins: &[HeaderValue]) -> Option<CorsLayer> {
    if origins.is_empty() {
        return None;
    }
    let layer = CorsLayer::new()
        .allow_origin(origins.to_vec())
        .allow_methods([Method::GET, Method::POST, Method::PUT, Method::DELETE])
        .allow_headers([AUTHORIZATION, CONTENT_TYPE, REQUEST_ID_HEADER])
        .expose_headers([REQUEST_ID_HEADER]);
    Some(layer)
}

fn panic_response(panic: Box<dyn Any + Send>) -> Response {
    let message = panic
        .downcast_ref::<&str>()
        .map(|s| (*s).to_owned())
        .or_else(|| panic.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "unknown panic".to_owned());
    ApiError::Internal(format!("handler panicked: {message}").into()).into_response()
}

async fn timeout(State(limit): State<Duration>, request: Request, next: Next) -> Response {
    tokio::time::timeout(limit, next.run(request))
        .await
        .unwrap_or_else(|_| ApiError::Timeout.into_response())
}

async fn request_context(mut request: Request, next: Next) -> Response {
    let id = incoming_id(request.headers()).unwrap_or_else(Uuid::new_v4);
    if let Ok(value) = HeaderValue::from_str(&id.to_string()) {
        request.headers_mut().insert(REQUEST_ID_HEADER, value);
    }
    let method = request.method().clone();
    let path = request.uri().path().to_owned();
    let started = Instant::now();

    let mut response = REQUEST_ID.scope(id, next.run(request)).await;

    if let Ok(value) = HeaderValue::from_str(&id.to_string()) {
        response.headers_mut().insert(REQUEST_ID_HEADER, value);
    }
    log(id, &method, &path, response.status(), started.elapsed());
    response
}

fn incoming_id(headers: &HeaderMap) -> Option<Uuid> {
    let value = headers.get(REQUEST_ID_HEADER)?.to_str().ok()?;
    Uuid::parse_str(value).ok()
}

// The query string is left out: it can hold personal data.
fn log(id: Uuid, method: &Method, path: &str, status: StatusCode, elapsed: Duration) {
    let status_code = status.as_u16();
    // JSON logs write u128 as text.
    let duration_ms = u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX);
    macro_rules! request_event {
        ($level:ident) => {
            tracing::$level!(request_id = %id, %method, path, status = status_code, duration_ms, "request")
        };
    }
    if status.is_server_error() {
        request_event!(error);
    } else if status.is_client_error() {
        request_event!(warn);
    } else if path == HEALTHCHECK || path == READYZ {
        request_event!(debug);
    } else {
        request_event!(info);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::extract::{Json, Path, Query};
    use crate::testing::{assert_error, get, options, request, send};
    use authkit::Kit;
    use axum::body::Body;
    use axum::routing;
    use serde::Deserialize;

    const ID: &str = "0b8f6c1e-4f0a-4c63-9d3c-0c5a2f1f7a11";

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    #[allow(dead_code)]
    struct Input {
        count: i64,
    }

    fn app(options: &HttpOptions) -> Router {
        let routes = Router::new()
            .route("/", routing::get(async || crate::response::success_empty()))
            .route(
                "/request-id",
                routing::get(async |headers: HeaderMap| {
                    axum::Json(serde_json::json!({
                        "request_id": headers
                            .get(REQUEST_ID_HEADER)
                            .and_then(|value| value.to_str().ok())
                            .unwrap_or_default()
                    }))
                }),
            )
            .route("/json", routing::post(async |_: Json<Input>| "ok"))
            .route("/query", routing::get(async |_: Query<Input>| "ok"))
            .route("/path/{id}", routing::get(async |_: Path<Uuid>| "ok"))
            .route(
                "/slow",
                routing::get(async || tokio::time::sleep(Duration::from_secs(60)).await),
            )
            .route("/panic", routing::get(panics))
            .route(
                "/internal",
                routing::get(async || ApiError::Internal("s3cret".into())),
            );
        with_middleware(routes, Kit::for_test(None).layer(), options)
    }

    async fn panics() {
        panic!("s3cret");
    }

    #[tokio::test]
    async fn a_uuid_request_id_is_kept() {
        let mut request = get("/");
        request
            .headers_mut()
            .insert("x-request-id", ID.parse().unwrap());
        let reply = send(&app(&options()), request).await;
        assert_eq!(reply.headers["x-request-id"], ID);
        assert_eq!(reply.body["log_id"], ID);
    }

    #[tokio::test]
    async fn any_other_request_id_is_replaced() {
        let mut request = get("/");
        request
            .headers_mut()
            .insert("x-request-id", "x".parse().unwrap());
        let reply = send(&app(&options()), request).await;
        let id = reply.headers["x-request-id"].to_str().unwrap();
        assert!(Uuid::parse_str(id).is_ok());
        assert_eq!(reply.body["log_id"], id);
    }

    #[tokio::test]
    async fn normalized_request_id_reaches_the_handler() {
        for incoming in [None, Some(ID), Some("invalid")] {
            let mut request = get("/request-id");
            if let Some(incoming) = incoming {
                request
                    .headers_mut()
                    .insert("x-request-id", incoming.parse().unwrap());
            }
            let reply = send(&app(&options()), request).await;
            let id = reply.headers["x-request-id"].to_str().unwrap();
            assert!(Uuid::parse_str(id).is_ok());
            assert_eq!(reply.body["request_id"], id);
            if incoming == Some(ID) {
                assert_eq!(id, ID);
            }
        }
    }

    #[tokio::test]
    async fn routing_errors_use_the_envelope() {
        let app = app(&options());
        let reply = send(&app, get("/missing")).await;
        assert_error(&reply, 404, "Resource not found", "not_found");
        let reply = send(&app, request("DELETE", "/json", "")).await;
        assert_error(&reply, 405, "Method not allowed", "method_not_allowed");
        assert_eq!(reply.headers["allow"], "POST");
    }

    #[tokio::test]
    async fn unreadable_input_is_a_bad_request() {
        let app = app(&options());
        for request in [
            request("POST", "/json", "{"),
            request("POST", "/json", ""),
            request("POST", "/json", r#"{"count":"1"}"#),
            request("POST", "/json", r#"{"count":1,"other":2}"#),
            get("/query?count=x"),
            get("/path/x"),
        ] {
            let reply = send(&app, request).await;
            assert_error(&reply, 400, "Invalid request", "bad_request");
            assert!(reply.body["error"][0].get("field").is_none());
        }
    }

    #[tokio::test]
    async fn json_needs_its_content_type() {
        let mut request = request("POST", "/json", r#"{"count":1}"#);
        request.headers_mut().remove("content-type");
        let reply = send(&app(&options()), request).await;
        let message = "Unsupported media type";
        assert_error(&reply, 415, message, "unsupported_media_type");
    }

    #[tokio::test]
    async fn large_bodies_are_rejected() {
        let app = app(&options());
        let json = format!(r#"{{"count":1{}}}"#, " ".repeat(1024));
        let reply = send(&app, request("POST", "/json", &json)).await;
        assert_error(&reply, 413, "Request body too large", "payload_too_large");
    }

    #[tokio::test]
    async fn slow_handlers_time_out() {
        let options = HttpOptions {
            request_timeout: Duration::from_millis(20),
            ..options()
        };
        let reply = send(&app(&options), get("/slow")).await;
        let message = "The service is unavailable";
        assert_error(&reply, 503, message, "service_unavailable");
    }

    #[tokio::test]
    async fn internal_details_stay_in_the_log() {
        let app = app(&options());
        for uri in ["/panic", "/internal"] {
            let reply = send(&app, get(uri)).await;
            let message = "Something went wrong";
            assert_error(&reply, 500, message, "internal_server_error");
            assert!(!reply.body.to_string().contains("s3cret"));
        }
    }

    fn from_origin(method: &str, origin: &str) -> axum::extract::Request {
        axum::http::Request::builder()
            .method(method)
            .uri("/")
            .header("origin", origin)
            .header("access-control-request-method", "GET")
            .header("access-control-request-headers", "authorization")
            .body(Body::empty())
            .unwrap()
    }

    #[tokio::test]
    async fn cors_is_off_by_default() {
        let reply = send(&app(&options()), from_origin("GET", "https://a.test")).await;
        assert!(!reply.headers.contains_key("access-control-allow-origin"));
    }

    #[tokio::test]
    async fn cors_allows_only_listed_origins() {
        let options = HttpOptions {
            cors_allowed_origins: vec![HeaderValue::from_static("https://a.test")],
            ..options()
        };
        let app = app(&options);
        for method in ["GET", "OPTIONS"] {
            let reply = send(&app, from_origin(method, "https://a.test")).await;
            assert_eq!(reply.status, 200);
            assert_eq!(
                reply.headers["access-control-allow-origin"],
                "https://a.test"
            );
            if method == "OPTIONS" {
                assert!(
                    reply.headers["access-control-allow-headers"]
                        .to_str()
                        .unwrap()
                        .to_ascii_lowercase()
                        .contains("authorization")
                );
            }
            let reply = send(&app, from_origin(method, "https://b.test")).await;
            assert!(!reply.headers.contains_key("access-control-allow-origin"));
        }
    }
}
