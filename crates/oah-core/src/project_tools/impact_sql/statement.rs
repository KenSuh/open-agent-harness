use super::token::{Kind, Token, quoted_body, whitespace};
use super::{Link, Scan};

fn is_object(word: &str) -> bool {
    matches!(
        word,
        "TABLE" | "VIEW" | "FUNCTION" | "PROCEDURE" | "TRIGGER" | "INDEX"
    )
}

fn is_routine(word: &str) -> bool {
    matches!(word, "FUNCTION" | "PROCEDURE" | "TRIGGER")
}

pub(super) fn split(tokens: Vec<Token>) -> impl Iterator<Item = Vec<Token>> {
    let mut tokens = tokens.into_iter().peekable();
    std::iter::from_fn(move || {
        let mut current: Vec<Token> = Vec::new();
        let (mut header, mut compound, mut after_end) = (false, false, false);
        let mut depth = 0usize;
        while let Some(token) = tokens.next() {
            let word = token.word();
            if std::mem::take(&mut after_end)
                && matches!(word, "IF" | "LOOP" | "WHILE" | "REPEAT" | "FOR" | "CASE")
            {
                current.push(token);
                continue;
            }
            if !header
                && current
                    .first()
                    .is_some_and(|first| first.word() == "CREATE")
                && is_object(word)
            {
                header = true;
                compound = is_routine(word);
            }
            if compound {
                match word {
                    "BEGIN" | "CASE" => depth += 1,
                    "END" => {
                        if !tokens.peek().is_some_and(|next| {
                            matches!(next.word(), "IF" | "LOOP" | "WHILE" | "REPEAT" | "FOR")
                        }) {
                            depth = depth.saturating_sub(1);
                        }
                        after_end = true;
                    }
                    _ => {}
                }
            }
            if token.kind == Kind::End && depth == 0 {
                if !current.is_empty() {
                    return Some(current);
                }
            } else {
                current.push(token);
            }
        }
        (!current.is_empty()).then_some(current)
    })
}

pub(super) fn routine_tokens(tokens: Vec<Token>, mysql: bool) -> (Vec<Token>, bool) {
    let mut result = Vec::with_capacity(tokens.len());
    let mut stack = vec![(tokens.into_iter(), true)];
    let (mut creating, mut header, mut awaiting, mut routine) = (false, false, false, false);
    let mut escape_end = None;
    while let Some((iter, allow_quote)) = stack.last_mut() {
        let Some(token) = iter.next() else {
            stack.pop();
            continue;
        };
        let word = token.word();
        if word == "CREATE" {
            (creating, header, awaiting) = (true, false, false);
        } else if creating && is_object(word) {
            header = is_routine(word);
            routine |= header;
            creating = false;
        }
        if header && word == "AS" {
            (awaiting, escape_end) = (true, None);
        } else if awaiting && word == "E" {
            escape_end = Some(token.end);
        } else if awaiting
            && (token.kind == Kind::Dollar || (*allow_quote && token.kind == Kind::String))
        {
            let children = if token.kind == Kind::Dollar {
                token.body
            } else {
                quoted_body(&token, mysql, mysql || escape_end == Some(token.start))
            };
            (header, awaiting) = (false, false);
            stack.push((children.into_iter(), false));
            continue;
        } else if word == "BEGIN" || token.kind == Kind::End {
            (creating, header, awaiting) = (false, false, false);
        } else if awaiting && token.kind != Kind::Comment {
            awaiting = false;
        }
        result.push(token);
    }
    (result, routine)
}

#[derive(PartialEq, Eq)]
enum NameSyntax {
    Object,
    GrantTarget,
    Role,
}

use NameSyntax::{GrantTarget, Object, Role};

fn name(tokens: &[Token], mut i: usize, syntax: NameSyntax) -> (Vec<&str>, usize) {
    let mut parts = Vec::new();
    while let Some(token) = tokens.get(i) {
        if matches!(token.kind, Kind::Word | Kind::Identifier)
            || (syntax == Role && token.kind == Kind::String)
            || (syntax == GrantTarget && token.value == "*")
        {
            parts.push(token.value.as_str());
            i += 1;
        } else {
            break;
        }
        if i + 1 >= tokens.len() || tokens[i].value != "." {
            break;
        }
        i += 1;
    }
    (parts, i)
}

fn word_at(tokens: &[Token], i: usize) -> &str {
    tokens.get(i).map_or("", Token::word)
}

fn skip_exists(tokens: &[Token], mut i: usize) -> usize {
    if word_at(tokens, i) == "IF" {
        i += 1;
        if word_at(tokens, i) == "NOT" {
            i += 1;
        }
        if word_at(tokens, i) == "EXISTS" {
            i += 1;
        }
    }
    i + usize::from(word_at(tokens, i) == "ONLY")
}

