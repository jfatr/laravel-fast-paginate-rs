//! laravel-rust 0.5 repeats a query once when its connection drops. This drops it at the worst
//! moment, when the server has run the statement and its reply is lost, in each query of a page.
//!
//! It runs on the server of `POSTGRES_URL` or `MYSQL_URL`: SQLite has no connection to lose. The
//! application doesn't use `refresh_database`, which runs each test in a transaction, where the
//! framework repeats nothing.

#![allow(missing_docs)]

mod common;

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use common::assert_same;
use laravel::Application;
use laravel::config::database::ConnectionConfig;
use laravel::db::{self, Driver, Values};
use laravel::model::model;
use laravel_fast_paginate::FastPaginate;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

#[model(connection = "proxied")]
pub struct Parcel {
    pub id: i64,
    pub weight: i64,
}

fn app() -> Application {
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_env("DB_CONNECTION", "sqlite")
        .with_env("DATABASE_URL", "sqlite::memory:")
        .create()
}

/// A proxy in front of the database server that can lose a reply.
#[derive(Clone, Default)]
struct Proxy(Arc<Mutex<Fault>>);

#[derive(Default)]
struct Fault {
    /// A part of the statement whose reply is lost, until it's prepared.
    statement: Option<String>,
    lost: usize,
}

impl Proxy {
    fn fault(&self) -> MutexGuard<'_, Fault> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Lose the reply to the next execution of a statement that contains `statement`.
    fn lose_reply_to(&self, statement: &str) -> laravel::Result<()> {
        // A new connection has no prepared statements, so the statement's text goes by again.
        db::connection("proxied")?.disconnect();
        *self.fault() = Fault {
            statement: Some(statement.to_owned()),
            lost: 0,
        };
        Ok(())
    }

    /// Whether `sent` prepares the statement to fail. That disarms the fault, so the statement's
    /// second run, on a new connection, goes through.
    fn prepares(&self, sent: &[u8]) -> bool {
        let mut fault = self.fault();
        let found = fault.statement.as_ref().is_some_and(|statement| {
            sent.windows(statement.len())
                .any(|window| window == statement.as_bytes())
        });
        if found {
            fault.statement = None;
        }
        found
    }

    async fn serve(self, mut client: TcpStream, server: String) -> std::io::Result<()> {
        let mut server = TcpStream::connect(server).await?;
        let (mut from_client, mut from_server) = (vec![0; 65536], vec![0; 65536]);
        // Both drivers prepare a statement in one round trip and execute it in the next.
        let mut prepared = false;
        loop {
            tokio::select! {
                read = client.read(&mut from_client) => {
                    let sent = &from_client[..read?];
                    if sent.is_empty() {
                        return Ok(());
                    }
                    server.write_all(sent).await?;
                    if prepared {
                        // The server replies once it has run the statement.
                        if server.read(&mut from_server).await? > 0 {
                            self.fault().lost += 1;
                        }
                        return Ok(());
                    }
                    prepared = self.prepares(sent);
                }
                read = server.read(&mut from_server) => {
                    let replied = &from_server[..read?];
                    if replied.is_empty() {
                        return Ok(());
                    }
                    client.write_all(replied).await?;
                }
            }
        }
    }
}

/// `url` pointed at `port` on this machine without TLS, which would hide the statements from the
/// proxy, and the server it named.
fn through(url: &str, port: u16) -> (String, String) {
    let (default_port, plain) = if url.starts_with("mysql") {
        (":3306", "ssl-mode=disabled")
    } else {
        (":5432", "sslmode=disable")
    };
    let start = url.find("://").expect("a URL") + 3;
    let end = url[start..].find('/').map_or(url.len(), |at| start + at);
    let host = url[start..end]
        .rfind('@')
        .map_or(start, |at| start + at + 1);
    let mut server = url[host..end].to_owned();
    if !server.contains(':') {
        server.push_str(default_port);
    }
    let path = url[end..].split('?').next().unwrap_or_default();
    (
        format!("{}127.0.0.1:{port}{path}?{plain}", &url[..host]),
        server,
    )
}

/// The `proxied` connection to the server at `url`, with ten parcels.
async fn proxied(url: &str) -> laravel::Result<Proxy> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let (url, server) = through(url, listener.local_addr()?.port());
    let proxy = Proxy::default();
    let serving = proxy.clone();
    tokio::spawn(async move {
        while let Ok((client, _)) = listener.accept().await {
            tokio::spawn(serving.clone().serve(client, server.clone()));
        }
    });

    db::manager().add_connection("proxied", ConnectionConfig::new(url));
    let connection = db::connection("proxied")?;
    for sql in [
        "drop table if exists parcels",
        "create table parcels (id bigint primary key, weight bigint not null)",
    ] {
        connection.query(sql).unprepared().await?;
    }
    let rows: Vec<Values> = (1..=10_i64)
        .map(|id| Values::new().set("id", id).set("weight", id * 7 % 5))
        .collect();
    connection.table("parcels").insert(rows).await?;
    Ok(proxy)
}

#[laravel::test(app = app)]
async fn a_page_survives_a_lost_connection_in_any_of_its_queries() -> laravel::Result<()> {
    let Ok(url) = std::env::var("POSTGRES_URL").or_else(|_| std::env::var("MYSQL_URL")) else {
        return Ok(());
    };
    let proxy = proxied(&url).await?;
    let quote = match db::connection("proxied")?.driver() {
        Driver::Postgres => '"',
        _ => '`',
    };
    // Only the key query selects the key alone, and only the model query looks keys up.
    let (count, keys, models) = (
        "count(*)",
        format!("{quote}id{quote} from"),
        format!("{quote}id{quote} in ("),
    );
    let query = || {
        Parcel::query()
            .order_by(Parcel::weight)
            .order_by(Parcel::id)
    };
    let standard = query().paginate(3).page(2).await?;
    let simple_standard = query().simple_paginate(3).page(2).await?;

    for statement in [count, &keys, &models] {
        proxy.lose_reply_to(statement)?;
        let fast = query().fast_paginate(3).page(2).await?;
        assert_eq!(proxy.fault().lost, 1, "`{statement}` ran twice");
        assert_same(&fast, &standard);
    }
    for statement in [&keys, &models] {
        proxy.lose_reply_to(statement)?;
        let simple_fast = query().simple_fast_paginate(3).page(2).await?;
        assert_eq!(proxy.fault().lost, 1, "`{statement}` ran twice");
        assert_same(&simple_fast, &simple_standard);
    }

    // In a transaction the page fails instead, whichever query lost its connection.
    for statement in [count, &keys, &models] {
        proxy.lose_reply_to(statement)?;
        let page = db::connection("proxied")?
            .transaction(async |_| query().fast_paginate(3).page(2).await)
            .await;
        assert_eq!(proxy.fault().lost, 1, "`{statement}` lost its reply");
        assert!(page.is_err(), "`{statement}` repeated in a transaction");
    }

    db::connection("proxied")?
        .query("drop table parcels")
        .unprepared()
        .await?;
    Ok(())
}
