use std::sync::Arc;

use authkit::can;
use axum::Router;
use axum::routing::{delete, get, post, put};
use domain::product::ProductService;

mod dto;
mod error;
mod handler;

pub(crate) fn routes(service: Arc<ProductService>) -> Router {
    Router::new()
        .route(
            "/",
            get(handler::list)
                .route_layer(can("products", "list"))
                .merge(post(handler::create).route_layer(can("products", "create"))),
        )
        .route(
            "/{id}",
            get(handler::get)
                .route_layer(can("products", "view"))
                .merge(put(handler::update).route_layer(can("products", "update")))
                .merge(delete(handler::delete).route_layer(can("products", "delete"))),
        )
        .with_state(service)
}

#[cfg(test)]
mod tests {
    use super::*;
    use authkit::Scope;
    use domain::product::fake::FakeProductRepository;
    use serde_json::{Value, json};
    use time::OffsetDateTime;
    use time::format_description::well_known::Rfc3339;

    use crate::testing::{Reply, assert_error, get, request, router, router_as, send, services};

    const PRODUCTS: &str = "/api/products";
    const MISSING: &str = "/api/products/0b8f6c1e-4f0a-4c63-9d3c-0c5a2f1f7a11";

    fn app_with(repository: FakeProductRepository) -> Router {
        let mut services = services();
        services.product = Arc::new(ProductService::new(Arc::new(repository)));
        router(services)
    }

    fn app() -> Router {
        app_with(FakeProductRepository::new())
    }

    async fn create(app: &Router, sku: &str) -> Reply {
        let body = json!({"sku": sku, "name": "Kopi", "price": 15_000}).to_string();
        send(app, request("POST", PRODUCTS, &body)).await
    }

    async fn create_uri(app: &Router, sku: &str) -> String {
        let reply = create(app, sku).await;
        assert_eq!(reply.status, 201);
        format!("{PRODUCTS}/{}", reply.body["data"]["id"].as_str().unwrap())
    }

    fn field_codes(body: &Value) -> Vec<(&str, &str)> {
        let errors = body["error"].as_array().unwrap();
        errors
            .iter()
            .map(|e| (e["field"].as_str().unwrap(), e["code"].as_str().unwrap()))
            .collect()
    }

    #[tokio::test]
    async fn create_returns_the_product() {
        let reply = create(&app(), " abc ").await;
        assert_eq!(reply.status, 201);
        let data = &reply.body["data"];
        assert_eq!(
            (&data["sku"], &data["name"], &data["price"]),
            (&json!("ABC"), &json!("Kopi"), &json!(15_000))
        );
        for field in ["created_at", "updated_at"] {
            let text = data[field].as_str().unwrap();
            assert!(OffsetDateTime::parse(text, &Rfc3339).is_ok(), "{text}");
        }
        assert_eq!(data.as_object().unwrap().len(), 6);
    }

    #[tokio::test]
    async fn missing_and_null_fields_are_required() {
        let app = app();
        for body in ["{}", r#"{"sku":null,"name":null,"price":null}"#] {
            let reply = send(&app, request("POST", PRODUCTS, body)).await;
            assert_eq!(reply.status, 400);
            assert_eq!(
                field_codes(&reply.body),
                [
                    ("sku", "required"),
                    ("name", "required"),
                    ("price", "required")
                ]
            );
        }
    }

    #[tokio::test]
    async fn invalid_fields_are_reported() {
        let reply = create(&app(), "a b").await;
        assert_error(&reply, 400, "Invalid request", "invalid_format");
        assert_eq!(field_codes(&reply.body), [("sku", "invalid_format")]);
    }

