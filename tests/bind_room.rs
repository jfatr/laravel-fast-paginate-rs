//! A query whose own filters leave room for only a few of the page's keys per model query.

#![allow(missing_docs)]

mod common;

use common::*;
use laravel_fast_paginate::FastPaginate;

#[laravel::test(app = sqlite)]
async fn a_filter_two_values_short_of_the_bind_limit_still_defers() -> laravel::Result<()> {
    // SQLite binds at most 32766 parameters per statement by default, and the compiled `limit` and
    // `offset` are inlined: the model query has room for two keys at a time.
    let ids: Vec<i64> = (1..=40).cycle().take(32_764).collect();
    let query = || {
        Post::query()
            .filter(Post::id.is_in(ids.clone()))
            .order_by(Post::id)
    };
    let queries = record_queries();
    for page in 1..=3 {
        take(&queries);
        let fast = query().fast_paginate(5).page(page).await?;
        let recorded = take(&queries);
        assert!(deferred(&recorded), "page {page} didn't defer");
        assert_eq!(
            model_queries(&recorded),
            3,
            "two keys per model query: {recorded:#?}"
        );
        assert_same(&fast, &query().paginate(5).page(page).await?);

        take(&queries);
        let simple_fast = query().simple_fast_paginate(5).page(page).await?;
        let recorded = take(&queries);
        assert!(deferred(&recorded), "simple page {page} didn't defer");
        assert_eq!(
            model_queries(&recorded),
            3,
            "two keys per model query: {recorded:#?}"
        );
        assert_same(&simple_fast, &query().simple_paginate(5).page(page).await?);
    }
    Ok(())
}
