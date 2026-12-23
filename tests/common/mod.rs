#![allow(dead_code)]

use std::sync::{Arc, Mutex};

use laravel::Application;
use laravel::db;
use laravel::http::Json;
use laravel::model::{BelongsTo, BelongsToMany, HasMany, create, model};
use laravel::pagination::{Paginator, SimplePaginator};
use laravel_fast_paginate::FastPaginate;
use serde::Serialize;

#[model]
pub struct User {
    pub id: i64,
    pub name: String,
    #[has_many]
    pub posts: HasMany<Post>,
}

#[model]
pub struct Post {
    pub id: i64,
    pub user_id: i64,
    pub title: String,
    pub views: i64,
    #[belongs_to]
    pub user: BelongsTo<User>,
    #[has_many]
    pub comments: HasMany<Comment>,
    #[belongs_to_many]
    pub tags: BelongsToMany<Tag>,
}

#[model]
pub struct Comment {
    pub id: i64,
    pub post_id: i64,
    pub body: String,
}

#[model]
pub struct Tag {
    pub id: i64,
    pub name: String,
    #[belongs_to_many]
    pub posts: BelongsToMany<Post>,
}

/// A model keyed by a ULID, which laravel-rust stores and binds in lowercase since 0.4.
#[model]
pub struct Note {
    pub id: laravel::str::Ulid,
    pub title: String,
    pub rank: i64,
}

/// A ULID key that displays in uppercase, as the `ulid` crate does, and binds as the lowercase
/// `Ulid` it wraps.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, serde::Deserialize, laravel::Newtype,
)]
pub struct NoteId(pub laravel::str::Ulid);

impl std::fmt::Display for NoteId {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}", self.0.to_string().to_uppercase())
    }
}

/// The notes again, keyed by a [`NoteId`].
#[model(table = "notes")]
pub struct UpperNote {
    pub id: NoteId,
    pub title: String,
    pub rank: i64,
}

db::migrations!(pub fn migrations = "tests/migrations");

/// The application the behaviour tests run on, with 3 users, 40 posts, their comments and 2 tags:
/// PostgreSQL when `POSTGRES_URL` is set, else MySQL when `MYSQL_URL` is set, else in-memory
/// SQLite. A server run needs the driver's feature and `--test-threads=1`, because every test
/// refreshes the one server database.
pub fn app() -> Application {
    if let Ok(url) = std::env::var("POSTGRES_URL") {
        on("pgsql", &url)
    } else if let Ok(url) = std::env::var("MYSQL_URL") {
        on("mysql", &url)
    } else {
        sqlite()
    }
}

/// The same application on in-memory SQLite, for the tests of SQLite's own SQL.
pub fn sqlite() -> Application {
    on("sqlite", "sqlite::memory:")
}

/// The application on the database at `url`.
pub fn on(connection: &str, url: &str) -> Application {
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_env("DB_CONNECTION", connection)
        .with_env("DATABASE_URL", url)
        .with_migrations(migrations())
        .refresh_database()
        .seed(seed)
        .with_routing(|routing, _| {
            routing.routes(|route| {
                route.get("/posts/fast", fast);
                route.get("/posts/standard", standard);
                route.get("/posts/simple-fast", simple_fast);
                route.get("/posts/simple-standard", simple_standard);
            });
        })
        .create()
}

/// The driver of the default connection.
pub fn driver() -> db::Driver {
    db::default_connection().unwrap().driver()
}

fn listing() -> db::Builder<Post> {
    Post::query()
        .filter(Post::views.gt(2))
        .with(Post::comments)
        .order_by(Post::title)
        .order_by(Post::id.desc())
}

async fn fast() -> laravel::Result<Json<Paginator<Post>>> {
    Ok(Json(listing().fast_paginate(4).await?.with_query_string()))
}

async fn standard() -> laravel::Result<Json<Paginator<Post>>> {
    Ok(Json(listing().paginate(4).await?.with_query_string()))
}

async fn simple_fast() -> laravel::Result<Json<SimplePaginator<Post>>> {
    Ok(Json(listing().simple_fast_paginate(4).await?))
}

async fn simple_standard() -> laravel::Result<Json<SimplePaginator<Post>>> {
    Ok(Json(listing().simple_paginate(4).await?))
}

