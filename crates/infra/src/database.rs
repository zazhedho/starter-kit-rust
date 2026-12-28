use std::time::Duration;

use sqlx::migrate::{MigrateError, Migrator};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

pub use sqlx::PgPool;
pub use sqlx::postgres::PgSslMode;

pub static MIGRATOR: Migrator = sqlx::migrate!("../../migrations");

/// Holds a password, so it must not implement `Debug`.
pub enum DatabaseConnection {
    Url(String),
    Parts {
        host: String,
        port: u16,
        username: String,
        password: String,
        name: String,
        ssl_mode: PgSslMode,
    },
}

pub struct DatabaseOptions {
    pub connection: DatabaseConnection,
    pub max_connections: u32,
    pub acquire_timeout: Duration,
}

#[derive(Debug, thiserror::Error)]
pub enum DatabaseError {
    // No source: the parser's error can quote the URL, password included.
    #[error("DATABASE_URL is invalid")]
    InvalidUrl,
    #[error("cannot connect to the database")]
    Connect(#[source] sqlx::Error),
    #[error("cannot migrate the database")]
    Migrate(#[source] MigrateError),
}

pub async fn connect(options: &DatabaseOptions) -> Result<PgPool, DatabaseError> {
    PgPoolOptions::new()
        .max_connections(options.max_connections)
        .acquire_timeout(options.acquire_timeout)
        .connect_with(connect_options(&options.connection)?)
        .await
        .map_err(DatabaseError::Connect)
}

fn connect_options(connection: &DatabaseConnection) -> Result<PgConnectOptions, DatabaseError> {
    match connection {
        DatabaseConnection::Url(url) => url.parse().map_err(|_| DatabaseError::InvalidUrl),
        // Every part is set, even an empty password: sqlx fills gaps from PG* variables.
        DatabaseConnection::Parts {
            host,
            port,
            username,
            password,
            name,
            ssl_mode,
        } => Ok(PgConnectOptions::new_without_pgpass()
            .host(host)
            .port(*port)
            .username(username)
            .password(password)
            .database(name)
            .ssl_mode(*ssl_mode)),
    }
}

pub async fn migrate(pool: &PgPool) -> Result<(), DatabaseError> {
    MIGRATOR.run(pool).await.map_err(DatabaseError::Migrate)
}

pub async fn ping(pool: &PgPool) -> bool {
    sqlx::query("SELECT 1").execute(pool).await.is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlx::AssertSqlSafe;

    fn options(connection: DatabaseConnection) -> DatabaseOptions {
        DatabaseOptions {
            connection,
            max_connections: 1,
            acquire_timeout: Duration::from_secs(5),
        }
    }

    #[tokio::test]
    async fn an_invalid_url_is_not_quoted() {
        let password = "s3cret";
        let url = format!("postgres://user:{password}@[bad");
        let error = connect(&options(DatabaseConnection::Url(url)))
            .await
            .unwrap_err();
        assert_eq!(error.to_string(), "DATABASE_URL is invalid");
        assert!(!format!("{error:?}").contains(password));
    }

    #[sqlx::test(migrations = false)]
    async fn parts_accept_a_password_with_special_characters(pool: PgPool) {
        let password = r#"p@ss:/ '"\%"#;
        let target = pool.connect_options();
        let name = target.get_database().unwrap().to_owned();
        // Roles belong to the whole server, so the name follows the test's own database.
        let role = format!("{name}_role");
        let quoted = password.replace('\'', "''");
        let create = format!(r#"CREATE ROLE "{role}" LOGIN PASSWORD '{quoted}'"#);
        sqlx::query(AssertSqlSafe(create))
            .execute(&pool)
            .await
            .unwrap();

        let result = connect(&options(DatabaseConnection::Parts {
            host: target.get_host().to_owned(),
            port: target.get_port(),
            username: role.clone(),
            password: password.to_owned(),
            name,
            ssl_mode: PgSslMode::Disable,
        }))
        .await;
        let reachable = match &result {
            Ok(connected) => ping(connected).await,
            Err(_) => false,
        };
        if let Ok(connected) = &result {
            connected.close().await;
        }
        sqlx::query(AssertSqlSafe(format!(r#"DROP ROLE "{role}""#)))
            .execute(&pool)
            .await
            .unwrap();

        assert!(reachable, "{:?}", result.err());
    }

    #[sqlx::test(migrations = false)]
    async fn migrate_can_run_twice(pool: PgPool) {
        migrate(&pool).await.unwrap();
        migrate(&pool).await.unwrap();
        sqlx::query("SELECT version FROM _sqlx_migrations")
            .execute(&pool)
            .await
            .unwrap();
    }

    #[sqlx::test(migrations = false)]
    async fn ping_fails_on_a_closed_pool(pool: PgPool) {
        assert!(ping(&pool).await);
        pool.close().await;
        assert!(!ping(&pool).await);
    }
}
