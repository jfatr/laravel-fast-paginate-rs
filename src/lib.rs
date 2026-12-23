//! Fast pagination for [laravel-rust](https://docs.rs/laravel-rust) model queries, ported from
//! [`aaronfrancis/fast-paginate`](https://github.com/aaronfrancis/fast-paginate).
//!
//! A page deep into a large table is slow with `limit`/`offset`, because the database reads every
//! skipped row in full. A *deferred join* pages through the keys alone, which an index can answer,
//! and then loads the full rows of the page by key:
//!
//! ```sql
//! select "posts"."id" from "posts" where ... order by ... limit 15 offset 15000;
//! select * from "posts" where ... and "posts"."id" in (?, ?, ...);
//! ```
//!
//! [`FastPaginate::fast_paginate`] and [`FastPaginate::simple_fast_paginate`] return the same
//! [`Paginator`] and [`SimplePaginator`] that the query's own `paginate` and `simple_paginate`
//! return, with the same total, page URLs, selected columns, ordering, and loaded relations (rows
//! that tie in the ordering aside, see below):
//!
//! ```no_run
//! # use laravel::model::{HasMany, model};
//! # #[model] pub struct Post { pub id: i64, pub user_id: i64, pub title: String, #[has_many] pub comments: HasMany<Comment> }
//! # #[model] pub struct Comment { pub id: i64, pub post_id: i64 }
//! use laravel_fast_paginate::FastPaginate;
//!
//! # async fn example() -> laravel::Result<()> {
//! let posts = Post::query()
//!     .filter(Post::user_id.eq(1))
//!     .with(Post::comments)
//!     .order_by(Post::title)
//!     .fast_paginate(15)
//!     .await?;
//! # Ok(()) }
//! ```
//!
//! A query that the deferred join can't reproduce row for row takes the standard paginator
//! instead: like the PHP package, one with a top-level `group by`, `having`, or `union`; in part
//! like it (the PHP package falls back only when the alias has bindings), one that orders by a
//! select alias; and, unlike it, one with `distinct`, a row lock, an ordering by a column
//! position, raw SQL that the crate can't read exactly (a comment, for one), or so many bound
//! values of its own that the page's keys wouldn't fit in the model query. So does a page whose row
//! was deleted between the key query and the model query, so a page never comes back with fewer
//! models than keys, and a page with a key stored as text that doesn't read back as the same text,
//! such as a ULID that laravel-rust 0.3 stored in uppercase and later versions bind in lowercase,
//! which could match another row.
//!
//! Rows that tie in the ordering, or a query without one, come in whatever order the database
//! picks, and the key-only query can pick another one than the full-row query of `paginate`: as in
//! the PHP package, such a page can hold other rows than `paginate`'s. End the ordering with the
//! model's key for pages that are the same every time.

mod shape;

use std::collections::HashMap;
use std::fmt;
use std::future::{Future, IntoFuture};
use std::pin::Pin;

use laravel::db::{Builder, FromRow, Row, Value};
use laravel::model::Model;
use laravel::pagination::{Paginate, Paginator, SimplePaginator};

use crate::shape::Shape;

type BoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send>>;

/// Fetch a page, given the page number and the page name to use instead of the request's.
type Fetch<P> =
    Box<dyn FnOnce(Option<u64>, Option<String>) -> BoxFuture<laravel::Result<P>> + Send>;

/// The pagination methods that this crate adds to model queries, `fastPaginate` and
/// `simpleFastPaginate` in the PHP package.
pub trait FastPaginate<M: Model> {
    /// Count the matching models, then fetch the requested page of `per_page` models through a
    /// deferred join: first the page's keys, then the models with those keys.
    ///
    /// The result is the [`Paginator`] that [`Builder::paginate`] returns for the same query: the
    /// same total, page URLs, models in the same order, selected columns, and loaded relations. Rows
    /// that tie in the ordering, or a query without one, may come in another order than in
    /// `paginate`, so the page may hold other rows; end the ordering with the model's key for pages
    /// that are the same every time. Like
    /// `paginate`, it reads the page from the request's `page` query parameter, and
    /// [`FastPage::page`] and [`FastPage::page_name`] change that.
    ///
    /// # Errors
    ///
    /// Awaiting the page returns the same errors as [`Builder::paginate`]: the connection can't be
    /// resolved, a query fails, or a row can't be read into the model.
    fn fast_paginate(&self, per_page: u64) -> FastPage<Paginator<M>>;

