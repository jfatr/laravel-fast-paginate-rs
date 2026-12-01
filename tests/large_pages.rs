//! A page with more models than a database binds parameters in one statement.

#![allow(missing_docs)]

mod common;

use common::*;
use laravel::db;
use laravel_fast_paginate::FastPaginate;

#[laravel::test(app = sqlite)]
async fn a_page_past_the_bind_limit_matches_paginate() -> laravel::Result<()> {
    // SQLite binds at most 32766 parameters per statement by default.
    db::query!(
        "insert into posts (user_id, title, views)
         with recursive n(i) as (select 1 union all select i + 1 from n where i < 33000)
         select 1, 'Bulk', i from n"
    )
    .statement()
    .await?;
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
