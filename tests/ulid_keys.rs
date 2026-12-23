//! Models keyed by a ULID, which laravel-rust stores and binds in lowercase since 0.4.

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

#[laravel::test(app = app)]
async fn uppercase_ulid_keys_fall_back_to_paginate() -> laravel::Result<()> {
    // Keys that laravel-rust 0.3 stored are in uppercase. The key query reads them into `Ulid`s,
    // which bind in lowercase, so a database that compares text by case (SQLite, PostgreSQL) would
    // find none of them. They don't read back as the text stored, so the page falls back to
    // `paginate`, which reads the rows themselves, on every database.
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

/// Store the same ULID twice, as two rows that a case-sensitive database tells apart. Returns
/// `false` on MySQL and MariaDB, whose case-insensitive primary key takes only one of them.
async fn store_both_cases() -> laravel::Result<bool> {
    if matches!(driver(), db::Driver::MySql | db::Driver::MariaDb) {
        return Ok(false);
    }
    for (id, title, rank) in [
        ("01JFZ00000000000000000000A", "upper", 1_i64),
        ("01jfz00000000000000000000a", "lower", 2),
    ] {
        db::table("notes")
            .insert(
                db::Values::new()
                    .set("id", id)
                    .set("title", title)
                    .set("rank", rank),
            )
            .await?;
    }
    Ok(true)
}

/// Pages of one and two rows of `query` match the standard paginators without deferring: the
/// uppercase key binds as the lowercase one, which would load the other row.
async fn assert_both_cases_fall_back<M>(query: impl Fn() -> db::Builder<M>) -> laravel::Result<()>
where
    M: laravel::model::Model + serde::Serialize,
    M::Key: Into<db::Value<'static>>,
{
    let queries = record_queries();
    for per_page in [1, 2] {
        take(&queries);
        let fast = query().fast_paginate(per_page).await?;
        let simple_fast = query().simple_fast_paginate(per_page).await?;
        let recorded = take(&queries);
        assert!(!deferred_notes(&recorded), "{per_page}: {recorded:#?}");
        assert_same(&fast, &query().paginate(per_page).await?);
        assert_same(&simple_fast, &query().simple_paginate(per_page).await?);
    }
    Ok(())
}

#[laravel::test(app = app)]
async fn a_ulid_stored_in_both_cases_keeps_its_own_row() -> laravel::Result<()> {
    if !store_both_cases().await? {
        return Ok(());
    }
    assert_both_cases_fall_back(notes).await
}

#[laravel::test(app = app)]
async fn a_newtype_key_is_checked_as_the_value_it_binds_as() -> laravel::Result<()> {
    // `NoteId` displays the uppercase key as it's stored, but binds as the lowercase `Ulid`.
    if !store_both_cases().await? {
        return Ok(());
    }
    assert_both_cases_fall_back(|| {
        UpperNote::query()
            .order_by(UpperNote::rank)
            .order_by(UpperNote::id)
    })
    .await
}
