# Conventions for laravel-fast-paginate

This crate is a package for [laravel-rust](https://docs.rs/laravel-rust), a port of
[`aaronfrancis/fast-paginate`](https://github.com/aaronfrancis/fast-paginate). It follows the conventions
of Spatie's laravel-rust packages (`spatie-laravel-query-builder`, `spatie-laravel-permission`) and of
the framework itself. Review every change against these rules.

## Rust API

1. Follow the [Rust API Guidelines](https://rust-lang.github.io/api-guidelines/).
2. Every public type implements `Debug` (the `missing_debug_implementations` lint enforces it).
3. Every public item has documentation (`missing_docs`). A public function whose result fails documents
   its failures in an `# Errors` section (`clippy::missing_errors_doc`, part of `clippy::pedantic`).
4. Expected failures return `laravel::Error`, never panic. A panic is acceptable only for a broken
   invariant of this crate, with `unreachable!` and the reason.
5. No `unsafe` (`unsafe_code = "forbid"`).

## laravel-rust

6. Depend on `laravel-rust` with a caret requirement (`version = "0.5"`), never an exact pin (`=0.5.x`):
   an exact pin cannot be combined with applications on a newer patch.
7. Use the framework's public facade (`laravel::…`), never `laravel-rust-database` directly and never a
   `#[doc(hidden)]` item (`__name`). Today the crate needs none.
8. Reuse what the framework owns: the key query is paginated by the framework's `paginate` /
   `simple_paginate` (total, page parameter, URLs), and the models are read with `find_many` (eager
   loads, columns). Never rebuild a paginator or its URLs by hand.
9. The query's clauses are private to the framework. Read them only from `Builder::to_sql` through
   `src/shape.rs`, and only to decide whether to defer. When in doubt, fall back to the standard
   paginator: a fallback costs speed, a wrong deferral costs correctness.

## Behaviour

10. A fast page must equal the standard page of the same query: same items in the same order, same
    total, same `has_more_pages`, same URLs. Every case that can't guarantee it falls back. The only
    exceptions are the ones the PHP package shares and the README's comparison table lists: rows
    that tie in the ordering (or no ordering), and the row after a simple page, read by key only.
11. Behaviour follows the PHP package unless the README's comparison table says otherwise.

## Tests and docs

12. A bug fix comes with a regression test. Integration tests run a real laravel-rust application on
    in-memory SQLite (`tests/common`) and compare `fast_paginate` against `paginate` (and the simple
    variants) by their serialized JSON, and check from the recorded SQL whether the query deferred.
    The same tests run on PostgreSQL or MySQL when `POSTGRES_URL` or `MYSQL_URL` is set
    (`common::app`); the tests of SQLite's own SQL (an unordered query, `collate "nocase"`, `0_3`,
    a non-text title) use `common::sqlite` and always run on SQLite. PostgreSQL needs pgvector
    (`tests/vector_search.rs`), and `tests/lost_connection.rs` checks nothing without a server.
13. A change to the public API or to the fallback rules updates the README example and the comparison
    table with the PHP package.
14. `Cargo.lock` stays committed, including for this library, so CI and advisory checks are reproducible.
15. Nothing is pushed, and no version is published to crates.io, without the maintainer's say-so.
16. `scripts/check` must pass: formatting, clippy with `-D warnings`, tests, doctests and docs with
    `-D warnings`.