    /// Fetch the requested page of `per_page` models through a deferred join without counting
    /// every matching model, as [`Builder::simple_paginate`] does.
    ///
    /// # Errors
    ///
    /// Awaiting the page returns the same errors as [`Builder::simple_paginate`], but one:
    /// `simple_paginate` reads the whole row after the page to tell whether another page follows,
    /// and fails when that row can't be read into the model; through the deferred join,
    /// `simple_fast_paginate` reads only that row's key, as the PHP package does. A query that
    /// falls back to `simple_paginate` (see the crate docs) reads the whole row and fails the same.
    fn simple_fast_paginate(&self, per_page: u64) -> FastPage<SimplePaginator<M>>;
}

/// Every model key that a query binds converts into a [`Value`], the value it binds as: an integer,
/// a string, a `Uuid`, a `Ulid` or a `Newtype` over one of them.
impl<M: Model> FastPaginate<M> for Builder<M>
where
    M::Key: Into<Value<'static>>,
{
    #[track_caller]
    fn fast_paginate(&self, per_page: u64) -> FastPage<Paginator<M>> {
        let standard = self.paginate(per_page);
        match Plan::of(self) {
            Plan::Standard => FastPage::standard(standard),
            Plan::Deferred(models) => {
                let keys = self
                    .clone()
                    .select_column(M::META.key)
                    .paginate::<Key<M::Key>>(per_page);
                FastPage::deferred(self.clone(), models, keys, standard)
            }
        }
    }

    #[track_caller]
    fn simple_fast_paginate(&self, per_page: u64) -> FastPage<SimplePaginator<M>> {
        let standard = self.simple_paginate(per_page);
        match Plan::of(self) {
            Plan::Standard => FastPage::standard(standard),
            Plan::Deferred(models) => {
                let keys = self
                    .clone()
                    .select_column(M::META.key)
                    .simple_paginate::<Key<M::Key>>(per_page);
                FastPage::deferred(self.clone(), models, keys, standard)
            }
        }
    }
}

/// The most keys that one model query binds: the chunk size that laravel-rust's eager loads use,
/// which it doesn't export.
const KEYS_PER_QUERY: usize = 1000;

/// The fewest values that a supported database binds in one statement: SQLite's default (since
/// 3.32); PostgreSQL and MySQL take 65535.
const BIND_LIMIT: usize = 32_766;

/// How a query is paginated.
enum Plan {
    /// The query's own `paginate`.
    Standard,
    /// Keys first, then models.
    Deferred(Models),
}

/// How the model query of a deferred page runs.
#[derive(Clone, Copy)]
struct Models {
    /// The query has its own `limit` or `offset`, which the model query must not keep.
    limited: bool,
    /// The most keys that one model query binds.
    keys_per_query: usize,
}

impl Plan {
    fn of<M>(query: &Builder<M>) -> Self {
        // A query that doesn't compile fails the same way in the standard paginator.
        let Ok(sql) = query.to_sql() else {
            return Self::Standard;
        };
        // The model query binds the page's keys besides the query's own values; the compiler
        // writes its offset and limit into the SQL.
        let room = BIND_LIMIT.saturating_sub(sql.bindings().len());
        if room == 0 {
            return Self::Standard;
        }
        let shape = Shape::of(sql.text());
        if !shape.defers() {
            return Self::Standard;
        }
        Self::Deferred(Models {
            limited: shape.limited,
            keys_per_query: room.min(KEYS_PER_QUERY),
        })
    }
}

/// A page of a [`FastPaginate`] query, which the query fetches when you `.await` it.
///
/// It resolves to the same paginator type as the query's own `paginate` or `simple_paginate`.
#[must_use = "a query does nothing until it runs"]
pub struct FastPage<P> {
    page: Option<u64>,
    name: Option<String>,
    fetch: Fetch<P>,
}

