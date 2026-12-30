use std::sync::Arc;
use std::time::Duration;

use authkit::{MailError, Mailer};
use reqwest::header::{HeaderName, HeaderValue};
use serde::Serialize;

const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

pub struct SenderMailer {
    client: reqwest::Client,
    base_url: String,
    api_key: HeaderValue,
    sender_id: Option<String>,
    app_name: String,
}

impl SenderMailer {
    pub fn new(
        url: String,
        api_key: String,
        sender_id: Option<String>,
        app_name: String,
    ) -> Result<Self, MailError> {
        Self::with_timeout(url, api_key, sender_id, app_name, REQUEST_TIMEOUT)
    }

    fn with_timeout(
        url: String,
        api_key: String,
        sender_id: Option<String>,
        app_name: String,
        timeout: Duration,
    ) -> Result<Self, MailError> {
        let base_url = sender_base_url(&url)?;
        let api_key = api_key_header(&api_key)?;
        let client = client_builder()?
            .redirect(reqwest::redirect::Policy::none())
            .timeout(timeout)
            .build()
            .map_err(|_| MailError::new("invalid service-sender configuration"))?;
        Ok(Self {
            client,
            base_url,
            api_key,
            sender_id,
            app_name,
        })
    }

    async fn post(&self, path: &str, body: &impl Serialize) -> Result<(), MailError> {
        let response = self
            .client
            .post(format!("{}{path}", self.base_url))
            .header(HeaderName::from_static("x-api-key"), self.api_key.clone())
            .json(body)
            .send()
            .await
            // The cause can quote the URL, so only the fixed text goes on.
            .map_err(|_| MailError::new("service-sender is unavailable"))?;
        let status = response.status();
        if status == reqwest::StatusCode::ACCEPTED {
            Ok(())
        } else if matches!(
            status,
            reqwest::StatusCode::UNAUTHORIZED | reqwest::StatusCode::FORBIDDEN
        ) {
            Err(MailError::new("service-sender API key was rejected"))
        } else if status.is_client_error()
            && !matches!(
                status,
                reqwest::StatusCode::REQUEST_TIMEOUT | reqwest::StatusCode::TOO_MANY_REQUESTS
            )
        {
            Err(MailError::new("service-sender rejected the request"))
        } else {
            Err(MailError::new("service-sender is unavailable"))
        }
    }
}

#[derive(Serialize)]
struct OtpRequest<'a> {
    to: &'a str,
    code: &'a str,
    expires_in_minutes: u64,
    app_name: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    sender_id: Option<&'a str>,
}

#[derive(Serialize)]
struct PasswordResetRequest<'a> {
    to: &'a str,
    reset_url: &'a str,
    expires_in_minutes: u64,
    app_name: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    sender_id: Option<&'a str>,
}

#[async_trait::async_trait]
impl Mailer for SenderMailer {
    async fn send_otp(&self, to: &str, code: &str, ttl: Duration) -> Result<(), MailError> {
        self.post(
            "/api/email/otp",
            &OtpRequest {
                to,
                code,
                expires_in_minutes: lifetime(ttl),
                app_name: &self.app_name,
                sender_id: self.sender_id.as_deref(),
            },
        )
        .await
    }

    async fn send_password_reset(
        &self,
        to: &str,
        link: &str,
        ttl: Duration,
    ) -> Result<(), MailError> {
        self.post(
            "/api/email/password-reset",
            &PasswordResetRequest {
                to,
                reset_url: link,
                expires_in_minutes: lifetime(ttl),
                app_name: &self.app_name,
                sender_id: self.sender_id.as_deref(),
            },
        )
        .await
    }
}

/// HTTPS with the bundled Mozilla roots: the runtime image has no certificate store.
pub(crate) fn client_builder() -> Result<reqwest::ClientBuilder, MailError> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let roots = rustls::RootCertStore {
        roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
    };
    let tls = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|_| MailError::new("invalid TLS configuration"))?
        .with_root_certificates(roots)
        .with_no_client_auth();
    Ok(reqwest::Client::builder()
        .no_proxy()
        .tls_backend_preconfigured(tls))
}

pub fn sender_base_url(value: &str) -> Result<String, MailError> {
    let url =
        reqwest::Url::parse(value).map_err(|_| MailError::new("invalid service-sender URL"))?;
    let authority = value
        .split_once("://")
        .map(|(_, rest)| rest.split(['/', '?', '#']).next().unwrap_or_default())
        .unwrap_or_default();
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || authority.contains('@')
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(MailError::new("invalid service-sender URL"));
    }
    Ok(url.as_str().trim_end_matches('/').to_owned())
}

pub fn api_key_header(value: &str) -> Result<HeaderValue, MailError> {
    if value.is_empty() {
        return Err(MailError::new("invalid service-sender API key"));
    }
    let mut header = HeaderValue::from_bytes(value.as_bytes())
        .map_err(|_| MailError::new("invalid service-sender API key"))?;
    header.set_sensitive(true);
    Ok(header)
}

fn lifetime(ttl: Duration) -> u64 {
    (ttl.as_secs() / 60).max(1)
}

