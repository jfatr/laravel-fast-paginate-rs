# laravel-fast-paginate

Fast pagination for [laravel-rust](https://docs.rs/laravel-rust) model queries, ported from
[`aaronfrancis/fast-paginate`](https://github.com/aaronfrancis/fast-paginate).

`limit`/`offset` pagination slows down as the offset grows, because the database reads every
skipped row in full. Fast pagination uses a *deferred join*: it pages through the primary keys alone,
which an index can answer without touching the rows, and then loads the page's models by key.
The result is the same `Paginator` / `SimplePaginator` that the query's own `paginate` and
`simple_paginate` return.

```toml
[dependencies]
laravel = { package = "laravel-rust", version = "0.1", features = ["database-sqlite"] }
laravel-fast-paginate = { git = "…" }
```

Requires Rust 1.99 and laravel-rust 0.1.1 or later. The dependency on laravel-rust is a caret
requirement, so it combines with any 0.1.x application from 0.1.1 on. The crate's
`database-sqlite` (default), `database-postgres` and `database-mysql` features only matter when it
is built on its own; an application already picks its driver on its own `laravel` dependency.

## Example

```rust,ignore
use laravel::http::Json;
use laravel::model::{BelongsTo, HasMany, model};
use laravel::pagination::Paginator;
use laravel_fast_paginate::FastPaginate;

#[model]
pub struct Post {
    pub id: i64,
    pub user_id: i64,
    pub title: String,
    #[belongs_to]
    pub user: BelongsTo<User>,
    #[has_many]
    pub comments: HasMany<Comment>,
}

// GET /posts?page=40
async fn index() -> laravel::Result<Json<Paginator<Post>>> {
    let posts = Post::query()
        .filter(Post::user_id.ne(2))
        .with(Post::user)
        .with_count(Post::comments)
        .order_by(Post::title)
        .order_by(Post::id.desc())
        .fast_paginate(15) // instead of `.paginate(15)`
        .await?;

    Ok(Json(posts.with_query_string()))
}
```

`simple_fast_paginate` stands in for `simple_paginate` the same way. Both take the framework's
page options before `.await`:

```rust,ignore
let page = Post::query()
    .order_by(Post::id)
    .simple_fast_paginate(50)
    .page_name("posts_page") // read and write `?posts_page=` instead of `?page=`
    .page(3)                 // fetch page 3 instead of the request's
    .await?;
```

## How it works

For `Post::query().filter(..).order_by(Post::title).fast_paginate(15)` on page 3, the crate runs:

```sql
select count(*) as `aggregate` from `posts` where ...;                               -- total
select `posts`.`id` from `posts` where ... order by `posts`.`title` asc limit 15 offset 30;  -- keys
select `posts`.* from `posts` where ... and `posts`.`id` in (?, ?, ...) order by ...;      -- models
```

followed by the queries of the eager loads (`with`, `with_count`, ...), as `paginate` runs them.

- The **key query** is the model query with its select replaced by the model's key
  (`Builder::select_column`), paginated by the framework's own `paginate` / `simple_paginate`. So
  the total, the page number (`?page=`, `page`, `page_name`), the page URLs and `has_more_pages`
  come from the framework, unchanged.
- The **model query** is the original query, with its filters, joins and eager loads, restricted to
  the page's keys (`Builder::find_many`). Each model then takes its key's place, so the order is the
  key query's, which is the original ordering. A key that repeats on the page, as a join can make it,
  repeats its model, as `paginate` does.
- When a key's row is gone by the model query (deleted in between), the page is fetched again with
  the standard paginator, so a page never has fewer models than its total and URLs promise.

### When it falls back to the standard paginator

Like the PHP package, a query that the deferred join can't reproduce row for row runs the query's
own `paginate` / `simple_paginate`, with the same result:

- a top-level `group by` or `having` (each row isn't one model);
- a `union` (`db::union`, `db::union_all`), `intersect` or `except`;
- `distinct` (some databases refuse `select distinct id ... order by` another column);
- an ordering by a select alias, which the key-only select would drop.

laravel-rust keeps a query's clauses private, so the crate reads them from the SQL that the public
`Builder::to_sql` compiles, skipping string literals, quoted identifiers and subqueries. A clause
inside a subquery (`where id in (select ... group by ...)`) doesn't count. A query that can't
compile also takes the standard paginator, which reports the same error.

## Compared with fast-paginate (PHP)

| Feature | PHP | This crate |
| --- | --- | --- |
| `fastPaginate` → length-aware paginator | ✓ | ✓ `fast_paginate` → `Paginator<M>` |
| `simpleFastPaginate` → simple paginator | ✓ | ✓ `simple_fast_paginate` → `SimplePaginator<M>` |
| Same total, page URLs and page parameter as `paginate` | ✓ | ✓ (the framework's paginator pages the keys) |
| Custom page name and explicit page | `$pageName`, `$page` | `.page_name(..)`, `.page(..)` |
| `$columns` argument | ✓ | — (model queries always select the model's columns in laravel-rust) |
| Ordering, filters, joins, scopes | ✓ | ✓ |
| Eager loads and aggregates (`with`, `withCount`) | ✓ | ✓ (`with`, `with_count`, `with_sum`, ...) |
| Fallback on `groupBy`, `having`, `union` | ✓ | ✓ |
| Fallback on `distinct` | — | ✓ |
| Ordering by a select alias | keeps the aliased column in the key query; fails over to `paginate` if it has bindings | always falls back to `paginate` (model queries have no `addSelect` in laravel-rust) |
| `perPage = -1` fallback | ✓ | — (`per_page` is a `u64`; 0 means 1, as in `paginate`) |
| Integer keys inlined with `whereIntegerInRaw` | ✓ | — (keys are bound values) |
| Query's own `limit`/`offset` | replaced by the page's | replaced by the page's, in both queries |
| Row deleted between the two queries | page has fewer items | fetches the page again with `paginate` |
| Relation macros (`$user->posts()->fastPaginate()`) | ✓ | ✓ on any `Builder<M>`: `user.posts()`, `tag.posts().query()` |
| Scout / cursor pagination | — | — |

## Development

`scripts/check` runs every check a change must pass: formatting, clippy with `-D warnings`, the unit
and integration tests (in-memory SQLite), doctests and docs. See [`AGENTS.md`](AGENTS.md) for the
conventions.
