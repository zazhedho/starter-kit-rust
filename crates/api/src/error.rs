use std::error::Error;
use std::iter::successors;

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use domain::shared::FieldError;

use crate::response::{ErrorDetail, failure, request_id};

pub(crate) enum ApiError {
    BadRequest(Vec<FieldError>),
    InvalidBody(&'static str),
    NotFound(&'static str),
    Conflict(FieldError),
    MethodNotAllowed,
    PayloadTooLarge,
    UnsupportedMediaType,
    Timeout,
    /// The cause is logged and never sent to the caller.
    Internal(Box<dyn Error + Send + Sync>),
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        match self {
            Self::BadRequest(errors) => {
                let details = errors.into_iter().map(ErrorDetail::from).collect();
                failure(StatusCode::BAD_REQUEST, "Invalid request", details)
            }
            Self::InvalidBody(detail) => plain(
                StatusCode::BAD_REQUEST,
                "Invalid request",
                "bad_request",
                detail,
            ),
            Self::NotFound(detail) => plain(
                StatusCode::NOT_FOUND,
                "Resource not found",
                "not_found",
                detail,
            ),
            Self::Conflict(error) => failure(
                StatusCode::CONFLICT,
                "The request conflicts with the current state of the resource",
                vec![error.into()],
            ),
            Self::MethodNotAllowed => plain(
                StatusCode::METHOD_NOT_ALLOWED,
                "Method not allowed",
                "method_not_allowed",
                "The route does not support this method",
            ),
            Self::PayloadTooLarge => plain(
                StatusCode::PAYLOAD_TOO_LARGE,
                "Request body too large",
                "payload_too_large",
                "The request body exceeds the size limit",
            ),
            Self::UnsupportedMediaType => plain(
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                "Unsupported media type",
                "unsupported_media_type",
                "Content-Type must be application/json",
            ),
            Self::Timeout => plain(
                StatusCode::SERVICE_UNAVAILABLE,
                "The service is unavailable",
                "service_unavailable",
                "The request took too long",
            ),
            Self::Internal(error) => {
                let id = request_id();
                tracing::error!(request_id = %id, error = chain(&*error), "request failed");
                plain(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Something went wrong",
                    "internal_server_error",
                    &format!("Contact support with log_id {id}"),
                )
            }
        }
    }
}

fn plain(status: StatusCode, message: &'static str, code: &'static str, detail: &str) -> Response {
    let detail = ErrorDetail {
        field: None,
        code,
        message: detail.to_owned(),
    };
    failure(status, message, vec![detail])
}

fn chain(error: &(dyn Error + 'static)) -> String {
    successors(Some(error), |&e| e.source())
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(": ")
}
