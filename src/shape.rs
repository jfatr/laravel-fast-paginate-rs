//! What the compiled SQL of a query tells about its top-level clauses.
//!
//! `laravel-rust` keeps a query's clauses private, so this module reads the SQL that the public
//! [`Builder::to_sql`](laravel::db::Builder::to_sql) compiles. It only has to decide whether the
//! deferred join is safe: a query it can't read takes the standard paginator, which is always
//! correct.

use std::borrow::Cow;

/// One token of compiled SQL, with how deep inside parentheses it sits.
#[derive(Debug, PartialEq, Eq)]
enum Token<'a> {
    /// A keyword or an unquoted identifier, lowercased.
    Word(Cow<'a, str>),
    /// A quoted identifier (`"name"` or `` `name` ``), unquoted and unescaped.
    Quoted(Cow<'a, str>),
    /// A string literal (`'text'`), unquoted and unescaped.
    Text(Cow<'a, str>),
    /// A numeric literal.
    Number,
    /// A dot between qualified names.
    Dot,
    /// A comma.
    Comma,
    /// Anything else: placeholders, operators.
    Other,
}

/// The top-level clauses of a `select`, as far as fast pagination cares.
#[derive(Debug, Default, PartialEq, Eq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent facts about one statement"
)]
pub(crate) struct Shape {
    /// `select distinct ...`.
    pub(crate) distinct: bool,
    /// A top-level `group by`.
    pub(crate) group_by: bool,
    /// A top-level `having`.
    pub(crate) having: bool,
    /// A top-level `union`, `intersect`, or `except`.
    pub(crate) compound: bool,
    /// An `order by` term that depends on the select list, which the key-only select replaces: a
    /// select alias, or a term without any name, which SQL may read as a column position.
    pub(crate) orders_by_select: bool,
    /// A row lock (`for update`, `for share`, `lock in share mode`), which the model query would
    /// take on rows that the page doesn't hold.
    pub(crate) locks: bool,
    /// SQL that the tokenizer can't read exactly: a comment, a dollar-quoted string, a backslash
    /// inside quotes, square brackets outside quotes, an unclosed quote, or unbalanced parentheses.
    pub(crate) unreadable: bool,
    /// A top-level `limit` or `offset`, which pagination replaces with its own.
    pub(crate) limited: bool,
}

impl Shape {
    /// Read the shape of the `select` statement `sql`.
    pub(crate) fn of(sql: &str) -> Self {
        let Some(tokens) = tokenize(sql) else {
            return Self {
                unreadable: true,
                ..Self::default()
            };
        };
        let mut top = tokens
            .iter()
            .enumerate()
            .filter(|(_, (depth, _))| *depth == 0)
            .map(|(index, (_, token))| (index, token))
            .enumerate();
        let mut shape = Self::default();
        let mut aliases = Vec::new();
        let mut in_select_list = false;
        let mut order_by_start = None;
        while let Some((position, (index, token))) = top.next() {
            let Token::Word(word) = token else { continue };
            // Only a few keywords need lookahead. Keep nested tokens for ORDER BY expressions.
            let ahead = |offset| match top.clone().nth(offset) {
                Some((_, (_, Token::Word(next)))) => Some(next.as_ref()),
                _ => None,
            };
            match word.as_ref() {
                "select" if position == 0 => {
                    in_select_list = true;
                    shape.distinct = ahead(0) == Some("distinct");
                }
                "from" => in_select_list = false,
                "as" if in_select_list => {
                    if let Some(alias) = tokens.get(index + 1).and_then(|(_, token)| name(token)) {
                        aliases.push(alias);
                    }
                }
                "group" if ahead(0) == Some("by") => shape.group_by = true,
                "having" => shape.having = true,
                "union" | "intersect" | "except" => shape.compound = true,
                "order" if ahead(0) == Some("by") => order_by_start = Some(index + 2),
                "limit" | "offset" | "for" | "fetch" | "lock" => {
                    shape.limited |= matches!(word.as_ref(), "limit" | "offset");
                    shape.locks |= match word.as_ref() {
                        "for" => matches!(
                            (ahead(0), ahead(1), ahead(2)),
                            (Some("update" | "share"), _, _)
                                | (Some("key"), Some("share"), _)
                                | (Some("no"), Some("key"), Some("update"))
                        ),
                        "lock" => ahead(0) == Some("in"),
                        _ => false,
                    };
                    if let Some(start) = order_by_start.take() {
                        shape.orders_by_select |= orders_by_select(&tokens[start..index], &aliases);
                    }
                }
                _ => {}
            }
        }
        if let Some(start) = order_by_start {
            shape.orders_by_select |= orders_by_select(&tokens[start..], &aliases);
        }

        shape
    }