    #[tokio::test]
    async fn prices_that_are_not_whole_numbers_are_rejected() {
        let app = app();
        for price in ["10.5", r#""10""#, "9223372036854775808"] {
            let body = format!(r#"{{"sku":"A","name":"Kopi","price":{price}}}"#);
            let reply = send(&app, request("POST", PRODUCTS, &body)).await;
            assert_error(&reply, 400, "Invalid request", "bad_request");
        }
    }

    #[tokio::test]
    async fn a_used_sku_is_a_conflict() {
        let app = app();
        create(&app, "abc").await;
        let reply = create(&app, "ABC").await;
        let message = "The request conflicts with the current state of the resource";
        assert_error(&reply, 409, message, "conflict");
        assert_eq!(field_codes(&reply.body), [("sku", "conflict")]);
    }

    #[tokio::test]
    async fn get_returns_the_product() {
        let app = app();
        let uri = create_uri(&app, "abc").await;
        let reply = send(&app, get(&uri)).await;
        assert_eq!(
            (reply.status.as_u16(), &reply.body["data"]["sku"]),
            (200, &json!("ABC"))
        );
    }

    #[tokio::test]
    async fn missing_products_are_not_found() {
        let app = app();
        let body = r#"{"sku":"A","name":"Kopi","price":1}"#;
        for request in [
            get(MISSING),
            request("PUT", MISSING, body),
            request("DELETE", MISSING, ""),
        ] {
            let reply = send(&app, request).await;
            assert_error(&reply, 404, "Resource not found", "not_found");
            assert_eq!(reply.body["error"][0]["message"], "Product not found");
        }
    }

    #[tokio::test]
    async fn an_id_that_is_not_a_uuid_is_a_bad_request() {
        let reply = send(&app(), get("/api/products/1")).await;
        assert_error(&reply, 400, "Invalid request", "bad_request");
    }

    #[tokio::test]
    async fn list_uses_the_default_page() {
        let app = app();
        create(&app, "A").await;
        create(&app, "B").await;
        let reply = send(&app, get(PRODUCTS)).await;
        assert_eq!(reply.status, 200);
        assert_eq!(
            (&reply.body["limit"], &reply.body["current_page"]),
            (&json!(20), &json!(1))
        );
        assert_eq!(reply.body["total_data"], 2);
        assert_eq!(reply.body["data"][0]["sku"], "B");
    }

    #[tokio::test]
    async fn list_pages_and_searches() {
        let app = app();
        for sku in ["KP-1", "KP-2", "TH-1"] {
            create(&app, sku).await;
        }
        let reply = send(&app, get("/api/products?search=kp&limit=1&page=2")).await;
        assert_eq!(reply.body["total_data"], 2);
        assert_eq!(reply.body["data"][0]["sku"], "KP-1");
    }

    #[tokio::test]
    async fn bad_list_queries_are_rejected() {
        let app = app();
        for (query, code) in [
            ("page=0", "out_of_range"),
            ("limit=0", "out_of_range"),
            ("limit=101", "out_of_range"),
            ("page=9223372036854775807", "out_of_range"),
            ("page=abc", "bad_request"),
            ("page=9223372036854775808", "bad_request"),
            ("search=%00", "invalid_format"),
        ] {
            let reply = send(&app, get(&format!("{PRODUCTS}?{query}"))).await;
            assert_error(&reply, 400, "Invalid request", code);
        }
    }

    #[tokio::test]
    async fn update_replaces_the_product_and_may_keep_its_sku() {
        let app = app();
        let uri = create_uri(&app, "abc").await;
        let body = r#"{"sku":"abc","name":"Teh","price":2}"#;
        let reply = send(&app, request("PUT", &uri, body)).await;
        assert_eq!(reply.status, 200);
        assert_eq!(reply.body["data"]["name"], "Teh");
        let reply = send(&app, get(&uri)).await;
        assert_eq!(reply.body["data"]["price"], 2);
    }

    #[tokio::test]
    async fn update_to_another_products_sku_is_a_conflict() {
        let app = app();
        create(&app, "abc").await;
        let uri = create_uri(&app, "xyz").await;
        let body = r#"{"sku":"abc","name":"Teh","price":2}"#;
        let reply = send(&app, request("PUT", &uri, body)).await;
        assert_eq!(reply.status, 409);
    }

    #[tokio::test]
    async fn delete_removes_the_product() {
        let app = app();
        let uri = create_uri(&app, "abc").await;
        let reply = send(&app, request("DELETE", &uri, "")).await;
        assert_eq!(reply.status, 200);
        assert!(reply.body.get("data").is_none());
        assert_eq!(send(&app, get(&uri)).await.status, 404);
    }

    #[tokio::test]
    async fn repository_failures_are_internal_errors() {
        let app = app_with(FakeProductRepository::failing());
        let reply = send(&app, get(PRODUCTS)).await;
        assert_error(&reply, 500, "Something went wrong", "internal_server_error");
        assert!(!reply.body.to_string().contains("fake failure"));
    }

    #[tokio::test]
    async fn the_router_serves_health_and_shared_errors() {
        let app = app();
        assert_eq!(send(&app, get("/healthcheck")).await.status, 200);
        assert_eq!(send(&app, get("/readyz")).await.status, 200);
        assert_eq!(send(&app, get("/api/missing")).await.status, 404);
        let reply = send(&app, request("PATCH", PRODUCTS, "")).await;
        assert_error(&reply, 405, "Method not allowed", "method_not_allowed");
    }

    #[tokio::test]
    async fn every_product_route_requires_its_own_permission() {
        let permissions = ["list", "view", "create", "update", "delete"];
        let routes = [
            ("GET", PRODUCTS, "list", ""),
            ("GET", MISSING, "view", ""),
            (
                "POST",
                PRODUCTS,
                "create",
                r#"{"sku":"A","name":"Kopi","price":1}"#,
            ),
            (
                "PUT",
                MISSING,
                "update",
                r#"{"sku":"A","name":"Kopi","price":1}"#,
            ),
            ("DELETE", MISSING, "delete", ""),
        ];

        for (method, path, action, body) in routes {
            let response = send(&router_as(services(), None), request(method, path, body)).await;
            assert_eq!(response.status.as_u16(), 401, "{method} {path}");

            let other_permissions: Vec<_> = permissions
                .iter()
                .copied()
                .filter(|permission| *permission != action)
                .map(|permission| ("products", permission))
                .collect();
            let scope = Some(Scope::for_test(&other_permissions));
            let response = send(&router_as(services(), scope), request(method, path, body)).await;
            assert_eq!(response.status.as_u16(), 403, "{method} {path}");

            let scope = Some(Scope::for_test(&[("products", action)]));
            let response = send(&router_as(services(), scope), request(method, path, body)).await;
            assert!(
                ![401, 403].contains(&response.status.as_u16()),
                "{method} {path}"
            );
        }
    }
}