fn refs<'a>(
    tokens: &'a [Token],
    words: &'static [&'static str],
) -> impl Iterator<Item = (&'a str, &'a Token)> {
    let mut i = 0;
    std::iter::from_fn(move || {
        while let Some(token) = tokens.get(i) {
            i += 1;
            if words.contains(&token.word()) {
                let (names, end) = name(tokens, i, Object);
                if let Some(&last) = names.last() {
                    i = end;
                    return Some((last, token));
                }
            }
        }
        None
    })
}

fn top(tokens: &[Token]) -> impl Iterator<Item = (usize, &Token)> {
    let mut tokens = tokens.iter().enumerate();
    let mut depth = 0usize;
    std::iter::from_fn(move || {
        for (i, token) in tokens.by_ref() {
            match (token.kind, token.value.as_str()) {
                (Kind::Symbol, "(") => depth += 1,
                (Kind::Symbol, ")") if depth == 0 => return None,
                (Kind::Symbol, ")") => depth -= 1,
                _ if depth == 0 => return Some((i, token)),
                _ => {}
            }
        }
        None
    })
    .fuse()
}

fn pieces(tokens: &[Token]) -> impl Iterator<Item = &[Token]> {
    let mut start = 0;
    let separators = top(tokens)
        .filter_map(|(i, token)| (token.kind == Kind::Symbol && token.value == ",").then_some(i));
    separators
        .chain(std::iter::once(tokens.len()))
        .map(move |end| {
            let piece = &tokens[start..end];
            start = end + 1;
            piece
        })
}

fn privilege(tokens: &[Token]) -> String {
    let mut result = String::new();
    let mut end = None;
    for token in tokens {
        if end.is_some_and(|end| token.start > end) {
            result.push(' ');
        }
        let text = if token.raw.is_empty() {
            &token.value
        } else {
            &token.raw
        };
        result.push_str(&text.to_uppercase());
        end = Some(token.end);
    }
    result.trim_matches(whitespace).to_owned()
}

fn entity_id(prefix: &str, name: &str) -> String {
    format!("{prefix}:{}", name.to_lowercase())
}

fn link(from: &str, to: String, relation: &str, file: &str, line: usize) -> Link {
    (
        from.to_owned(),
        to,
        relation.to_owned(),
        file.to_owned(),
        line,
    )
}

fn grant(scan: &mut Scan, file: &str, tokens: &[Token]) {
    let (op, line, role_boundary) = if tokens[0].word() == "GRANT" {
        ("grant", tokens[0].line, "TO")
    } else {
        ("revoke", tokens[0].line, "FROM")
    };
    let Some((boundary, _)) = top(tokens).find(|(_, token)| token.word() == "ON") else {
        return;
    };
    let begin = if word_at(tokens, 1) == "GRANT"
        && word_at(tokens, 2) == "OPTION"
        && word_at(tokens, 3) == "FOR"
    {
        4
    } else {
        1
    };
    let privileges = pieces(tokens.get(begin..boundary).unwrap_or_default())
        .map(privilege)
        .collect::<Vec<_>>()
        .join(",");
    let relation = format!("{op}:{privileges}");
    let mut i = boundary + 1;
    let object_type = word_at(tokens, i);
    match object_type {
        "ALL" => {
            let Some(schema) = tokens[i..]
                .iter()
                .position(|token| token.word() == "SCHEMA")
            else {
                return;
            };
            i += schema + 1;
        }
        "TABLE" | "FUNCTION" | "PROCEDURE" | "ROUTINE" | "SEQUENCE" | "SCHEMA" | "DATABASE" => {
            i += 1
        }
        _ => {}
    }
    let body = &tokens[i..];
    let Some((boundary, _)) = top(body).find(|(_, token)| token.word() == role_boundary) else {
        return;
    };

    let objects: Vec<_> = pieces(&body[..boundary])
        .filter_map(|piece| {
            let (names, end) = name(piece, 0, GrantTarget);
            let &last = names.last()?;
            if end < piece.len() && !(piece[end].value == "(" && piece.last()?.value == ")") {
                return None;
            }
            let id = match object_type {
                "ALL" | "SCHEMA" | "DATABASE" => entity_id("db_schema", last),
                _ if last == "*" => {
                    let schema = names.iter().rev().nth(1).copied().unwrap_or("*");
                    entity_id("db_schema", schema)
                }
                "FUNCTION" | "PROCEDURE" | "ROUTINE" => entity_id("db_routine", last),
                _ => entity_id("db_table", last),
            };
            Some(id)
        })
        .collect();
    for piece in pieces(&body[boundary + 1..]) {
        if let Some(role) = name(piece, 0, Role).0.first() {
            let grant = entity_id("db_grant", role);
            scan.event(&grant, Some("grant"), file, line, op);
            scan.graph.links.extend(
                objects
                    .iter()
                    .map(|target| link(&grant, target.clone(), &relation, file, line)),
            );
        }
    }
}

fn rename(scan: &mut Scan, file: &str, line: usize, prefix: &str, old: &str, new: &str) {
    let entity = entity_id(prefix, old);
    scan.event(
        &entity,
        None,
        file,
        line,
        &format!("rename-to:{}", new.to_lowercase()),
    );
    let kind = scan.graph.entities[&entity].kind.clone();
    scan.event(
        &entity_id(prefix, new),
        Some(&kind),
        file,
        line,
        &format!("rename-from:{}", old.to_lowercase()),
    );
}

