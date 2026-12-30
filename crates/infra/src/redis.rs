use std::time::Duration;

use redis::aio::ConnectionManagerConfig;
use redis::{Client, ConnectionInfo, IntoConnectionInfo, RedisConnectionInfo};

pub use redis::aio::ConnectionManager;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
// The library's 500 ms turns a busy moment into 503 answers.
const RESPONSE_TIMEOUT: Duration = Duration::from_secs(2);

/// Holds a password, so it must not implement `Debug`.
pub enum RedisConnection {
    Url(String),
    Parts {
        host: String,
        port: u16,
        password: Option<String>,
        db: i64,
    },
}

#[derive(Debug, thiserror::Error)]
pub enum RedisError {
    // No source: the parser's error may quote the URL, password included.
    #[error("REDIS_URL is invalid")]
    InvalidUrl,
    #[error("cannot connect to Redis")]
    Connect(#[source] redis::RedisError),
    #[error("cannot connect to Redis: timed out")]
    Timeout,
}

pub async fn connect(connection: &RedisConnection) -> Result<ConnectionManager, RedisError> {
    let client = Client::open(connection_info(connection)?).map_err(RedisError::Connect)?;
    // The manager retries for seconds and hides the cause, so one plain connection checks first.
    tokio::time::timeout(CONNECT_TIMEOUT, ping(&client))
        .await
        .map_err(|_| RedisError::Timeout)?
        .map_err(RedisError::Connect)?;
    lazy_manager(client).map_err(RedisError::Connect)
}

pub(crate) fn lazy_manager(client: Client) -> redis::RedisResult<ConnectionManager> {
    let config = ConnectionManagerConfig::new().set_response_timeout(Some(RESPONSE_TIMEOUT));
    ConnectionManager::new_lazy_with_config(client, config)
}

async fn ping(client: &Client) -> redis::RedisResult<()> {
    let mut connection = client.get_multiplexed_async_connection().await?;
    redis::cmd("PING").query_async(&mut connection).await
}

fn connection_info(connection: &RedisConnection) -> Result<ConnectionInfo, RedisError> {
    match connection {
        RedisConnection::Url(url) => url
            .as_str()
            .into_connection_info()
            .map_err(|_| RedisError::InvalidUrl),
        RedisConnection::Parts {
            host,
            port,
            password,
            db,
        } => {
            let mut settings = RedisConnectionInfo::default().set_db(*db);
            if let Some(password) = password {
                settings = settings.set_password(password);
            }
            (host.as_str(), *port)
                .into_connection_info()
                .map(|info| info.set_redis_settings(settings))
                .map_err(RedisError::Connect)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn an_invalid_url_is_not_quoted() {
        let url = "redis://:s3cret@[bad".to_string();
        let error = connect(&RedisConnection::Url(url)).await.err().unwrap();
        assert_eq!(error.to_string(), "REDIS_URL is invalid");
        assert!(!format!("{error:?}").contains("s3cret"));
    }

    #[tokio::test]
    async fn a_refused_connection_is_an_error() {
        let connection = RedisConnection::Parts {
            host: "127.0.0.1".into(),
            port: 1,
            password: None,
            db: 0,
        };
        let error = connect(&connection).await.err().unwrap();
        assert!(matches!(error, RedisError::Connect(_)));
    }

    // rustls panics when it cannot pick a crypto provider, so the handshake must really start.
    #[tokio::test]
    async fn a_tls_url_fails_without_a_panic() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("rediss://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                drop(stream);
            }
        });
        let error = connect(&RedisConnection::Url(url)).await.err().unwrap();
        assert!(matches!(error, RedisError::Connect(_)));
    }
}