#[cfg(test)]
mod tests {
    use std::{error::Error, future::pending, net::SocketAddr, time::Duration};

    use axum::{
        Json, Router,
        body::Body,
        extract::State,
        http::{HeaderMap, HeaderValue, StatusCode, Uri, header::LOCATION},
        response::Response,
        routing::any,
    };
    use serde_json::{Value, json};
    use tokio::{
        net::TcpListener,
        sync::{Mutex, oneshot},
        task::JoinHandle,
    };

    use authkit::Mailer;

    use super::{SenderMailer, api_key_header};

    struct CaptureState {
        status: StatusCode,
        redirect: Option<HeaderValue>,
        capture: Mutex<Option<oneshot::Sender<Captured>>>,
    }

    struct Captured {
        path: String,
        api_key: Option<String>,
        body: Value,
    }

    async fn capture(
        State(state): State<std::sync::Arc<CaptureState>>,
        headers: HeaderMap,
        uri: Uri,
        Json(body): Json<Value>,
    ) -> Response {
        if let Some(capture) = state.capture.lock().await.take() {
            let _ = capture.send(Captured {
                path: uri.path().to_owned(),
                api_key: headers
                    .get("x-api-key")
                    .and_then(|value| value.to_str().ok())
                    .map(str::to_owned),
                body,
            });
        }
        let mut response = Response::new(Body::from(
            "recipient-secret otp-secret reset-secret api-key-secret",
        ));
        *response.status_mut() = state.status;
        if let Some(location) = &state.redirect {
            response.headers_mut().insert(LOCATION, location.clone());
        }
        response
    }

    type Server = JoinHandle<Result<(), std::io::Error>>;

