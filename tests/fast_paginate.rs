//! `fast_paginate` and `simple_fast_paginate` against the query's own `paginate` and
//! `simple_paginate`.

#![allow(missing_docs)]

mod common;

use common::*;
use laravel::db::{self, col};
use laravel::testing::prelude::*;
use laravel_fast_paginate::FastPaginate;

/// Every page of `query`, one past the last included, matches the standard paginator, through
/// the deferred join (simple pages too). A page past the last runs only the count, as `paginate` does.
async fn assert_every_page_defers(query: impl Fn() -> db::Builder<Post>) -> laravel::Result<()> {
    let queries = record_queries();
    for page in 1..=6 {
        take(&queries);
        let fast = query().fast_paginate(7).page(page).await?;
        let recorded = take(&queries);
        if fast.items().is_empty() {
            assert_eq!(
                recorded.len(),
                1,
                "page {page} past the last: {recorded:#?}"
            );
        } else {
            assert!(
                deferred(&recorded),
                "page {page} didn't defer: {recorded:#?}"
            );
        }
        let standard = query().paginate(7).page(page).await?;
        assert_same(&fast, &standard);

        take(&queries);
        let fast = query().simple_fast_paginate(7).page(page).await?;
        let recorded = take(&queries);
        if !fast.items().is_empty() {
            assert!(
                deferred(&recorded),
                "simple page {page} didn't defer: {recorded:#?}"
            );
        }
        let standard = query().simple_paginate(7).page(page).await?;
        assert_same(&fast, &standard);
    }
    Ok(())
}

#[laravel::test(app = app)]
async fn pages_by_key_match_paginate() -> laravel::Result<()> {
    assert_every_page_defers(|| Post::query().order_by(Post::id)).await
}

#[laravel::test(app = sqlite)]
async fn an_unordered_query_matches_paginate() -> laravel::Result<()> {
    // Without an ordering, the rows come in the order the database picks. SQLite picks the same one
    // for both queries here; another database or plan may not, as documented (MySQL reads the
    // keys through the `user_id` index), so this runs on SQLite only.
    assert_every_page_defers(Post::query).await
}

#[laravel::test(app = app)]
async fn orderings_with_ties_keep_their_order() -> laravel::Result<()> {
    assert_every_page_defers(|| {
        Post::query()
            .order_by(Post::title.desc())
            .order_by(Post::views)
            .order_by(Post::id.desc())
    })
    .await
}

#[laravel::test(app = app)]
async fn filters_and_eager_loads_are_kept() -> laravel::Result<()> {
    assert_every_page_defers(|| {
        Post::query()
            .filter(Post::user_id.ne(2))
            .with((Post::comments, Post::user))
            .with_count(Post::comments)
            .order_by(Post::views.desc())
            .order_by(Post::id)
    })
    .await?;

    let page = Post::query()
        .with(Post::comments)
        .order_by(Post::id)
        .fast_paginate(5)
        .page(2)
        .await?;
    let counts: Vec<usize> = page
        .items()
        .iter()
        .map(|post| post.comments.iter().count())
        .collect();
    assert_eq!(counts, [2, 3, 0, 1, 2]);
    Ok(())
}

#[laravel::test(app = app)]
async fn constrained_eager_loads_are_kept() -> laravel::Result<()> {
    // laravel-rust 0.4: `with_where` filters the loaded relation, `with_required_where` also keeps
    // only the models with a matching related row (a `where exists` subquery), and
    // `with_count_where` counts the matching rows.
    let first = || Comment::body.like("Comment 0 %");
    assert_every_page_defers(|| {
        Post::query()
            .with_where(Post::comments, first())
            .with_count_where(Post::comments, first())
            .order_by(Post::title)
            .order_by(Post::id)
    })
    .await?;
    assert_every_page_defers(|| {
        Post::query()
            .with_required_where(Post::comments, Comment::body.like("Comment 2 %"))
            .order_by(Post::views.desc())
            .order_by(Post::id)
    })
    .await?;
    assert_every_page_defers(|| {
        Post::query()
            .with_required(Post::tags)
            .order_by(Post::id.desc())
    })
    .await?;

    let page = Post::query()
        .with_where(Post::comments, first())
        .order_by(Post::id)
        .fast_paginate(5)
        .page(2)
        .await?;
    let counts: Vec<usize> = page
        .items()
        .iter()
        .map(|post| post.comments.iter().count())
        .collect();
    assert_eq!(counts, [1, 1, 0, 1, 1]);
    Ok(())
}