async fn seed() -> laravel::Result<()> {
    // Explicit ids: on PostgreSQL and MySQL the database outlives each test, and its
    // auto-increment keeps counting, so generated ids would drift from the ids the tests name.
    for (id, name) in (1_i64..).zip(["Ann", "Bob", "Cid"]) {
        create!(User { id, name }).await?;
    }
    for (id, name) in (1_i64..).zip(["rust", "php"]) {
        create!(Tag { id, name }).await?;
    }
    for index in 1..=40_i64 {
        // Titles repeat and views jump around, so orderings have ties and differ from the key's.
        let post = create!(Post {
            id: index,
            user_id: index % 3 + 1,
            title: format!("Post {}", index % 7),
            views: index * 13 % 17,
        })
        .await?;
        for tag_id in [1, 2].into_iter().filter(|tag| index % (tag + 1) == 0) {
            db::table("post_tag")
                .insert(
                    db::Values::new()
                        .set("post_id", post.id)
                        .set("tag_id", tag_id),
                )
                .await?;
        }
        for comment in 0..index % 4 {
            create!(Comment {
                post_id: post.id,
                body: format!("Comment {comment} on {}", post.id),
            })
            .await?;
        }
    }
    // MySQL moves its auto-increment past an explicit id; PostgreSQL's sequences need a nudge so
    // the rows a test inserts don't reuse the seeded ids.
    let connection = db::default_connection()?;
    if connection.driver() == db::Driver::Postgres {
        connection
            .query(
                "select setval(pg_get_serial_sequence('users', 'id'), 3), \
                 setval(pg_get_serial_sequence('tags', 'id'), 2), \
                 setval(pg_get_serial_sequence('posts', 'id'), 40)",
            )
            .select()
            .await?;
    }
    Ok(())
}

/// Record the SQL of every query from now on.
pub fn record_queries() -> Arc<Mutex<Vec<String>>> {
    let queries = Arc::new(Mutex::new(Vec::new()));
    let recorded = Arc::clone(&queries);
    // PostgreSQL quotes identifiers with double quotes; the assertions read them as backticks, as
    // SQLite and MySQL write them.
    db::listen(move |query| recorded.lock().unwrap().push(query.sql.replace('"', "`")));
    queries
}

/// The SQL recorded since the last call, emptying the record.
pub fn take(queries: &Arc<Mutex<Vec<String>>>) -> Vec<String> {
    std::mem::take(&mut *queries.lock().unwrap())
}

/// Assert that two paginators serialize the same: items, total, pages and URLs.
#[track_caller]
pub fn assert_same(fast: &impl Serialize, standard: &impl Serialize) {
    let fast = serde_json::to_value(fast).unwrap();
    let standard = serde_json::to_value(standard).unwrap();
    assert_eq!(fast, standard);
}

/// Whether `queries` paged through the keys and then loaded the models by key.
pub fn deferred(queries: &[String]) -> bool {
    let keys = queries
        .iter()
        .position(|sql| sql.starts_with("select `posts`.`id` from `posts`"));
    keys.is_some_and(|keys| {
        queries[keys + 1..].iter().any(|sql| {
            sql.starts_with("select `posts`.`id`, `posts`.`user_id`")
                && sql.contains("`posts`.`id` in (")
        })
    })
}

/// `query` takes the standard paginator, with the same pages.
pub async fn assert_falls_back(
    query: impl Fn() -> laravel::db::Builder<Post>,
) -> laravel::Result<()> {
    let queries = record_queries();
    for page in 1..=3 {
        take(&queries);
        let fast = query().fast_paginate(5).page(page).await?;
        let simple_fast = query().simple_fast_paginate(5).page(page).await?;
        let recorded = take(&queries);
        assert!(!deferred(&recorded), "page {page} deferred: {recorded:#?}");

        assert_same(&fast, &query().paginate(5).page(page).await?);
        assert_same(&simple_fast, &query().simple_paginate(5).page(page).await?);
    }
    Ok(())
}

/// How many model queries, restricted to a chunk of keys, `recorded` holds.
pub fn model_queries(recorded: &[String]) -> usize {
    recorded
        .iter()
        .filter(|sql| {
            sql.starts_with("select `posts`.`id`, `posts`.`user_id`") && sql.contains(" in (")
        })
        .count()
}