impl<P> fmt::Debug for FastPage<P> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("FastPage")
            .field("page", &self.page)
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

impl<P: Send + 'static> FastPage<P> {
    /// Fetch page `page`, such as a page number from a JSON body, instead of the page that the
    /// request asks for. Passing `None` fetches the page that the request asks for.
    pub fn page(mut self, page: impl Into<Option<u64>>) -> Self {
        self.page = page.into();
        self
    }

    /// Read the page number from the query parameter `name` instead of `page`, and write it to
    /// that parameter in the page URLs.
    pub fn page_name(mut self, name: impl Into<String>) -> Self {
        self.name = Some(name.into());
        self
    }

    fn new(
        fetch: impl FnOnce(Option<u64>, Option<String>) -> BoxFuture<laravel::Result<P>>
        + Send
        + 'static,
    ) -> Self {
        Self {
            page: None,
            name: None,
            fetch: Box::new(fetch),
        }
    }

    fn standard(standard: Paginate<P>) -> Self
    where
        Paginate<P>: Options,
    {
        Self::new(move |page, name| Box::pin(standard.options(page, name).into_future()))
    }

    /// Fetch the page of `keys`, then the models with those keys, and put each model in its key's
    /// place. When a key's row is gone by the second query, `standard` fetches the page instead.
    fn deferred<M, K>(
        query: Builder<M>,
        models: Models,
        keys: Paginate<K>,
        standard: Paginate<P>,
    ) -> Self
    where
        M: Model,
        K: KeyPage<M::Key, Of<M> = P> + Send + 'static,
        Paginate<K>: Options,
        Paginate<P>: Options,
    {
        Self::new(move |page, name| {
            Box::pin(async move {
                let keys = keys.options(page, name.clone()).await?;
                match models_for(query, models, keys.keys()).await? {
                    Some(models) => Ok(keys.place(models)),
                    None => standard.options(page, name).await,
                }
            })
        })
    }
}

impl<P: Send + 'static> IntoFuture for FastPage<P> {
    type Output = laravel::Result<P>;
    type IntoFuture = BoxFuture<laravel::Result<P>>;

    fn into_future(self) -> Self::IntoFuture {
        (self.fetch)(self.page, self.name)
    }
}

/// Fetch the models with `keys`, with the query's columns and relations, in the order of `keys`.
/// A key that appears twice, as a join can make it, gets a clone of its model. Returns `None` when
/// a key doesn't bind back as the value its row holds, or matches no row, such as a row deleted
/// after the key query.
async fn models_for<M: Model>(
    query: Builder<M>,
    Models {
        limited,
        keys_per_query,
    }: Models,
    keys: &[Key<M::Key>],
) -> laravel::Result<Option<Vec<M>>> {
    if keys.is_empty() {
        return Ok(Some(Vec::new()));
    }
    if keys.iter().any(|key| !key.exact) {
        return Ok(None);
    }
    // Count occurrences while collecting distinct keys in page order. Borrow the
    // paginator's keys until find_many needs an owned batch.
    let mut positions = HashMap::new();
    let mut unique = Vec::new();
    for Key { key, .. } in keys {
        let (_, count) = positions.entry(key).or_insert((unique.len(), 0usize));
        if *count == 0 {
            unique.push(key);
        }
        *count += 1;
    }
    // The page's own limit and offset replaced the query's in the key query; this query must not
    // keep them either. `i64::MAX` is the largest limit that every database takes.
    let query = if limited {
        query.offset(0).limit(i64::MAX.unsigned_abs())
    } else {
        query
    };
    // Each chunk binds at most `keys_per_query` keys besides the query's own values, under every
    // driver's limit of bound parameters per statement, as `paginate` binds none per row.
    // Allocate one model slot per distinct key, even when a join repeats rows.
    let mut slots = vec![None; unique.len()];
    for chunk in unique.chunks(keys_per_query) {
        let models = query
            .clone()
            .find_many(chunk.iter().copied().cloned().collect::<Vec<_>>())
            .await?;
        for model in models {
            if let Some(&(index, _)) = positions.get(M::META.key.get(&model)) {
                slots[index] = Some(model);
            }
        }
    }

    let mut models = Vec::with_capacity(keys.len());
    for Key { key, .. } in keys {
        let Some((index, count)) = positions.get_mut(key) else {
            return Ok(None);
        };
        let slot = &mut slots[*index];
        *count -= 1;
        let model = if *count == 0 {
            slot.take()
        } else {
            slot.clone()
        };
        let Some(model) = model else {
            return Ok(None);
        };
        models.push(model);
    }

    Ok(Some(models))
}

