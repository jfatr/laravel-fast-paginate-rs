//! Vector searches by text. laravel-rust 0.5 keeps the text out of the SQL and its bindings until
//! the query runs, so it must reach the count, the key query and the model query, each time in its
//! own place among the other bindings.

#![allow(missing_docs)]

mod common;

use common::*;
use laravel::ai;
use laravel::db::{self, Driver, Vector, values};
use laravel::model::model;
use laravel_fast_paginate::FastPaginate;

const WINE: &str = "Napa Valley wineries";
const RUST: &str = "Rust web framework";

#[model]
pub struct Chapter {
    pub id: i64,
    pub embedding: Vector,
}

/// The id of the chapter `step` steps away from [`WINE`], so the ids don't follow the similarity.
fn id(step: i64) -> i64 {
    step * 5 % 13 + 1
}

/// Thirteen chapters turning in equal steps from [`WINE`] towards [`RUST`], which are at a right
/// angle, and the fake that embeds the texts of the searches.
async fn chapters() -> laravel::Result<ai::EmbeddingsFake> {
    let connection = db::default_connection()?;
    for sql in [
        "create extension if not exists vector",
        "create table chapters (id bigint primary key, embedding vector(2) not null)",
    ] {
        connection.query(sql).unprepared().await?;
    }
    for step in 0..13_i16 {
        let angle = f32::from(step) * std::f32::consts::FRAC_PI_2 / 13.0;
        let embedding = Vector::from(vec![angle.cos(), angle.sin()]);
        db::table("chapters")
            .insert(values! { id: id(step.into()), embedding: db::vector(embedding) })
            .await?;
    }
    Ok(ai::fake_embeddings().reply_with(|request| {
        request
            .texts()
            .into_iter()
            .map(|text| {
                ai::Embedding::new(match text {
                    WINE => vec![1.0, 0.0],
                    _ => vec![0.0, 1.0],
                })
            })
            .collect()
    }))
}

/// Whether `recorded` paged through the chapters' keys and then loaded only the chapters with
/// those keys.
fn deferred_chapters(recorded: &[String]) -> bool {
    let mut models = recorded
        .iter()
        .filter(|sql| sql.starts_with("select `chapters`.`id`, "))
        .peekable();
    recorded
        .iter()
        .any(|sql| sql.starts_with("select `chapters`.`id` from `chapters`"))
        && models.peek().is_some()
        && models.all(|sql| sql.contains("`chapters`.`id` in ("))
}

/// The pages of `query` defer, match the standard paginators and hold the chapters `expected`.
async fn assert_searches(
    query: impl Fn() -> db::Builder<Chapter>,
    expected: &[i64],
) -> laravel::Result<()> {
    let queries = record_queries();
    for (page, expected) in (1..).zip(expected.chunks(4)) {
        take(&queries);
        let fast = query().fast_paginate(4).page(page).await?;
        let recorded = take(&queries);
        assert!(deferred_chapters(&recorded), "page {page}: {recorded:#?}");
        let ids: Vec<i64> = fast.items().iter().map(|chapter| chapter.id).collect();
        assert_eq!(ids, expected, "page {page}");
        assert_same(&fast, &query().paginate(4).page(page).await?);

        take(&queries);
        let simple = query().simple_fast_paginate(4).page(page).await?;
        let recorded = take(&queries);
        assert!(deferred_chapters(&recorded), "simple {page}: {recorded:#?}");
        assert_same(&simple, &query().simple_paginate(4).page(page).await?);
    }
    let total = query().fast_paginate(4).await?.total();
    assert_eq!(total, expected.len() as u64);
    Ok(())
}

#[laravel::test(app = app)]
async fn a_search_by_text_defers() -> laravel::Result<()> {
    if db::default_connection()?.driver() != Driver::Postgres {
        // No vectors here: the query doesn't compile, and both paginators say so.
        let query = || Chapter::query().similar_to(Chapter::embedding, WINE, 0.5);
        let fast = query().fast_paginate(4).await.unwrap_err();
        let standard = query().paginate(4).await.unwrap_err();
        assert_eq!(fast.to_string(), standard.to_string());
        return Ok(());
    }
    let fake = chapters().await?;

    // The text is bound twice, in the filter and in the ordering, and the page's keys go between
    // them in the model query. A similarity of 0.5 is 60 degrees, a little over 8 steps.
    let near_wine = || {
        Chapter::query()
            .filter(Chapter::id.gt(0))
            .similar_to(Chapter::embedding, WINE, 0.5)
            .filter(Chapter::id.lt(100))
    };
    near_wine().fast_paginate(4).await?;
    // The framework caches the embedding: three queries, one request to the provider.
    fake.assert_generated_times(1);
    let steps = |steps: std::ops::Range<i64>| steps.map(id).collect::<Vec<_>>();
    assert_searches(near_wine, &steps(0..9)).await?;

    // Two texts, each in its place: over 60 degrees from one, ordered by the other.
    let far_from_rust = || {
        Chapter::query()
            .filter(Chapter::embedding.cosine_distance(RUST).gt(0.5))
            .filter(Chapter::id.ne(id(2)))
            .order_by(Chapter::embedding.cosine_distance(WINE))
            .order_by(Chapter::id)
    };
    let expected: Vec<i64> = (0..5).filter(|step| *step != 2).map(id).collect();
    assert_searches(far_from_rust, &expected).await
}
