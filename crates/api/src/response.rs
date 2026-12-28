use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use domain::shared::{FieldError, Page};
use serde::Serialize;
use uuid::Uuid;

const SUCCESS: &str = "success";

tokio::task_local! {
    /// Set for the whole request, so any response can carry the id without passing it around.
    pub(crate) static REQUEST_ID: Uuid;
}

pub(crate) fn request_id() -> Uuid {
    REQUEST_ID.try_with(|id| *id).unwrap_or_default()
}

#[derive(Serialize)]
pub(crate) struct ErrorDetail {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) field: Option<&'static str>,
    pub(crate) code: &'static str,
    pub(crate) message: String,
}

impl From<FieldError> for ErrorDetail {
    fn from(error: FieldError) -> Self {
        Self {
            field: Some(error.field),
            code: error.code,
            message: error.message,
        }
    }
}

#[derive(Serialize)]
struct Envelope<T> {
    log_id: Uuid,
    code: u16,
    status: bool,
    message: &'static str,
    #[serde(flatten, skip_serializing_if = "Option::is_none")]
    pagination: Option<Pagination>,
    #[serde(skip_serializing_if = "Option::is_none")]
    data: Option<T>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    error: Vec<ErrorDetail>,
}

#[derive(Serialize)]
struct Pagination {
    total_data: i64,
    total_pages: i64,
    current_page: i64,
    next_page: bool,
    prev_page: bool,
    limit: i64,
}

pub(crate) fn success<T: Serialize>(status: StatusCode, data: T) -> Response {
    respond(status, SUCCESS, None, Some(data), Vec::new())
}

pub(crate) fn success_empty() -> Response {
    respond(StatusCode::OK, SUCCESS, None, None::<()>, Vec::new())
}

pub(crate) fn paginated<T, U: Serialize>(page: Page<T>, map: impl Fn(T) -> U) -> Response {
    let (current_page, limit) = (page.request.page(), page.request.limit());
    let total_pages = (page.total + limit - 1) / limit;
    let pagination = Pagination {
        total_data: page.total,
        total_pages,
        current_page,
        next_page: current_page < total_pages,
        prev_page: current_page > 1,
        limit,
    };
    let data: Vec<U> = page.items.into_iter().map(map).collect();
    respond(
        StatusCode::OK,
        SUCCESS,
        Some(pagination),
        Some(data),
        Vec::new(),
    )
}

pub(crate) fn failure(
    status: StatusCode,
    message: &'static str,
    error: Vec<ErrorDetail>,
) -> Response {
    respond(status, message, None, None::<()>, error)
}

fn respond<T: Serialize>(
    status: StatusCode,
    message: &'static str,
    pagination: Option<Pagination>,
    data: Option<T>,
    error: Vec<ErrorDetail>,
) -> Response {
    let envelope = Envelope {
        log_id: request_id(),
        code: status.as_u16(),
        status: status.is_success(),
        message,
        pagination,
        data,
        error,
    };
    (status, Json(envelope)).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{get, send};
    use axum::Router;
    use domain::shared::PageRequest;
    use serde_json::{Value, json};

    async fn body(respond: fn() -> Response) -> Value {
        let router = Router::new().route("/", axum::routing::get(move || async move { respond() }));
        let mut body = send(&router, get("/")).await.body;
        body.as_object_mut().unwrap().remove("log_id").unwrap();
        body
    }

    fn page(page: i64, items: Vec<i64>) -> Response {
        let request = PageRequest::new(page, 2).unwrap();
        let page = Page {
            items,
            total: 3,
            request,
        };
        paginated(page, |item| item * 10)
    }

    #[tokio::test]
    async fn success_envelope() {
        let expected = json!({"code": 201, "status": true, "message": "success", "data": {"a": 1}});
        assert_eq!(
            body(|| success(StatusCode::CREATED, json!({"a": 1}))).await,
            expected
        );
    }

    #[tokio::test]
    async fn success_without_data_omits_the_field() {
        let expected = json!({"code": 200, "status": true, "message": "success"});
        assert_eq!(body(success_empty).await, expected);
    }

    #[tokio::test]
    async fn first_page() {
        let expected = json!({
            "code": 200, "status": true, "message": "success",
            "total_data": 3, "total_pages": 2, "current_page": 1,
            "next_page": true, "prev_page": false, "limit": 2, "data": [10, 20],
        });
        assert_eq!(body(|| page(1, vec![1, 2])).await, expected);
    }

    #[tokio::test]
    async fn page_past_the_end() {
        let expected = json!({
            "code": 200, "status": true, "message": "success",
            "total_data": 3, "total_pages": 2, "current_page": 9,
            "next_page": false, "prev_page": true, "limit": 2, "data": [],
        });
        assert_eq!(body(|| page(9, vec![])).await, expected);
    }
}
