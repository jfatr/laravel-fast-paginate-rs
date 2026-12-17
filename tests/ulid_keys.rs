//! Models keyed by a ULID, which laravel-rust 0.4 stores and binds in lowercase.

#![allow(missing_docs)]

mod common;

use common::*;
use laravel::db;
use laravel::model::create;
use laravel_fast_paginate::FastPaginate;

fn notes() -> db::Builder<Note> {
    Note::query().order_by(Note::rank).order_by(Note::id)
}

/// Whether `recorded` paged through the notes' keys and then loaded the notes by key, without
/// reading the page again with the standard paginator.
fn deferred_notes(recorded: &[String]) -> bool {
    let full_rows = |sql: &&String| sql.starts_with("select `notes`.`id`, ");
    recorded
        .iter()
        .any(|sql| sql.starts_with("select `notes`.`id` from `notes`"))
        && recorded
            .iter()
            .filter(full_rows)
            .all(|sql| sql.contains(" in ("))
}

/// Every page of the notes, one past the last included, matches the standard paginators, and
/// whether the pages that hold notes deferred (else they fell back to the standard paginators).
async fn assert_pages(defer: bool) -> laravel::Result<()> {
    let queries = record_queries();
    for page in 1..=4 {
        take(&queries);
        let fast = notes().fast_paginate(4).page(page).await?;
        let simple_fast = notes().simple_fast_paginate(4).page(page).await?;
        let recorded = take(&queries);
        if !fast.items().is_empty() {
            assert_eq!(
                deferred_notes(&recorded),
                defer,
                "page {page}: {recorded:#?}"
            );
        }
        assert_same(&fast, &notes().paginate(4).page(page).await?);
        assert_same(&simple_fast, &notes().simple_paginate(4).page(page).await?);
    }
    Ok(())
}

#[laravel::test(app = app)]
async fn ulid_keys_defer() -> laravel::Result<()> {
    for rank in [3_i64, 1, 2, 1, 3, 2, 1, 3, 2, 1] {
        create!(Note {
            title: format!("Note {rank}"),
            rank,
        })
        .await?;
    }
    assert_pages(true).await
}

#[laravel::test(app = sqlite)]
async fn uppercase_ulid_keys_fall_back_to_paginate() -> laravel::Result<()> {
    // Keys that laravel-rust 0.3 stored are in uppercase. The key query reads them into
    // `Ulid`s, which bind in lowercase, so on a database that compares text by case (SQLite,
    // PostgreSQL) the model query finds none of them, and the page falls back to `paginate`,
    // which reads the rows themselves.
    for (index, rank) in (0_u64..).zip([2_i64, 1, 2, 1, 2, 1]) {
        let id = format!("01JFZ0000000000000000000{index:02}");
        db::table("notes")
            .insert(
                db::Values::new()
                    .set("id", id)
                    .set("title", format!("Note {rank}"))
                    .set("rank", rank),
            )
            .await?;
    }
    assert_pages(false).await
}