#[laravel::test(app = app)]
async fn joins_are_kept() -> laravel::Result<()> {
    assert_every_page_defers(|| {
        Post::query()
            .join("users", col("users.id").eq(Post::user_id))
            .filter(col("users.name").ne("Bob"))
            .order_by(col("users.name").desc())
            .order_by(Post::id)
    })
    .await
}

#[laravel::test(app = app)]
async fn a_join_that_repeats_rows_repeats_their_models() -> laravel::Result<()> {
    // One row per comment: the same post appears once per comment, as with `paginate`.
    assert_every_page_defers(|| {
        Post::query()
            .join("comments", col("comments.post_id").eq(Post::id))
            .order_by(Post::id)
            .order_by(col("comments.id"))
    })
    .await
}

#[laravel::test(app = app)]
async fn interleaved_join_rows_keep_their_page_positions() -> laravel::Result<()> {
    // The first three posts have one, two and three comments respectively.
    // Ordering by comment text separates repeated keys within the same page.
    assert_every_page_defers(|| {
        Post::query()
            .join("comments", col("comments.post_id").eq(Post::id))
            .filter(Post::id.lt(4))
            .order_by(col("comments.body"))
            .order_by(col("comments.id"))
    })
    .await
}

#[laravel::test(app = app)]
async fn relation_queries_defer() -> laravel::Result<()> {
    let user = User::query().find_or_fail(2).await?;
    assert_every_page_defers(|| user.posts().order_by(Post::views).order_by(Post::id)).await?;

    assert_every_page_defers(|| {
        let tagged = db::table("post_tag")
            .select(["post_id"])
            .filter(col("tag_id").eq(2));
        Post::query()
            .filter(Post::id.is_in(tagged))
            .with(Post::tags)
            .order_by(Post::title)
            .order_by(Post::id)
    })
    .await?;
    let tag = Tag::query().find_or_fail(2).await?;
    let tagged = || tag.posts().query().order_by(Post::id.desc());
    assert_every_page_defers(tagged).await
}

#[laravel::test(app = app)]
async fn the_querys_own_limit_and_offset_are_replaced_as_paginate_does() -> laravel::Result<()> {
    assert_every_page_defers(|| Post::query().order_by(Post::id).limit(3).offset(30)).await
}

#[laravel::test(app = app)]
async fn grouped_queries_fall_back_to_paginate() -> laravel::Result<()> {
    // Grouped by the key, so PostgreSQL and MySQL accept the other selected columns.
    assert_falls_back(|| Post::query().group_by([Post::id]).order_by(Post::title)).await
}

#[laravel::test(app = app)]
async fn having_falls_back_to_paginate() -> laravel::Result<()> {
    assert_falls_back(|| {
        Post::query()
            .group_by([Post::id])
            // A grouped column: MySQL refuses one the `count` query's derived table doesn't select.
            .having(Post::id.gt(5))
            .order_by(Post::id)
    })
    .await
}

#[laravel::test(app = app)]
async fn unions_fall_back_to_paginate() -> laravel::Result<()> {
    assert_falls_back(|| {
        db::union([
            Post::query().filter(Post::user_id.eq(1)),
            Post::query().filter(Post::views.gt(10)),
        ])
        .order_by(Post::id)
    })
    .await
}

#[laravel::test(app = app)]
async fn distinct_queries_fall_back_to_paginate() -> laravel::Result<()> {
    assert_falls_back(|| {
        Post::query()
            .distinct()
            .order_by(Post::title)
            .order_by(Post::id)
    })
    .await
}

#[laravel::test(app = app)]
async fn subqueries_with_grouping_still_defer() -> laravel::Result<()> {
    assert_every_page_defers(|| {
        let commented = db::table("comments")
            .select(["post_id"])
            .group_by(["post_id"])
            .having(col("post_id").count().ge(2));
        Post::query()
            .filter(Post::id.is_in(commented))
            .order_by(Post::id)
    })
    .await
}