pub(super) fn extract(scan: &mut Scan, file: &str, tokens: &[Token]) {
    let Some(first) = tokens.first() else { return };
    let line = first.line;
    let op = first.word();
    match op {
        "GRANT" | "REVOKE" => return grant(scan, file, tokens),
        "RENAME" if word_at(tokens, 1) == "TABLE" => {
            for pair in pieces(&tokens[2..]) {
                let (old, end) = name(pair, 0, Object);
                if let Some(old) = old.last().filter(|_| word_at(pair, end) == "TO") {
                    if let Some(new) = name(pair, end + 1, Object).0.last() {
                        rename(scan, file, line, "db_table", old, new);
                    }
                }
            }
            return;
        }
        "CREATE" | "ALTER" | "DROP" => {}
        _ => return,
    }
    let mut i = 1;
    if op == "CREATE" {
        while i < tokens.len() && !is_object(tokens[i].word()) {
            i += 1;
        }
    } else if word_at(tokens, i) == "MATERIALIZED" {
        i += 1;
    }
    if !is_object(word_at(tokens, i)) {
        return;
    }
    let kind = tokens[i].value.to_lowercase();
    let kind = kind.as_str();
    i += 1;
    if kind == "index" && word_at(tokens, i) == "CONCURRENTLY" {
        i += 1;
    }
    i = skip_exists(tokens, i);
    if kind == "index" {
        let (names, end) = if word_at(tokens, i) == "ON" {
            (Vec::new(), i)
        } else {
            name(tokens, i, Object)
        };
        if word_at(tokens, end) == "ON" {
            let tables = name(tokens, skip_exists(tokens, end + 1), Object).0;
            if let Some(table) = tables.last() {
                let index = names.last().copied().unwrap_or("(unnamed)").to_lowercase();
                scan.entity(&entity_id("db_table", table), None)
                    .indexes
                    .push((index, file.to_owned(), line));
            }
        }
        return;
    }
    let prefix = if matches!(kind, "table" | "view") {
        "db_table"
    } else {
        "db_routine"
    };
    if op == "DROP" {
        for piece in pieces(&tokens[i..]) {
            if let Some(last) = name(piece, 0, Object).0.last() {
                let entity = entity_id(prefix, last);
                let kind = (!scan.graph.entities.contains_key(&entity)).then_some(kind);
                scan.event(&entity, kind, file, line, "drop");
            }
        }
        return;
    }
    let (names, end) = name(tokens, i, Object);
    let Some(last) = names.last() else { return };
    let entity = entity_id(prefix, last);
    let mut rest = &tokens[end..];
    if op == "ALTER" {
        let target = rest
            .windows(2)
            .position(|pair| pair[0].word() == "RENAME" && pair[1].word() == "TO")
            .and_then(|i| name(rest, i + 2, Object).0.pop());
        if let Some(new) = target {
            rename(scan, file, line, prefix, last, new);
        } else {
            scan.event(&entity, None, file, line, "alter");
        }
    } else {
        scan.event(&entity, Some(kind), file, line, "create");
    }
    if kind == "table" || op == "ALTER" {
        scan.graph
            .links
            .extend(refs(rest, &["REFERENCES"]).map(|(name, token)| {
                link(
                    &entity,
                    entity_id("db_table", name),
                    "foreign-key",
                    file,
                    token.line,
                )
            }));
    } else if kind == "view" {
        scan.pending
            .extend(refs(rest, &["FROM", "JOIN"]).map(|(name, token)| {
                link(
                    &entity,
                    entity_id("db_table", name),
                    "view-source",
                    file,
                    token.line,
                )
            }));
    } else {
        if kind == "trigger" {
            let on = refs(rest, &["ON"]).next();
            if let Some((name, on)) = on {
                scan.graph.links.insert(link(
                    &entity,
                    entity_id("db_table", name),
                    "trigger-on",
                    file,
                    on.line,
                ));
            }
            for (i, pair) in rest.windows(2).enumerate() {
                if pair[0].word() == "EXECUTE" && matches!(pair[1].word(), "FUNCTION" | "PROCEDURE")
                {
                    if let Some(called) = name(rest, i + 2, Object).0.last() {
                        scan.graph.links.insert(link(
                            &entity,
                            entity_id("db_routine", called),
                            "calls",
                            file,
                            pair[0].line,
                        ));
                    }
                }
            }
            if let Some((_, on)) = on {
                rest = &rest[rest.partition_point(|token| token.start <= on.start)..];
            }
        }
        scan.pending
            .extend(
                refs(rest, &["FROM", "JOIN", "INTO", "UPDATE"]).map(|(name, token)| {
                    link(
                        &entity,
                        entity_id("db_table", name),
                        "uses",
                        file,
                        token.line,
                    )
                }),
            );
    }
}
