//! An ordering by a column's position written with a digit separator, which the key-only select
//! can't keep.

#![allow(missing_docs)]

mod common;

use common::*;
use laravel::db;

#[laravel::test(app = sqlite)]
async fn an_ordering_by_position_with_a_digit_separator_falls_back_to_paginate()
-> laravel::Result<()> {
    // SQLite reads `0_3` as the integer 3: `posts.title` in `select posts.*`, but out of range in
    // `select posts.id`.
    assert_falls_back(|| {
        Post::query()
            .order_by(db::raw!(r#"0_3 collate "nocase""#).desc())
            .order_by(Post::id)
    })
    .await
}
