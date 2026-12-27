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
laravel = { package = "laravel-rust", version = "0.7", features = ["database-sqlite"] }
laravel-fast-paginate = "0.6"
```

For Laravel Rust 0.5 applications, keep `laravel-fast-paginate` on the 0.5.x series.

Requires Rust 1.99 and laravel-rust 0.7. The dependency on laravel-rust is a caret requirement,
so it combines with any 0.7.x application. `fast_paginate` takes any model key that binds as a
value (`M::Key: Into<laravel::db::Value<'static>>`): an integer, a string, a `Uuid`, a `Ulid` or a
`Newtype` over one of them, so a function generic over `M: Model` that calls it adds that bound.
An application still on laravel-rust 0.4 stays on `laravel-fast-paginate = "0.4"`, and one on
laravel-rust 0.3 on `"0.3"`. The crate's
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
select `posts`.`id`, `posts`.`title`, ... from `posts` where ... and `posts`.`id` in (?, ?, ...) order by ...;  -- models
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
- Rows that tie in the ordering, or a query without one, come in whatever order the database
  picks, and the key-only query can pick another one than `paginate`'s full-row query (from an
  index, say): the page can then hold other rows than `paginate`'s. The PHP package behaves the same.
  End the ordering with the key (`.order_by(Post::id)`) for pages that are the same every time.
- The model query binds at most 1000 keys, the chunk size of laravel-rust's eager loads, and fewer
  when the query's own bound values leave less room under the smallest limit of bound parameters
  per statement (32766, SQLite's); a larger page runs it once per chunk, so it never passes that
  limit.
- When a key's row is gone by the model query (deleted in between), the page is fetched again with
  the standard paginator, so a page never has fewer models than its total and URLs promise.
- So is a page with a key stored as text that doesn't read back as the same text: a ULID that
  laravel-rust 0.3 stored in uppercase reads back, and binds, in lowercase since 0.4 (a UUID stored
  in uppercase text, too), so the model query could miss its row or match another one.
- Every query of a page is a `select`. laravel-rust 0.5 runs a query again when its connection
  drops, which changes nothing in the database. Inside a transaction it repeats nothing, and the
  page returns the error, as `paginate` does.
- A text given to `similar_to` or `cosine_distance` (laravel-rust's `ai` feature) reaches each of
  the page's queries, on the databases whose vectors laravel-rust supports. The framework caches
  the text's embedding, so the extra query sends no other request to the provider.

### When it falls back to the standard paginator

A query that the deferred join can't reproduce row for row runs the query's own `paginate` /
`simple_paginate`, with the same result. The first two cases are the PHP package's; the ordering by
a select alias is in part (the PHP package falls back only when the alias has bindings); the others
are this crate's own (see the table below):

- a top-level `group by` or `having` (each row isn't one model);
- a `union` (`db::union`, `db::union_all`), `intersect` or `except`;
- `distinct` (some databases refuse `select distinct id ... order by` another column);
- an ordering that depends on the select list, which the key-only select replaces: a select alias,
  or a term that names no column, such as `order by 3` (a column position);
- a row lock (`lock_for_update`, `shared_lock`): the model query would lock rows that the page
  doesn't hold;
- raw SQL that the crate can't read exactly: a comment, a dollar-quoted string, a backslash inside
  quotes, square brackets outside quotes, or unbalanced parentheses. Brackets can hide a column
  position: in SQLite's `order by 3 collate [nocase]`, `3` is the third selected column;
- so many bound values of its own (a long `is_in`, say) that the page's keys wouldn't fit in the
  model query under the smallest limit of bound parameters per statement.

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
| Rows that tie in the ordering, or no ordering | may differ from `paginate` | may differ from `paginate` (end the ordering with the key) |
| Eager loads and aggregates (`with`, `withCount`) | ✓ | ✓ (`with`, `with_count`, `with_sum`, ...) |
| Constrained eager loads (`with(['posts' => fn])`, `whereHas` + `with`) | ✓ | ✓ (`with_where`, `with_required`, `with_required_where`, `with_count_where`) |
| String, UUID and ULID keys | ✓ | ✓ (a page with a key that doesn't read back as the text it's stored as, such as a ULID that laravel-rust 0.3 stored in uppercase, falls back to `paginate` on every database) |
| Fallback on `groupBy`, `having`, `union` | ✓ | ✓ |
| Fallback on `distinct` | — | ✓ |
| Fallback on an ordering by column position, including bracketed collations (`orderByRaw('3')`) | — | ✓ |
| Fallback on a row lock (`lockForUpdate`, `sharedLock`) | — | ✓ |
| Fallback on raw SQL it can't read (comments, dollar quotes, backslash escapes) | — (reads the builder's clauses) | ✓ (reads the compiled SQL) |
| Pages larger than the database's bound-parameter limit | ✓ (`whereIntegerInRaw` inlines integer keys) | ✓ (the model query binds at most 1000 keys at a time, fewer when the query's own values leave less room; falls back to `paginate` when they leave none) |
| Ordering by a select alias | keeps the aliased column in the key query; fails over to `paginate` if it has bindings | falls back even for quoted aliases differing only in ASCII case (model queries have no `addSelect` in laravel-rust) |
| `perPage = -1` fallback | ✓ | — (`per_page` is a `u64`; 0 means 1, as in `paginate`) |
| Integer keys inlined with `whereIntegerInRaw` | ✓ | — (keys are bound values) |
| Query's own `limit`/`offset` | replaced by the page's | replaced by the page's, in both queries |
| Row after the page in the simple variant (to tell whether another page follows) | reads its key only | reads its key only through the deferred join (`simple_paginate`, and a query that falls back to it, reads the whole row and fails when it can't be read into the model) |
| Row deleted between the two queries | page has fewer items | fetches the page again with `paginate` |
| Relation macros (`$user->posts()->fastPaginate()`) | ✓ | ✓ on any `Builder<M>` whose key binds as a value (`M::Key: Into<laravel::db::Value<'static>>`, every key laravel-rust has): `user.posts()`, `tag.posts().query()` |
| Scout / cursor pagination | — | — |

## Development

`scripts/check` runs every check a change must pass: formatting, clippy with `-D warnings`, the unit
and integration tests (in-memory SQLite), doctests and docs. The same tests run on PostgreSQL or
MySQL when a server URL is set, with the driver's feature and one thread (every test refreshes the
one server database). PostgreSQL needs the pgvector extension, for the vector searches:

```sh
POSTGRES_URL=postgres://postgres:postgres@localhost/fast_paginate \
    cargo test --features database-postgres -- --test-threads=1
MYSQL_URL=mysql://root:root@localhost/fast_paginate \
    cargo test --features database-mysql -- --test-threads=1
```

The tests of SQLite's own SQL (an unordered query, `collate "nocase"`, a `0_3` position, a title
that isn't text) always run on SQLite. `tests/lost_connection.rs`, which drops the connection in
each query of a page, needs one of the servers and checks nothing on SQLite. See
[`AGENTS.md`](AGENTS.md) for the conventions.
