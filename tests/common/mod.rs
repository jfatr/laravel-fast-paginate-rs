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

db::migrations!(pub fn migrations = "tests/migrations");

/// An application on an in-memory SQLite database with 3 users, 40 posts, their comments and
/// 2 tags.
pub fn sqlite() -> Application {
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_env("DB_CONNECTION", "sqlite")
        .with_env("DATABASE_URL", "sqlite::memory:")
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
    for name in ["Ann", "Bob", "Cid"] {
        create!(User { name }).await?;
    }
    for name in ["rust", "php"] {
        create!(Tag { name }).await?;
    }
    for index in 1..=40_i64 {
        // Titles repeat and views jump around, so orderings have ties and differ from the key's.
        let post = create!(Post {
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
    Ok(())
}

/// Record the SQL of every query from now on.
pub fn record_queries() -> Arc<Mutex<Vec<String>>> {
    let queries = Arc::new(Mutex::new(Vec::new()));
    let recorded = Arc::clone(&queries);
    db::listen(move |query| recorded.lock().unwrap().push(query.sql.clone()));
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

/// Whether `queries` paged through the keys and then loaded the models by key. SQLite's grammar
/// quotes identifiers with backticks.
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
