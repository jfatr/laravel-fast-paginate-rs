//! What the compiled SQL of a query tells about its top-level clauses.
//!
//! `laravel-rust` keeps a query's clauses private, so this module reads the SQL that the public
//! [`Builder::to_sql`](laravel::db::Builder::to_sql) compiles. It only has to decide whether the
//! deferred join is safe: a query it can't read takes the standard paginator, which is always
//! correct.

/// One token of compiled SQL, with how deep inside parentheses it sits.
#[derive(Debug, PartialEq, Eq)]
enum Token {
    /// A keyword or an unquoted identifier, lowercased.
    Word(String),
    /// A quoted identifier (`"name"` or `` `name` ``), unquoted and unescaped.
    Quoted(String),
    /// A dot between qualified names.
    Dot,
    /// A comma.
    Comma,
    /// Anything else: values, placeholders, operators.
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
    /// The `order by` names a select alias, such as a `with_count` column.
    pub(crate) orders_by_alias: bool,
    /// A top-level `limit` or `offset`, which pagination replaces with its own.
    pub(crate) limited: bool,
}

impl Shape {
    /// Read the shape of the `select` statement `sql`.
    pub(crate) fn of(sql: &str) -> Self {
        let tokens = tokenize(sql);
        let top: Vec<(usize, &Token)> = tokens
            .iter()
            .enumerate()
            .filter(|(_, (depth, _))| *depth == 0)
            .map(|(index, (_, token))| (index, token))
            .collect();
        let word_at = |position: usize| match top.get(position) {
            Some((_, Token::Word(word))) => Some(word.as_str()),
            _ => None,
        };

        let mut shape = Self {
            distinct: word_at(0) == Some("select") && word_at(1) == Some("distinct"),
            ..Self::default()
        };
        let mut aliases = Vec::new();
        let mut in_select_list = word_at(0) == Some("select");
        let mut order_by_start = None;
        for (position, (index, token)) in top.iter().enumerate() {
            let Token::Word(word) = token else { continue };
            match word.as_str() {
                "from" => in_select_list = false,
                "as" if in_select_list => {
                    if let Some(alias) = tokens.get(index + 1).and_then(|(_, token)| name(token)) {
                        aliases.push(alias);
                    }
                }
                "group" if word_at(position + 1) == Some("by") => shape.group_by = true,
                "having" => shape.having = true,
                "union" | "intersect" | "except" => shape.compound = true,
                "order" if word_at(position + 1) == Some("by") => order_by_start = Some(index + 2),
                "limit" | "offset" | "for" | "fetch" => {
                    shape.limited |= matches!(word.as_str(), "limit" | "offset");
                    if let Some(start) = order_by_start.take() {
                        shape.orders_by_alias |= names_alias(&tokens[start..*index], &aliases);
                    }
                }
                _ => {}
            }
        }
        if let Some(start) = order_by_start {
            shape.orders_by_alias |= names_alias(&tokens[start..], &aliases);
        }

        shape
    }

    /// Whether a query of this shape returns each row of the model once per key, in an order
    /// that the key-only query can reproduce.
    pub(crate) const fn defers(&self) -> bool {
        !(self.distinct || self.group_by || self.having || self.compound || self.orders_by_alias)
    }
}

/// The name a token stands for, when it is an identifier.
fn name(token: &Token) -> Option<&str> {
    match token {
        Token::Word(word) => Some(word),
        Token::Quoted(name) => Some(name),
        _ => None,
    }
}

/// Whether `ordering` names one of `aliases` without a table qualifier, at any depth. Reading too
/// much here only costs the deferred join, never a wrong page.
fn names_alias(ordering: &[(usize, Token)], aliases: &[&str]) -> bool {
    ordering.iter().enumerate().any(|(index, (_, token))| {
        let qualified = matches!(ordering.get(index + 1), Some((_, Token::Dot)))
            || index
                .checked_sub(1)
                .is_some_and(|previous| matches!(ordering[previous].1, Token::Dot));
        let matches = match token {
            Token::Quoted(name) => aliases.contains(&name.as_str()),
            Token::Word(word) => aliases.iter().any(|alias| alias.eq_ignore_ascii_case(word)),
            _ => false,
        };
        matches && !qualified
    })
}

/// Split `sql` into tokens, each with its parenthesis depth. String literals become
/// [`Token::Other`], so their text can't look like a clause.
fn tokenize(sql: &str) -> Vec<(usize, Token)> {
    let mut tokens = Vec::new();
    let mut depth = 0usize;
    let mut chars = sql.char_indices().peekable();
    while let Some((start, character)) = chars.next() {
        let token = match character {
            '(' => {
                depth += 1;
                continue;
            }
            ')' => {
                depth = depth.saturating_sub(1);
                continue;
            }
            '.' => Token::Dot,
            ',' => Token::Comma,
            '\'' => {
                quoted(&mut chars, '\'');
                Token::Other
            }
            '"' | '`' => Token::Quoted(quoted(&mut chars, character)),
            c if c.is_ascii_alphabetic() || c == '_' => {
                let mut end = start + c.len_utf8();
                while let Some(&(index, next)) = chars.peek() {
                    if !(next.is_ascii_alphanumeric() || next == '_' || next == '$') {
                        break;
                    }
                    end = index + next.len_utf8();
                    chars.next();
                }
                Token::Word(sql[start..end].to_ascii_lowercase())
            }
            c if c.is_whitespace() => continue,
            _ => Token::Other,
        };
        tokens.push((depth, token));
    }

    tokens
}

/// Read up to the closing `quote`, where a doubled quote stands for one, and return the text.
fn quoted(chars: &mut std::iter::Peekable<std::str::CharIndices<'_>>, quote: char) -> String {
    let mut text = String::new();
    while let Some((_, character)) = chars.next() {
        if character == quote {
            if chars.peek().is_some_and(|&(_, next)| next == quote) {
                chars.next();
            } else {
                break;
            }
        }
        text.push(character);
    }

    text
}

#[cfg(test)]
mod tests {
    use super::Shape;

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
        assert!(Shape::of(sql).orders_by_alias);

        let qualified =
            r#"select "posts"."title" as "title" from "posts" order by "posts"."title" asc"#;
        assert!(Shape::of(qualified).defers());

        let mysql = "select `x` as `score` from `posts` order by `score` desc";
        assert!(Shape::of(mysql).orders_by_alias);
    }

    #[test]
    fn doubled_quotes_stay_inside_identifiers() {
        let shape = Shape::of(r#"select "a"" group by" as "x" from "t" order by "y" asc"#);
        assert!(shape.defers(), "{shape:?}");
    }
}
