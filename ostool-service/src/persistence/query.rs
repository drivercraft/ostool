//! Typed driver boundary. SQL stays in the owning repository. No SQL is
//! translated at runtime, including expressions inside transactions.
use super::Database;
use sqlx::{Decode, Encode, Error, Row, Type, sqlite::SqliteRow};
#[cfg(feature = "postgres")]
use sqlx::{Postgres, postgres::PgRow};
#[cfg(not(feature = "postgres"))]
use sqlx::{Sqlite as Postgres, sqlite::SqliteRow as PgRow};

#[derive(Debug)]
pub enum Transaction {
    Sqlite(sqlx::Transaction<'static, sqlx::Sqlite>),
    #[cfg(feature = "postgres")]
    Postgres(sqlx::Transaction<'static, Postgres>),
}

impl Database {
    /// A page and its count must agree, without reserving SQLite's writer slot.
    pub async fn read_snapshot(&self) -> Result<Transaction, Error> {
        match self {
            Self::Sqlite(pool) => pool.begin().await.map(Transaction::Sqlite),
            #[cfg(feature = "postgres")]
            Self::Postgres(pool) => pool
                .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY")
                .await
                .map(Transaction::Postgres),
        }
    }

    pub async fn begin(&self) -> Result<Transaction, Error> {
        // Finish BEGIN even when the requester disconnects. Dropping the
        // completed transaction then rolls it back on the correct connection.
        let db = self.clone();
        tokio::spawn(async move {
            match db {
                Self::Sqlite(pool) => pool
                    .begin_with("BEGIN IMMEDIATE")
                    .await
                    .map(Transaction::Sqlite),
                #[cfg(feature = "postgres")]
                Self::Postgres(pool) => pool.begin().await.map(Transaction::Postgres),
            }
        })
        .await
        .map_err(|_| Error::Io(std::io::Error::other("transaction worker failed")))?
    }

    pub fn query<'a>(&'a self, statement: Statement<'a>) -> Query<'a> {
        match self {
            Self::Sqlite(pool) => Query::Sqlite(pool, sqlx::query(statement.sqlite)),
            #[cfg(feature = "postgres")]
            Self::Postgres(pool) => Query::Postgres(pool, sqlx::query(statement.postgres)),
        }
    }
}

impl Transaction {
    pub async fn commit(self) -> Result<(), Error> {
        match self {
            Self::Sqlite(tx) => tx.commit().await,
            #[cfg(feature = "postgres")]
            Self::Postgres(tx) => tx.commit().await,
        }
    }

    pub async fn rollback(self) -> Result<(), Error> {
        match self {
            Self::Sqlite(tx) => tx.rollback().await,
            #[cfg(feature = "postgres")]
            Self::Postgres(tx) => tx.rollback().await,
        }
    }

    pub fn query<'a>(&'a mut self, statement: Statement<'a>) -> Query<'a> {
        match self {
            Self::Sqlite(tx) => Query::SqliteTx(tx, sqlx::query(statement.sqlite)),
            #[cfg(feature = "postgres")]
            Self::Postgres(tx) => Query::PostgresTx(tx, sqlx::query(statement.postgres)),
        }
    }
}

#[derive(Clone, Copy)]
pub struct Statement<'a> {
    pub sqlite: &'a str,
    pub postgres: &'a str,
}

impl<'a> Statement<'a> {
    pub const fn common(sql: &'a str) -> Self {
        Self {
            sqlite: sql,
            postgres: sql,
        }
    }
    pub const fn dialect(postgres: &'a str, sqlite: &'a str) -> Self {
        Self { postgres, sqlite }
    }
}

type DriverQuery<'q, D> = sqlx::query::Query<'q, D, <D as sqlx::Database>::Arguments<'q>>;
pub enum Query<'q> {
    Sqlite(&'q sqlx::SqlitePool, DriverQuery<'q, sqlx::Sqlite>),
    SqliteTx(
        &'q mut sqlx::SqliteConnection,
        DriverQuery<'q, sqlx::Sqlite>,
    ),
    #[cfg(feature = "postgres")]
    Postgres(&'q sqlx::PgPool, DriverQuery<'q, Postgres>),
    #[cfg(feature = "postgres")]
    PostgresTx(&'q mut sqlx::PgConnection, DriverQuery<'q, Postgres>),
}

pub enum Record {
    Sqlite(SqliteRow),
    #[cfg(feature = "postgres")]
    Postgres(PgRow),
}

