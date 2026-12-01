//! A row past the page that `simple_paginate` reads to tell whether another page follows.

#![allow(missing_docs)]

mod common;

use common::*;
use laravel::db;
use laravel_fast_paginate::FastPaginate;

#[laravel::test(app = sqlite)]
async fn an_unreadable_row_after_the_page_reads_only_its_key() -> laravel::Result<()> {
    // Post 2's title isn't text, so it can't be read into a `Post`.
    db::query!("update posts set title = x'ff' where id = 2")
        .statement()
        .await?;
    let query = || Post::query().order_by(Post::id);

    let standard = query().simple_paginate(1).page(1).await;
    assert!(
        standard.is_err(),
        "simple_paginate reads post 2: {standard:?}"
    );
    let queries = record_queries();
    let fast = query().simple_fast_paginate(1).page(1).await;
    let recorded = take(&queries);
    assert!(
        recorded
            .iter()
            .any(|sql| sql.starts_with("select `posts`.`id` from `posts`")),
        "didn't run the key query: {recorded:#?}"
    );
    // Like the PHP package, the fast variant reads only post 2's key, which tells that another
    // page follows, and doesn't load post 2 itself.
    let fast = fast?;
    assert_eq!(fast.items().len(), 1);
    assert_eq!(fast.items()[0].id, 1);
    assert!(fast.has_more_pages());
    Ok(())
}