/// A row of the key query: the model's key, alone.
#[derive(Debug)]
struct Key<K> {
    key: K,
    /// Whether the key binds back as the value the row holds. A key read from text that its type
    /// rewrites, such as a ULID or UUID stored in uppercase that binds in lowercase, may match
    /// another row than its own, or none, so its page takes the standard paginator.
    exact: bool,
}

impl<K: laravel::db::Decode + Clone + Into<Value<'static>>> FromRow for Key<K> {
    fn from_row(row: &Row) -> laravel::Result<Self> {
        let key: K = row.try_get(0usize)?;
        let exact = binds_as(&key.clone().into(), row.try_get::<String>(0usize).ok());
        Ok(Self { key, exact })
    }
}

/// Whether `value`, the value a key binds as, is the value its row holds, given the row's text when
/// it reads as text. The drivers bind a `Ulid` and a `Uuid` as their `to_string`, and a PostgreSQL
/// `uuid` column reads as that same text. Anything else that reads as text is in doubt.
fn binds_as(value: &Value<'_>, text: Option<String>) -> bool {
    match (value, text) {
        (Value::Text(Some(bound)), Some(text)) => **bound == text,
        (Value::Ulid(Some(bound)), Some(text)) => bound.to_string() == text,
        (Value::Uuid(Some(bound)), Some(text)) => bound.to_string() == text,
        // A key that binds as text from a column that doesn't read as text, or a key that doesn't
        // bind as text from a column that does.
        (Value::Text(_) | Value::Ulid(_) | Value::Uuid(_), None) | (_, Some(_)) => false,
        // A key that isn't text, such as an integer, binds as the value it was read from.
        (_, None) => true,
    }
}

/// A page of keys, which becomes the same kind of page of models.
trait KeyPage<K> {
    /// The page of models.
    type Of<M>;

    /// The keys on the page, in order.
    fn keys(&self) -> &[Key<K>];

    /// The page with `models`, one per key and in the keys' order, in place of the keys.
    fn place<M>(self, models: Vec<M>) -> Self::Of<M>;
}

/// The next of `models`, which [`models_for`] returns one per key.
fn next<M>(models: &mut std::vec::IntoIter<M>) -> M {
    models
        .next()
        .unwrap_or_else(|| unreachable!("`models_for` returns one model per key"))
}

impl<K> KeyPage<K> for Paginator<Key<K>> {
    type Of<M> = Paginator<M>;

    fn keys(&self) -> &[Key<K>] {
        self.items()
    }

    fn place<M>(self, models: Vec<M>) -> Paginator<M> {
        let mut models = models.into_iter();
        self.map(|_| next(&mut models))
    }
}

impl<K> KeyPage<K> for SimplePaginator<Key<K>> {
    type Of<M> = SimplePaginator<M>;

    fn keys(&self) -> &[Key<K>] {
        self.items()
    }

    fn place<M>(self, models: Vec<M>) -> SimplePaginator<M> {
        let mut models = models.into_iter();
        self.map(|_| next(&mut models))
    }
}

/// The page number and page name of a pending page, which both paginators take.
trait Options: Sized {
    fn options(self, page: Option<u64>, name: Option<String>) -> Self;
}

impl<T> Options for Paginate<Paginator<T>> {
    fn options(self, page: Option<u64>, name: Option<String>) -> Self {
        let pending = self.page(page);
        match name {
            Some(name) => pending.page_name(name),
            None => pending,
        }
    }
}

impl<T> Options for Paginate<SimplePaginator<T>> {
    fn options(self, page: Option<u64>, name: Option<String>) -> Self {
        let pending = self.page(page);
        match name {
            Some(name) => pending.page_name(name),
            None => pending,
        }
    }
}