impl Record {
    pub fn try_get<'r, T, I>(&'r self, index: I) -> Result<T, Error>
    where
        I: sqlx::ColumnIndex<SqliteRow>,
        T: Decode<'r, sqlx::Sqlite> + Type<sqlx::Sqlite>,
        I: sqlx::ColumnIndex<PgRow>,
        T: Decode<'r, Postgres> + Type<Postgres>,
    {
        match self {
            Self::Sqlite(row) => row.try_get(index),
            #[cfg(feature = "postgres")]
            Self::Postgres(row) => row.try_get(index),
        }
    }

    pub fn strings(&self, column: &str) -> Result<Vec<String>, Error> {
        match self {
            Self::Sqlite(row) => Ok(row.try_get::<sqlx::types::Json<Vec<String>>, _>(column)?.0),
            #[cfg(feature = "postgres")]
            Self::Postgres(row) => row.try_get(column),
        }
    }
}

pub struct Affected(u64);
impl Affected {
    pub fn rows_affected(&self) -> u64 {
        self.0
    }
}

macro_rules! run {
    ($q:expr, $db:ident, $query:ident, $row:ident, $body:expr) => {
        match $q {
            Query::Sqlite($db, $query) => {
                use Record::Sqlite as $row;
                $body
            }
            Query::SqliteTx($db, $query) => {
                use Record::Sqlite as $row;
                $body
            }
            #[cfg(feature = "postgres")]
            Query::Postgres($db, $query) => {
                use Record::Postgres as $row;
                $body
            }
            #[cfg(feature = "postgres")]
            Query::PostgresTx($db, $query) => {
                use Record::Postgres as $row;
                $body
            }
        }
    };
}

impl<'q> Query<'q> {
    pub fn bind<T>(self, value: T) -> Self
    where
        T: Send + 'q + Encode<'q, sqlx::Sqlite> + Type<sqlx::Sqlite>,
        T: Encode<'q, Postgres> + Type<Postgres>,
    {
        match self {
            Self::Sqlite(db, q) => Self::Sqlite(db, q.bind(value)),
            Self::SqliteTx(db, q) => Self::SqliteTx(db, q.bind(value)),
            #[cfg(feature = "postgres")]
            Self::Postgres(db, q) => Self::Postgres(db, q.bind(value)),
            #[cfg(feature = "postgres")]
            Self::PostgresTx(db, q) => Self::PostgresTx(db, q.bind(value)),
        }
    }

    #[cfg(not(feature = "postgres"))]
    pub fn bind_strings<T: Send + Sync + serde::Serialize + 'q>(self, value: T) -> Self {
        self.bind(sqlx::types::Json(value))
    }

    #[cfg(feature = "postgres")]
    pub fn bind_strings<T>(self, value: T) -> Self
    where
        T: Send + 'q + serde::Serialize + Sync,
        T: Encode<'q, Postgres> + Type<Postgres>,
    {
        match self {
            Self::Sqlite(db, q) => Self::Sqlite(db, q.bind(sqlx::types::Json(value))),
            Self::SqliteTx(db, q) => Self::SqliteTx(db, q.bind(sqlx::types::Json(value))),
            Self::Postgres(db, q) => Self::Postgres(db, q.bind(value)),
            Self::PostgresTx(db, q) => Self::PostgresTx(db, q.bind(value)),
        }
    }

    pub async fn execute(self) -> Result<Affected, Error> {
        run!(self, db, q, R, {
            let _ = R;
            Ok(Affected(q.execute(db).await?.rows_affected()))
        })
    }

    pub fn fetch(self) -> futures_util::stream::BoxStream<'q, Result<Record, Error>> {
        run!(self, db, q, R, q.map(R).fetch(db))
    }

    pub async fn fetch_optional(self) -> Result<Option<Record>, Error> {
        run!(self, db, q, R, q.fetch_optional(db).await.map(|r| r.map(R)))
    }

    pub async fn fetch_one(self) -> Result<Record, Error> {
        self.fetch_optional().await?.ok_or(Error::RowNotFound)
    }

    pub async fn fetch_all(self) -> Result<Vec<Record>, Error> {
        run!(self, db, q, R, q.map(R).fetch_all(db).await)
    }

    pub async fn scalar_one<T>(self) -> Result<T, Error>
    where
        T: for<'r> Decode<'r, sqlx::Sqlite> + Type<sqlx::Sqlite>,
        T: for<'r> Decode<'r, Postgres> + Type<Postgres>,
    {
        self.fetch_one().await?.try_get(0usize)
    }

    pub async fn scalar_optional<T>(self) -> Result<Option<T>, Error>
    where
        T: for<'r> Decode<'r, sqlx::Sqlite> + Type<sqlx::Sqlite>,
        T: for<'r> Decode<'r, Postgres> + Type<Postgres>,
    {
        self.fetch_optional()
            .await?
            .map(|r| r.try_get(0usize))
            .transpose()
    }

    pub async fn scalar_all<T>(self) -> Result<Vec<T>, Error>
    where
        T: for<'r> Decode<'r, sqlx::Sqlite> + Type<sqlx::Sqlite>,
        T: for<'r> Decode<'r, Postgres> + Type<Postgres>,
    {
        self.fetch_all()
            .await?
            .iter()
            .map(|r| r.try_get(0usize))
            .collect()
    }

    pub async fn typed_optional<T>(self) -> Result<Option<T>, Error>
    where
        T: for<'r> sqlx::FromRow<'r, SqliteRow> + Send + Unpin,
        T: for<'r> sqlx::FromRow<'r, PgRow>,
    {
        run!(self, db, q, R, {
            let _ = R;
            q.try_map(|r| T::from_row(&r)).fetch_optional(db).await
        })
    }

    pub async fn typed_all<T>(self) -> Result<Vec<T>, Error>
    where
        T: for<'r> sqlx::FromRow<'r, SqliteRow> + Send + Unpin,
        T: for<'r> sqlx::FromRow<'r, PgRow>,
    {
        run!(self, db, q, R, {
            let _ = R;
            q.try_map(|r| T::from_row(&r)).fetch_all(db).await
        })
    }
}

