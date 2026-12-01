//! An ordering by a column's position in the select list, which the key-only select can't keep.

#![allow(missing_docs)]

mod common;

use common::*;
use laravel::db;

#[laravel::test(app = sqlite)]
async fn an_ordering_by_position_falls_back_to_paginate() -> laravel::Result<()> {
    // `3` is `posts.title` in `select posts.*`, but out of range in `select posts.id`.
    assert_falls_back(|| {
        Post::query()
            .order_by(db::raw!("3").desc())
            .order_by(Post::id)
    })
    .await
}