#[laravel::test(app = app)]
async fn an_empty_result_matches_paginate() -> laravel::Result<()> {
    let queries = record_queries();
    let query = || Post::query().filter(Post::views.gt(1000));
    let fast = query().fast_paginate(5).await?;
    assert_eq!(take(&queries).len(), 1, "only the count runs");
    assert_same(&fast, &query().paginate(5).await?);
    assert_eq!(fast.total(), 0);
    assert_same(
        &query().simple_fast_paginate(5).await?,
        &query().simple_paginate(5).await?,
    );
    Ok(())
}

#[laravel::test(app = app)]
async fn a_page_name_names_the_pages_of_both_paginators() -> laravel::Result<()> {
    let query = || Post::query().order_by(Post::id);
    let fast = query()
        .fast_paginate(5)
        .page_name("posts_page")
        .page(3)
        .await?;
    let standard = query().paginate(5).page_name("posts_page").page(3).await?;
    assert_same(&fast, &standard);
    assert_eq!(fast.page_name(), "posts_page");
    assert_eq!(
        fast.next_page_url().unwrap(),
        "http://localhost?posts_page=4"
    );
    assert_eq!(fast.total(), 40);
    assert_eq!(fast.items().first().map(|post| post.id), Some(11));

    let simple = query()
        .simple_fast_paginate(5)
        .page_name("posts_page")
        .page(8)
        .await?;
    assert!(!simple.has_more_pages());
    assert_same(
        &simple,
        &query()
            .simple_paginate(5)
            .page_name("posts_page")
            .page(8)
            .await?,
    );
    Ok(())
}

#[tokio::test]
async fn the_requests_page_and_query_string_reach_both_paginators() {
    let app = app();
    // The same response, but for the route's own path in the page URLs.
    let body = async |path: &str, other: &str| {
        app.get(path)
            .await
            .assert_ok()
            .text()
            .replace(other, "/posts/standard")
    };
    for page in ["1", "2", "9", "10", "nine", "0"] {
        let query = format!("?page={page}&sort=title");
        assert_eq!(
            body(&format!("/posts/fast{query}"), "/posts/fast").await,
            body(&format!("/posts/standard{query}"), "/posts/standard").await,
            "page {page}"
        );
        assert_eq!(
            body(&format!("/posts/simple-fast{query}"), "/posts/simple-fast").await,
            body(
                &format!("/posts/simple-standard{query}"),
                "/posts/simple-standard"
            )
            .await,
            "simple page {page}"
        );
    }
}

#[laravel::test(app = app)]
async fn a_key_whose_row_is_gone_fetches_the_page_again() -> laravel::Result<()> {
    // `random()` runs again in the model query, so it drops some of the page's rows, as a row
    // deleted between the two queries would. A row can't be deleted in between: `db::listen` is
    // synchronous and the test runs on one connection. All 40 rows survive with a
    // chance of 2^-40, and fewer than 40 of the 1040 rows match with a far smaller one.
    db::query!(
        "insert into posts (user_id, title, views)
         with recursive n(i) as (select 1 union all select i + 1 from n where i < 1000)
         select 1, 'Bulk', i from n"
    )
    .statement()
    .await?;
    let half = match driver() {
        db::Driver::Postgres => db::raw!("random() < 0.5"),
        db::Driver::MySql | db::Driver::MariaDb => db::raw!("rand() < 0.5"),
        db::Driver::Sqlite => db::raw!("abs(random()) % 2 = 0"),
    };
    let query = || Post::query().filter(half.clone()).order_by(Post::id);
    let queries = record_queries();

    let page = query().fast_paginate(40).await?;
    let recorded = take(&queries);
    assert_eq!(page.items().len(), 40);
    assert!(deferred(&recorded), "didn't defer: {recorded:#?}");
    let last = recorded.last().unwrap();
    assert!(
        last.starts_with("select `posts`.`id`, `posts`.`user_id`")
            && last.contains("limit")
            && !last.contains(" in ("),
        "the standard paginator didn't fetch the page again: {recorded:#?}"
    );

    let page = query().simple_fast_paginate(40).await?;
    let recorded = take(&queries);
    assert_eq!(page.items().len(), 40);
    assert!(deferred(&recorded), "didn't defer: {recorded:#?}");
    let last = recorded.last().unwrap();
    assert!(
        last.starts_with("select `posts`.`id`, `posts`.`user_id`")
            && last.contains("limit")
            && !last.contains(" in ("),
        "the standard paginator didn't fetch the page again: {recorded:#?}"
    );
    Ok(())
}