// SQLite already holds the writer reservation from BEGIN IMMEDIATE.
impl Transaction {
    pub async fn lock_user_rentals(&mut self, key: &str) -> Result<(), Error> {
        #[cfg(feature = "postgres")]
        if let Self::Postgres(tx) = self {
            sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1,3000))")
                .bind(key)
                .execute(&mut **tx)
                .await?;
        }
        #[cfg(not(feature = "postgres"))]
        let _ = key;
        Ok(())
    }

    pub async fn lock_board(&mut self, key: &str) -> Result<(), Error> {
        #[cfg(feature = "postgres")]
        if let Self::Postgres(tx) = self {
            sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1,2999))")
                .bind(key)
                .execute(&mut **tx)
                .await?;
        }
        #[cfg(not(feature = "postgres"))]
        let _ = key;
        Ok(())
    }

    pub async fn statement_timeout(&mut self) -> Result<(), Error> {
        #[cfg(feature = "postgres")]
        if let Self::Postgres(tx) = self {
            sqlx::query("SET LOCAL statement_timeout='5s'")
                .execute(&mut **tx)
                .await?;
        }

        Ok(())
    }

    pub async fn lock_users(&mut self) -> Result<(), Error> {
        #[cfg(feature = "postgres")]
        if let Self::Postgres(tx) = self {
            sqlx::query("LOCK TABLE users IN SHARE ROW EXCLUSIVE MODE")
                .execute(&mut **tx)
                .await?;
        }

        Ok(())
    }

    pub async fn lock_artifacts(&mut self) -> Result<(), Error> {
        #[cfg(feature = "postgres")]
        if let Self::Postgres(tx) = self {
            sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended(current_schema()||':ostool-session-artifacts',1109))").execute(&mut **tx).await?;
        }

        Ok(())
    }

    pub async fn lock_session(&mut self, key: &str) -> Result<(), Error> {
        #[cfg(feature = "postgres")]
        if let Self::Postgres(tx) = self {
            sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended(current_schema()||':ostool-session:'||$1,2999))").bind(key).execute(&mut **tx).await?;
        }
        #[cfg(not(feature = "postgres"))]
        let _ = key;
        Ok(())
    }

    pub async fn lock_proofs(&mut self) -> Result<(), Error> {
        #[cfg(feature = "postgres")]
        if let Self::Postgres(tx) = self {
            sqlx::query("SELECT pg_advisory_xact_lock(29992027)")
                .execute(&mut **tx)
                .await?;
        }

        Ok(())
    }

    pub async fn lock_challenges(&mut self) -> Result<(), Error> {
        #[cfg(feature = "postgres")]
        if let Self::Postgres(tx) = self {
            sqlx::query("SELECT pg_advisory_xact_lock(29992026)")
                .execute(&mut **tx)
                .await?;
        }

        Ok(())
    }
}
