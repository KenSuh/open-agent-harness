//! Extract the SQL entity graph used by the Impact Map store.

use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

mod statement;
mod token;

#[cfg(test)]
mod tests;

type Link = (String, String, String, String, usize);

/// SQL entities, dependency links and unparsed regions in the v1.7.14 JSON schema.
#[derive(Debug, Default, Serialize)]
pub struct Graph {
    entities: BTreeMap<String, Entity>,
    links: BTreeSet<Link>,
    unparsed: Vec<Unparsed>,
}

#[derive(Debug, Serialize)]
struct Entity {
    kind: String,
    name: String,
    events: Vec<(String, usize, String)>,
    indexes: Vec<(String, String, usize)>,
}

#[derive(Debug, Serialize)]
struct Unparsed {
    file: String,
    line: usize,
    reason: &'static str,
}

#[derive(Default)]
struct Scan {
    graph: Graph,
    pending: Vec<Link>,
}

impl Scan {
    fn entity(&mut self, id: &str, kind: Option<&str>) -> &mut Entity {
        let entity = self
            .graph
            .entities
            .entry(id.to_owned())
            .or_insert_with(|| Entity {
                kind: "table".into(),
                name: id.split_once(':').expect("entity namespace").1.to_owned(),
                events: Vec::new(),
                indexes: Vec::new(),
            });
        if let Some(kind) = kind {
            kind.clone_into(&mut entity.kind);
        }
        entity
    }

    fn event(&mut self, id: &str, kind: Option<&str>, file: &str, line: usize, op: &str) {
        self.entity(id, kind)
            .events
            .push((file.into(), line, op.into()));
    }

    fn unparsed(&mut self, file: &str, line: usize, reason: &'static str) {
        self.graph.unparsed.push(Unparsed {
            file: file.into(),
            line,
            reason,
        });
    }

    fn finish(mut self) -> Graph {
        let entities = &mut self.graph.entities;
        self.graph.links.extend(
            self.pending
                .into_iter()
                .filter(|link| link.0 != link.1 && entities.contains_key(&link.1)),
        );
        for entity in entities.values_mut() {
            entity.events.sort_by(|a, b| (&a.0, a.1).cmp(&(&b.0, b.1)));
            entity.indexes.sort_unstable();
        }
        self.graph
    }
}

const PARTIAL: &str = "dependency scan only; SQL grammar is not fully parsed";
const STANDARD_PARTIAL: &str = concat!(
    "dependency scan only; SQL grammar is not fully parsed",
    "; for MySQL SQL, set [impact] sql_dialect = \"mysql\" in .oah/config.toml ",
    "and run oah impact refresh",
);

/// Scan in-memory SQL text in lexical path order. Serialize the result with
/// Serde to obtain deterministic `entities`, `links` and `unparsed` fields.
///
/// The configured dialects are `standard`, `postgres`, `mysql` and `sqlite`.
/// MySQL lexical rules require the exact value `mysql`. Every statement is
/// reported as partially parsed, including those that produce dependencies.
pub fn extract(files: &BTreeMap<String, String>, dialect: &str) -> Graph {
    let mysql = dialect == "mysql";
    let reason = if dialect == "standard" {
        STANDARD_PARTIAL
    } else {
        PARTIAL
    };
    let mut scan = Scan::default();

    for (file, text) in files {
        let mut tokens = token::tokenize(text, mysql);
        tokens.retain(|token| {
            let reason = match token.kind {
                token::Kind::Comment => return false,
                token::Kind::Directive => "DELIMITER directive",
                token::Kind::Executable => "MySQL executable comment; review its SQL dependencies",
                _ => return true,
            };
            scan.unparsed(file, token.line, reason);
            false
        });
        for region in statement::split(tokens) {
            scan.unparsed(file, region[0].line, reason);
            let (tokens, routine) = statement::routine_tokens(region, mysql);
            statement::extract(&mut scan, file, &tokens);
            if routine {
                // The outer scan sees all routine uses. Nested DDL regions are disjoint.
                let boundaries = tokens.iter().enumerate().skip(1).filter_map(|(i, token)| {
                    matches!(
                        token.word(),
                        "CREATE" | "ALTER" | "DROP" | "RENAME" | "GRANT" | "REVOKE"
                    )
                    .then_some(i)
                });
                let mut regions = boundaries.chain(std::iter::once(tokens.len()));
                if let Some(mut start) = regions.next() {
                    for end in regions {
                        statement::extract(&mut scan, file, &tokens[start..end]);
                        start = end;
                    }
                }
            }
        }
    }
    scan.finish()
}
