//! A page with more models than a database binds parameters in one statement.

#![allow(missing_docs)]

mod common;

use common::*;
use laravel::db;
use laravel_fast_paginate::FastPaginate;

#[laravel::test(app = app)]
async fn a_page_past_the_bind_limit_matches_paginate() -> laravel::Result<()> {
    // SQLite binds at most 32766 parameters per statement by default. The rows go in a thousand
    // at a time: MySQL stops a recursive query after 1000 iterations by default.
    for start in (1..=33_000_i64).step_by(1000) {
        let rows: Vec<db::Values> = (start..start + 1000)
            .map(|views| {
                db::Values::new()
                    .set("user_id", 1)
                    .set("title", "Bulk")
                    .set("views", views)
            })
            .collect();
        db::table("posts").insert(rows).await?;
    }
    let query = || Post::query().order_by(Post::id);
    let queries = record_queries();

    let fast = query().fast_paginate(33_000).await?;
    let recorded = take(&queries);
    assert!(deferred(&recorded), "didn't defer");
    assert_eq!(
        model_queries(&recorded),
        33,
        "one model query per 1000 keys"
    );
    assert_same(&fast, &query().paginate(33_000).await?);

    take(&queries);
    let simple_fast = query().simple_fast_paginate(33_000).await?;
    let recorded = take(&queries);
    assert!(deferred(&recorded), "simple didn't defer");
    assert_eq!(
        model_queries(&recorded),
        33,
        "one model query per 1000 keys"
    );
    assert_same(&simple_fast, &query().simple_paginate(33_000).await?);
    Ok(())
}
