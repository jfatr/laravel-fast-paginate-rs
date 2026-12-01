//! A query whose own filters bind nearly as many parameters as the database takes per statement.

#![allow(missing_docs)]

mod common;

use common::*;

#[laravel::test(app = sqlite)]
async fn a_filter_near_the_bind_limit_falls_back_to_paginate() -> laravel::Result<()> {
    // SQLite binds at most 32766 parameters per statement by default: the filter takes them all,
    // so the model query has no room left for the page's keys.
    assert_falls_back(|| {
        Post::query()
            .filter(Post::id.is_in(vec![1_i64; 32_766]))
            .order_by(Post::id)
    })
    .await
}