    async fn server(
        status: StatusCode,
        redirect: Option<String>,
    ) -> Result<(String, oneshot::Receiver<Captured>, Server), Box<dyn Error>> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let address = listener.local_addr()?;
        let (capture_sender, received) = oneshot::channel();
        let state = std::sync::Arc::new(CaptureState {
            status,
            redirect: redirect
                .map(|value| HeaderValue::from_str(&value))
                .transpose()?,
            capture: Mutex::new(Some(capture_sender)),
        });
        let router = Router::new().fallback(any(capture)).with_state(state);
        let task = tokio::spawn(async move { axum::serve(listener, router).await });
        Ok((format!("http://{address}"), received, task))
    }

    async fn pending_request() -> StatusCode {
        pending::<StatusCode>().await
    }

    async fn pending_server() -> Result<(String, Server), Box<dyn Error>> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let address = listener.local_addr()?;
        let router = Router::new().fallback(any(pending_request));
        let task = tokio::spawn(async move { axum::serve(listener, router).await });
        Ok((format!("http://{address}"), task))
    }

    fn mailer(url: String, sender_id: Option<String>) -> Result<SenderMailer, authkit::MailError> {
        SenderMailer::new(
            url,
            "api-key-secret".to_owned(),
            sender_id,
            "Shop".to_owned(),
        )
    }

    #[tokio::test]
    async fn sends_exact_otp_request_and_keeps_one_trailing_slash() -> Result<(), Box<dyn Error>> {
        let (url, received, server) = server(StatusCode::ACCEPTED, None).await?;
        let mailer = mailer(format!("{url}/prefix/"), Some("sender-42".to_owned()))?;

        mailer
            .send_otp(
                "person@example.test",
                "otp-secret",
                Duration::from_secs(179),
            )
            .await?;
        let request = received.await?;

        assert_eq!(request.path, "/prefix/api/email/otp");
        assert_eq!(request.api_key.as_deref(), Some("api-key-secret"));
        assert_eq!(
            request.body,
            json!({
                "to": "person@example.test",
                "code": "otp-secret",
                "expires_in_minutes": 2,
                "app_name": "Shop",
                "sender_id": "sender-42"
            })
        );
        server.abort();
        Ok(())
    }

    #[tokio::test]
    async fn sends_password_reset_and_rounds_expiry_down_with_a_one_minute_floor()
    -> Result<(), Box<dyn Error>> {
        let (url, received, server) = server(StatusCode::ACCEPTED, None).await?;
        let mailer = mailer(url, None)?;
        let reset_url = "https://app.example.test/reset?token=reset-secret";

        mailer
            .send_password_reset("person@example.test", reset_url, Duration::from_secs(59))
            .await?;
        let request = received.await?;

        assert_eq!(request.path, "/api/email/password-reset");
        assert_eq!(request.api_key.as_deref(), Some("api-key-secret"));
        assert_eq!(
            request.body,
            json!({
                "to": "person@example.test",
                "reset_url": reset_url,
                "expires_in_minutes": 1,
                "app_name": "Shop"
            })
        );
        server.abort();
        Ok(())
    }

    #[tokio::test]
    async fn maps_statuses_to_fixed_mail_errors_without_exposing_request_data()
    -> Result<(), Box<dyn Error>> {
        let statuses = [
            (
                StatusCode::UNAUTHORIZED,
                "service-sender API key was rejected",
            ),
            (StatusCode::FORBIDDEN, "service-sender API key was rejected"),
            (
                StatusCode::BAD_REQUEST,
                "service-sender rejected the request",
            ),
            (StatusCode::REQUEST_TIMEOUT, "service-sender is unavailable"),
            (
                StatusCode::TOO_MANY_REQUESTS,
                "service-sender is unavailable",
            ),
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                "service-sender is unavailable",
            ),
            (StatusCode::FOUND, "service-sender is unavailable"),
            (StatusCode::CREATED, "service-sender is unavailable"),
        ];
        for (status, reason) in statuses {
            let (url, received, server) = server(status, None).await?;
            let mailer = mailer(url, None)?;
            let error = match mailer
                .send_otp(
                    "recipient-secret@example.test",
                    "otp-secret",
                    Duration::from_secs(300),
                )
                .await
            {
                Ok(()) => return Err(format!("status {status} unexpectedly succeeded").into()),
                Err(error) => error,
            };
            let _ = received.await?;
            let message = error.to_string();
            let debug = format!("{error:?}");
            assert!(message.ends_with(reason), "{message}");
            for secret in [
                "recipient-secret@example.test",
                "otp-secret",
                "api-key-secret",
                "reset-secret",
            ] {
                assert!(!message.contains(secret), "{message}");
                assert!(!debug.contains(secret), "{debug}");
            }
            server.abort();
        }
        Ok(())
    }

    #[tokio::test]
    async fn does_not_follow_redirects_to_a_different_service() -> Result<(), Box<dyn Error>> {
        let (target_url, mut target_received, target_server) =
            server(StatusCode::ACCEPTED, None).await?;
        let (url, received, redirect_server) =
            server(StatusCode::TEMPORARY_REDIRECT, Some(target_url)).await?;
        let error = match mailer(url, None)?
            .send_otp(
                "person@example.test",
                "otp-secret",
                Duration::from_secs(300),
            )
            .await
        {
            Ok(()) => return Err("redirect unexpectedly succeeded".into()),
            Err(error) => error,
        };

        let _ = received.await?;
        assert!(error.to_string().ends_with("service-sender is unavailable"));
        assert!(target_received.try_recv().is_err());
        target_server.abort();
        redirect_server.abort();
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn timeout_is_unavailable_without_exposing_request_data() -> Result<(), Box<dyn Error>> {
        let (url, server) = pending_server().await?;
        let mailer = SenderMailer::with_timeout(
            url,
            "api-key-secret".to_owned(),
            None,
            "Shop".to_owned(),
            Duration::from_secs(10),
        )?;
        let request = tokio::spawn(async move {
            mailer
                .send_password_reset(
                    "recipient-secret@example.test",
                    "https://app.example.test/reset?token=reset-secret",
                    Duration::from_secs(900),
                )
                .await
        });
        for _ in 0..3 {
            tokio::task::yield_now().await;
        }
        tokio::time::advance(Duration::from_secs(10)).await;
        for _ in 0..3 {
            tokio::task::yield_now().await;
        }
        let error = match request.await? {
            Ok(()) => return Err("timed out request unexpectedly succeeded".into()),
            Err(error) => error,
        };

        assert!(error.to_string().ends_with("service-sender is unavailable"));
        for secret in [
            "recipient-secret@example.test",
            "reset-secret",
            "api-key-secret",
        ] {
            assert!(!error.to_string().contains(secret));
        }
        server.abort();
        Ok(())
    }

    #[tokio::test]
    async fn connection_failure_is_unavailable_without_exposing_the_url()
    -> Result<(), Box<dyn Error>> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let address: SocketAddr = listener.local_addr()?;
        drop(listener);
        let url = format!("http://{address}/private-prefix");
        let error = match mailer(url.clone(), None)?
            .send_otp(
                "person@example.test",
                "otp-secret",
                Duration::from_secs(300),
            )
            .await
        {
            Ok(()) => return Err("connection failure unexpectedly succeeded".into()),
            Err(error) => error,
        };

        assert!(error.to_string().ends_with("service-sender is unavailable"));
        assert!(!error.to_string().contains(&url));
        Ok(())
    }

    #[test]
    fn api_key_header_is_sensitive_and_invalid_values_are_rejected() -> Result<(), Box<dyn Error>> {
        let header = api_key_header("api-key-secret")?;
        assert!(header.is_sensitive());
        let error = api_key_header("bad\r\napi-key-secret")
            .err()
            .ok_or("invalid API key header was accepted")?;
        assert!(!error.to_string().contains("api-key-secret"));
        Ok(())
    }

    #[test]
    fn constructor_rejects_unsafe_sender_urls_without_echoing_them() -> Result<(), Box<dyn Error>> {
        for url in [
            "https://user:password@sender.example.test",
            "https://sender.example.test?key=secret",
            "https://sender.example.test#secret",
        ] {
            let error = SenderMailer::new(
                url.to_owned(),
                "api-key-secret".to_owned(),
                None,
                "Shop".to_owned(),
            )
            .err()
            .ok_or("unsafe sender URL was accepted")?;
            assert!(!error.to_string().contains(url));
            assert!(!format!("{error:?}").contains(url));
        }
        Ok(())
    }
}
