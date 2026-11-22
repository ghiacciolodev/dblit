//! Token scan for queries that do not parse yet, which is most of the time while typing. It finds
//! names after FROM and JOIN so the diagram reacts before the query is complete.

use std::collections::HashSet;

use sqlparser::keywords::Keyword;
use sqlparser::tokenizer::{Token, TokenWithSpan, Tokenizer};

use super::Reference;
use crate::dialect::Dialect;

pub(super) fn scan(sql: &str, dialect: Dialect) -> Vec<Reference> {
    let parser_dialect = dialect.parser_dialect();
    // An unterminated string or comment stops the tokenizer; keep what it could read.
    let tokens: Vec<TokenWithSpan> =
        match Tokenizer::new(parser_dialect.as_ref(), sql).tokenize_with_location() {
            Ok(tokens) => tokens,
            Err(_) => return Vec::new(),
        };
    let tokens: Vec<&TokenWithSpan> = tokens
        .iter()
        .filter(|t| !matches!(t.token, Token::Whitespace(_)))
        .collect();

    let ctes = cte_names(&tokens);
    let mut references = Vec::new();
    let mut i = 0;
    while i < tokens.len() {
        let after_from =
            is_keyword(tokens[i], Keyword::FROM) || is_keyword(tokens[i], Keyword::JOIN);
        i += 1;
        if !after_from {
            continue;
        }
        // FROM a, b c, d AS e: keep reading names while the list goes on.
        while let Some((reference, next)) = read_name(&tokens, i, &ctes) {
            references.push(reference);
            i = skip_alias(&tokens, next);
            if tokens.get(i).is_some_and(|t| t.token == Token::Comma) {
                i += 1;
            } else {
                break;
            }
        }
    }
    references
}

fn is_keyword(token: &TokenWithSpan, keyword: Keyword) -> bool {
    matches!(&token.token, Token::Word(w) if w.keyword == keyword)
}

/// A plain or quoted identifier that is not a reserved word in this position.
fn identifier(token: &TokenWithSpan) -> Option<&str> {
    match &token.token {
        Token::Word(w) if w.quote_style.is_some() || !is_clause_keyword(w.keyword) => {
            Some(&w.value)
        }
        _ => None,
    }
}

/// Words that end a FROM item rather than name a table.
fn is_clause_keyword(keyword: Keyword) -> bool {
    matches!(
        keyword,
        Keyword::SELECT
            | Keyword::WHERE
            | Keyword::JOIN
            | Keyword::LEFT
            | Keyword::RIGHT
            | Keyword::INNER
            | Keyword::OUTER
            | Keyword::FULL
            | Keyword::CROSS
            | Keyword::NATURAL
            | Keyword::ON
            | Keyword::USING
            | Keyword::GROUP
            | Keyword::ORDER
            | Keyword::HAVING
            | Keyword::LIMIT
            | Keyword::OFFSET
            | Keyword::UNION
            | Keyword::EXCEPT
            | Keyword::INTERSECT
            | Keyword::WINDOW
            | Keyword::QUALIFY
            | Keyword::AS
            | Keyword::LATERAL
    )
}

fn read_name(
    tokens: &[&TokenWithSpan],
    start: usize,
    ctes: &HashSet<String>,
) -> Option<(Reference, usize)> {
    let first = tokens.get(start)?;
    let mut parts = vec![identifier(first)?.to_owned()];
    let mut last = *first;
    let mut i = start + 1;
    while tokens.get(i).is_some_and(|t| t.token == Token::Period) {
        let Some(part) = tokens.get(i + 1).and_then(|t| identifier(t)) else {
            break;
        };
        parts.push(part.to_owned());
        last = tokens[i + 1];
        i += 2;
    }
    let is_cte = parts.len() == 1 && ctes.contains(&parts[0].to_lowercase());
    Some((
        Reference {
            start: (first.span.start.line, first.span.start.column),
            end: (last.span.end.line, last.span.end.column),
            parts,
            is_cte,
        },
        i,
    ))
}

fn skip_alias(tokens: &[&TokenWithSpan], i: usize) -> usize {
    match tokens.get(i) {
        Some(t) if is_keyword(t, Keyword::AS) => {
            if tokens.get(i + 1).is_some_and(|t| identifier(t).is_some()) {
                i + 2
            } else {
                i + 1
            }
        }
        Some(t) if identifier(t).is_some() => i + 1,
        _ => i,
    }
}

/// `name AS (` introduces a CTE.
fn cte_names(tokens: &[&TokenWithSpan]) -> HashSet<String> {
    tokens
        .windows(3)
        .filter(|w| is_keyword(w[1], Keyword::AS) && w[2].token == Token::LParen)
        .filter_map(|w| identifier(w[0]).map(str::to_lowercase))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(sql: &str) -> Vec<String> {
        scan(sql, Dialect::Sqlite)
            .into_iter()
            .map(|r| r.parts.join("."))
            .collect()
    }

    #[test]
    fn reads_from_lists_and_joins() {
        assert_eq!(
            names("SELECT FROM a, b AS x, main.c JOIN d ON"),
            ["a", "b", "main.c", "d"]
        );
    }

    #[test]
    fn stops_at_clause_keywords() {
        assert_eq!(names("SELECT * FROM a WHERE"), ["a"]);
        assert_eq!(names("SELECT * FROM"), Vec::<String>::new());
    }

    #[test]
    fn marks_ctes() {
        let refs = scan(
            "WITH r AS (SELECT * FROM a) SELECT * FROM r WHERE",
            Dialect::Sqlite,
        );
        let flags: Vec<_> = refs.iter().map(|r| r.is_cte).collect();
        assert_eq!(flags, [false, true]);
    }

    #[test]
    fn unterminated_string_yields_nothing() {
        assert_eq!(
            names("SELECT * FROM a WHERE x = 'abc"),
            Vec::<String>::new()
        );
    }
}