    /// Whether a query of this shape returns each row of the model once per key, in an order
    /// that the key-only query can reproduce.
    pub(crate) const fn defers(&self) -> bool {
        !(self.distinct
            || self.group_by
            || self.having
            || self.compound
            || self.orders_by_select
            || self.locks
            || self.unreadable)
    }
}

/// The name a token stands for, when it is an identifier.
fn name<'a>(token: &'a Token<'_>) -> Option<&'a str> {
    match token {
        Token::Word(word) => Some(word),
        Token::Quoted(name) => Some(name),
        _ => None,
    }
}

/// Whether a term of the top-level `ordering` depends on the select list: it names one of
/// `aliases` without a table qualifier, or it names nothing at all (`3`, `+2`, `(2)`, `?`), which
/// SQL may read as a column position. Reading too much here only costs the deferred join, never
/// a wrong page.
fn orders_by_select(ordering: &[(usize, Token<'_>)], aliases: &[&str]) -> bool {
    ordering
        .split(|(depth, token)| *depth == 0 && *token == Token::Comma)
        .any(|term| names_alias(term, aliases) || !names_anything(term))
}

/// Whether `term` names a column or a function: a quoted identifier, or a word other than the
/// ordering's own keywords and the collation after `collate`.
fn names_anything(term: &[(usize, Token<'_>)]) -> bool {
    let mut index = 0;
    while let Some((_, token)) = term.get(index) {
        index += 1;
        match token {
            // The collation's name, in any form and however qualified, names no column.
            Token::Word(word) if word == "collate" => {
                while matches!(
                    term.get(index),
                    Some((_, Token::Word(_) | Token::Quoted(_) | Token::Text(_)))
                ) {
                    index += 1;
                    if !matches!(term.get(index), Some((_, Token::Dot))) {
                        break;
                    }
                    index += 1;
                }
            }
            Token::Word(word)
                if matches!(word.as_ref(), "asc" | "desc" | "nulls" | "first" | "last") => {}
            Token::Word(_) | Token::Quoted(_) => return true,
            _ => {}
        }
    }

    false
}

/// Whether `ordering` names one of `aliases` without a table qualifier, at any depth.
fn names_alias(ordering: &[(usize, Token<'_>)], aliases: &[&str]) -> bool {
    ordering.iter().enumerate().any(|(index, (_, token))| {
        let qualified = matches!(ordering.get(index + 1), Some((_, Token::Dot)))
            || index
                .checked_sub(1)
                .is_some_and(|previous| matches!(ordering[previous].1, Token::Dot));
        let matches = match token {
            Token::Quoted(word) | Token::Word(word) => {
                aliases.iter().any(|alias| alias.eq_ignore_ascii_case(word))
            }
            _ => false,
        };
        matches && !qualified
    })
}

/// Split `sql` into tokens, each with its parenthesis depth, or `None` when the SQL has a part
/// that this reader can't follow exactly: a comment (`--`, `/*`, `#` other than the `#>` and `#-`
/// operators), a dollar-quoted string (`$$`, `$tag$`, not the `$1` placeholder), a backslash inside
/// quotes (an escape on MySQL, a plain character elsewhere), square brackets outside quotes (a
/// quoted name on SQLite, a subscript on PostgreSQL, either of which can hide a column position),
/// an unclosed quote, or unbalanced parentheses. These are the lexical states that `db::raw!`
/// accepts in raw SQL.
fn tokenize(sql: &str) -> Option<Vec<(usize, Token<'_>)>> {
    let mut tokens: Vec<(usize, Token<'_>)> = Vec::new();
    let mut depth = 0usize;
    let mut chars = sql.char_indices().peekable();
    while let Some((start, character)) = chars.next() {
        let rest = &sql[start + character.len_utf8()..];
        let token = match character {
            '(' => {
                depth += 1;
                continue;
            }
            ')' => {
                depth = depth.checked_sub(1)?;
                continue;
            }
            '-' if rest.starts_with('-') => return None,
            '/' if rest.starts_with('*') => return None,
            '#' if !rest.starts_with(['>', '-']) => return None,
            '$' if rest
                .find('$')
                .is_some_and(|end| is_dollar_quote_tag(&rest[..end])) =>
            {
                return None;
            }
            // SQLite quotes names with brackets, while PostgreSQL uses them for
            // subscripts. Treating the contents as words can hide a positional ordering.
            '[' | ']' => return None,
            '.' => Token::Dot,
            ',' => Token::Comma,
            '\'' | '"' | '`' => {
                let text = quoted(sql, &mut chars, start + 1, character)?;
                if text.contains('\\') && !is_sqlite_like_escape(&tokens, character, &text) {
                    return None;
                }
                match character {
                    '\'' => Token::Text(text),
                    _ => Token::Quoted(text),
                }
            }
            c if c.is_ascii_digit() => {
                while chars.peek().is_some_and(|&(_, next)| {
                    next.is_ascii_alphanumeric() || matches!(next, '.' | '_')
                }) {
                    chars.next();
                }
                Token::Number
            }
            c if c.is_ascii_alphabetic() || c == '_' => {
                let mut end = start + c.len_utf8();
                while let Some(&(index, next)) = chars.peek() {
                    if !(next.is_ascii_alphanumeric() || next == '_' || next == '$') {
                        break;
                    }
                    end = index + next.len_utf8();
                    chars.next();
                }
                let word = &sql[start..end];
                Token::Word(if word.bytes().any(|byte| byte.is_ascii_uppercase()) {
                    Cow::Owned(word.to_ascii_lowercase())
                } else {
                    Cow::Borrowed(word)
                })
            }
            c if c.is_whitespace() => continue,
            _ => Token::Other,
        };
        tokens.push((depth, token));
    }

    (depth == 0).then_some(tokens)
}

/// Whether `tag`, between two `$`, opens a dollar-quoted string, as `db::raw!` reads it: empty, or
/// an identifier that doesn't start with a digit.
fn is_dollar_quote_tag(tag: &str) -> bool {
    tag.is_empty()
        || (tag.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
            && tag.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'))
}

/// Whether the quoted `text` is the `escape '\'` that laravel-rust's SQLite compiler writes after
/// a `like` for `contains`, `starts_with`, and `ends_with`, where the backslash is one character.
fn is_sqlite_like_escape(tokens: &[(usize, Token<'_>)], quote: char, text: &str) -> bool {
    quote == '\''
        && text == "\\"
        && matches!(tokens.last(), Some((_, Token::Word(word))) if word == "escape")
}

/// Read up to the closing `quote`, where a doubled quote stands for one, and return the text, or
/// `None` when the quote never closes.
fn quoted<'a>(
    sql: &'a str,
    chars: &mut std::iter::Peekable<std::str::CharIndices<'a>>,
    mut start: usize,
    quote: char,
) -> Option<Cow<'a, str>> {
    let mut text = String::new();
    while let Some((index, character)) = chars.next() {
        if character != quote {
            continue;
        }
        if let Some((next, _)) = chars.next_if(|&(_, c)| c == quote) {
            text.push_str(&sql[start..next]);
            start = next + 1;
        } else if text.is_empty() {
            return Some(Cow::Borrowed(&sql[start..index]));
        } else {
            text.push_str(&sql[start..index]);
            return Some(Cow::Owned(text));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::Shape;

    #[test]
    fn plain_tokens_borrow_sql_and_escaped_quotes_are_decoded() {
        use super::{Token, tokenize};
        use std::borrow::Cow;

        let sql = r#"select "café", 'λ', "a""β""c", 'it''s', `x``y` FROM t"#;
        let tokens = tokenize(sql).unwrap();
        assert!(matches!(tokens[0].1, Token::Word(Cow::Borrowed("select"))));
        assert!(matches!(tokens[1].1, Token::Quoted(Cow::Borrowed("café"))));
        assert!(matches!(tokens[3].1, Token::Text(Cow::Borrowed("λ"))));
        assert_eq!(tokens[5].1, Token::Quoted("a\"β\"c".into()));
        assert_eq!(tokens[7].1, Token::Text("it's".into()));
        assert_eq!(tokens[9].1, Token::Quoted("x`y".into()));
        assert_eq!(tokens[10].1, Token::Word("from".into()));
    }

    #[test]
    fn escaped_aliases_remain_visible_inside_order_expressions() {
        let sql = r#"SELECT x AS "a""β""c" FROM t ORDER BY lower("A""β""C") LIMIT 10"#;
        let shape = Shape::of(sql);
        assert!(shape.orders_by_select && shape.limited && !shape.defers());
    }

    #[test]
    fn a_plain_ordered_query_defers() {
        let shape = Shape::of(
            r#"select * from "posts" where "posts"."user_id" = ? order by "posts"."title" asc"#,
        );
        assert_eq!(shape, Shape::default());
        assert!(shape.defers());
        assert!(Shape::of(r#"select * from "posts" limit 5 offset 10"#).limited);
    }

    #[test]
    fn top_level_grouping_and_compounds_fall_back() {
        let grouped =
            Shape::of(r#"select * from "posts" group by "posts"."user_id" having count(*) > ?"#);
        assert!(grouped.group_by && grouped.having && !grouped.defers());

        let union = Shape::of(
            r#"select * from (select * from "a") union select * from (select * from "b")"#,
        );
        assert!(union.compound && !union.defers());

        assert!(!Shape::of(r#"select distinct * from "posts""#).defers());
    }

    #[test]
    fn clauses_inside_subqueries_and_literals_do_not_count() {
        let shape = Shape::of(
            r#"select * from "posts" where exists (select 1 from "c" group by "c"."x" having 1 = 1) and "t" = 'group by having union' order by "posts"."id" asc"#,
        );
        assert!(shape.defers(), "{shape:?}");
    }

    #[test]
    fn ordering_by_a_select_alias_falls_back() {
        let sql = r#"select (select count(*) from "comments" where "comments"."post_id" = "posts"."id") as "comments_count" from "posts" order by "comments_count" desc limit 3"#;
        assert!(Shape::of(sql).orders_by_select);

        let qualified =
            r#"select "posts"."title" as "title" from "posts" order by "posts"."title" asc"#;
        assert!(Shape::of(qualified).defers());

        let mysql = "select `x` as `score` from `posts` order by `score` desc";
        assert!(Shape::of(mysql).orders_by_select);
        assert!(Shape::of("select x as `Score` from posts order by `SCORE`").orders_by_select);
    }

    #[test]
    fn doubled_quotes_stay_inside_identifiers() {
        let shape = Shape::of(r#"select "a"" group by" as "x" from "t" order by "y" asc"#);
        assert!(shape.defers(), "{shape:?}");
    }

    #[test]
    fn ordering_by_a_position_falls_back() {
        for ordering in [
            "3 desc",
            "+2",
            "(2) asc",
            "?",
            "3 collate nocase",
            r#"0_3 collate "nocase""#,
            "1_000",
            "`posts`.`id`, 2",
        ] {
            let shape = Shape::of(&format!(
                "select * from `posts` order by {ordering} limit 5"
            ));
            assert!(
                shape.orders_by_select && !shape.defers(),
                "{ordering}: {shape:?}"
            );
        }
        for ordering in [
            "`posts`.`id` desc nulls last",
            "lower(`title`) collate nocase",
            "random()",
        ] {
            let shape = Shape::of(&format!(
                "select * from `posts` order by {ordering} limit 5"
            ));
            assert!(shape.defers(), "{ordering}: {shape:?}");
        }
    }

    #[test]
    fn row_locks_fall_back() {
        for lock in [
            "for update",
            "for update nowait",
            "for no key update",
            "for key share",
            "for share skip locked",
            "lock in share mode",
        ] {
            let shape = Shape::of(&format!(
                r#"select * from "posts" order by "id" asc limit 5 {lock}"#
            ));
            assert!(shape.locks && !shape.defers(), "{lock}: {shape:?}");
        }
    }

    #[test]
    fn sql_that_the_reader_cannot_follow_falls_back() {
        for sql in [
            "select * from posts order by 3 collate [nocase]",
            "select * from `posts` where 1 = 1 /* ( */ group by `posts`.`title`",
            "select * from `posts` where 1 = 1 -- (\n group by `title`",
            "select * from `posts` where 1 = 1 # (\n group by `title`",
            r#"select * from "posts" where "note" <> $$it's$$ group by "title" having "x" <> $$isn't$$"#,
            r#"select * from "posts" where "note" <> $tag$(x$tag$"#,
            r"select * from `posts` where `t` = 'it\'s (' group by `title`",
            "select * from `posts` where `t` = 'open",
            "select * from `posts` where (1 = 1",
            "select * from `posts` where 1 = 1)",
        ] {
            let shape = Shape::of(sql);
            assert!(shape.unreadable && !shape.defers(), "{sql}: {shape:?}");
        }
    }

    #[test]
    fn placeholders_operators_and_the_like_escape_stay_readable() {
        for sql in [
            r#"select * from "posts" where "posts"."user_id" = $1 order by "posts"."id" asc limit $2 offset $3"#,
            r#"select * from "posts" where "meta" #> $1 = $2 and "meta" #- $3 is not null"#,
            r"select * from `posts` where `posts`.`title` like ? escape '\' order by `posts`.`id` asc",
        ] {
            let shape = Shape::of(sql);
            assert!(shape.defers(), "{sql}: {shape:?}");
        }
    }
}
