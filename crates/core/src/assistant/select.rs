//! Picking the tables a question is about, without the model: a small model reads a long prompt
//! slowly and gets lost in it, while matching words against names is instant.
//!
//! Words of the question are compared with the parts of table and column names (`order_lines`
//! gives `order` and `lines`). The comparison tolerates the endings that change between singular
//! and plural or between Italian and English forms (`cliente`, `clienti`, `client_id`). Tables
//! that connect the matched ones through relations are then added, so the model can write the
//! joins, and the tables the matched ones point to, because a value in the question (a city, a
//! category) usually lives in one of them.
//!
//! Schemas and questions are often in different languages: an Italian schema asked about in
//! English. A short list of common business words bridges the two.

use std::collections::{HashMap, HashSet, VecDeque};

use super::facts::Facts;
use crate::schema::Schema;

/// Points for a word that matches a table name and for one that matches only a column.
const TABLE_MATCH: u32 = 3;
const COLUMN_MATCH: u32 = 1;
/// Longest chain of tables added to connect two matched ones.
const MAX_BRIDGE: usize = 3;

/// Words that carry no meaning about the schema, in the two languages the app speaks.
#[rustfmt::skip]
const STOPWORDS: &[&str] = &[
    // Italian
    "che", "chi", "con", "per", "del", "dei", "degli", "della", "delle", "dello", "dal", "dalla",
    "dai", "dagli", "dalle", "nel", "nella", "nei", "negli", "nelle", "alla", "alle", "agli",
    "allo", "sono", "una", "uno", "gli", "quali", "quale", "quanti", "quante", "quanto", "quanta",
    "come", "dove", "quando", "mostra", "mostrami", "elenca", "elencami", "dammi", "trova",
    "tutti", "tutte", "tutto", "più", "meno", "anche", "non", "ogni", "hanno", "dopo", "prima",
    "tra", "fra", "sul", "sulla", "sui", "loro", "suo", "sua", "suoi", "sue", "questo", "questa",
    "quelli", "ciascun", "ciascuno", "ciascuna", "voglio", "vorrei",
    // English
    "the", "and", "for", "with", "from", "that", "which", "what", "who", "whom", "how", "many",
    "much", "show", "list", "give", "find", "all", "are", "was", "were", "each", "per", "have",
    "has", "had", "their", "its", "most", "least", "than", "more", "less", "into", "over", "under",
    "between", "after", "before", "there", "this", "these", "those", "any", "every", "did", "does",
    "want", "please",
];

/// English and Italian forms of the words business schemas are made of. Matching is by
/// [`similar`], so plurals and small spelling changes are covered.
#[rustfmt::skip]
const SYNONYMS: &[(&str, &str)] = &[
    ("customer", "cliente"), ("client", "cliente"), ("order", "ordine"), ("product", "prodotto"),
    ("item", "articolo"), ("category", "categoria"), ("country", "paese"), ("nation", "nazione"),
    ("city", "citta"), ("town", "comune"), ("region", "regione"), ("province", "provincia"),
    ("address", "indirizzo"), ("return", "reso"), ("refund", "rimborso"), ("price", "prezzo"),
    ("quantity", "quantita"), ("amount", "importo"), ("total", "totale"), ("revenue", "fatturato"),
    ("sales", "vendite"), ("sale", "vendita"), ("invoice", "fattura"), ("payment", "pagamento"),
    ("supplier", "fornitore"), ("vendor", "fornitore"), ("employee", "dipendente"),
    ("user", "utente"), ("store", "negozio"), ("shop", "negozio"), ("warehouse", "magazzino"),
    ("stock", "giacenza"), ("shipment", "spedizione"), ("delivery", "consegna"),
    ("channel", "canale"), ("status", "stato"), ("reason", "motivo"), ("date", "data"),
    ("year", "anno"), ("month", "mese"), ("name", "nome"), ("surname", "cognome"),
    ("line", "riga"), ("discount", "sconto"), ("account", "conto"), ("company", "azienda"),
    ("department", "reparto"), ("course", "corso"), ("student", "studente"),
    ("teacher", "docente"), ("book", "libro"), ("author", "autore"), ("loan", "prestito"),
    // Money words name no table: they point to the columns amounts are made of, which is how
    // the table with order lines gets chosen for a question about revenue.
    // Both languages on the column side, since a question and a schema can each be in either.
    ("revenue", "prezzo"), ("revenue", "quantita"), ("fatturato", "price"), ("fatturato", "quantity"),
    ("fatturato", "prezzo"), ("fatturato", "quantita"),
    ("spent", "prezzo"), ("speso", "price"), ("spesa", "price"), ("incasso", "price"),
    ("speso", "prezzo"), ("spesa", "prezzo"), ("incasso", "prezzo"), ("spent", "quantita"),
    ("speso", "quantita"),
    ("sold", "quantita"), ("venduti", "quantity"), ("pezzi", "quantity"), ("venduti", "quantita"),
    ("pezzi", "quantita"),
];

/// The tables to show the model, most relevant first, as positions in `schema.tables`.
#[must_use]
///
/// `holding_values` are tables with a value the question names (a city, a category): they count
/// as matched even though no word of the question is their name.
pub fn choose(
    schema: &Schema,
    question: &str,
    max_tables: usize,
    holding_values: &[usize],
) -> Vec<usize> {
    let max_tables = max_tables.max(1);
    let scored = scores(schema, question, holding_values);
    let graph = Graph::new(schema);
    let mut chosen: Vec<usize> = scored.iter().map(|&(i, _)| i).take(max_tables).collect();
    if chosen.is_empty() {
        // Nothing matched: the question uses words the schema does not. Small schemas go in
        // whole; large ones contribute their best connected tables.
        let mut by_degree: Vec<usize> = (0..schema.tables.len()).collect();
        by_degree.sort_by_key(|&i| std::cmp::Reverse(graph.degree(i)));
        by_degree.truncate(max_tables);
        return by_degree;
    }
    connect(&graph, &mut chosen, max_tables);
    let matched: Vec<usize> = scored.iter().map(|&(i, _)| i).collect();
    for target in matched.iter().flat_map(|&i| graph.targets(i)) {
        if chosen.len() >= max_tables {
            break;
        }
        if !chosen.contains(&target) {
            chosen.push(target);
        }
    }
    chosen
}

/// The joins that link the question's tables, written out in full:
///
/// ```text
/// To link clienti and paesi: clienti JOIN citta ON clienti.id_citta = citta.id
/// JOIN paesi ON citta.codice_paese = paesi.codice.
/// ```
///
/// Small models skip intermediate tables and use half of a composite key when they have to
/// assemble the path from relations scattered over the schema; a clause to copy removes both
/// mistakes. Only such paths are written: a note about two directly linked tables made the model
/// join them even when the question needed one, which cost more than it fixed. Paths go through
/// `allowed` tables only, the ones the model sees.
#[must_use]
pub fn join_paths(schema: &Schema, core: &[usize], allowed: &[usize]) -> Vec<String> {
    let Some((&first, rest)) = core.split_first() else {
        return Vec::new();
    };
    let links = links(schema, allowed);
    let mut notes = Vec::new();
    let mut linked = vec![first];
    for &table in rest {
        if linked.contains(&table) {
            continue;
        }
        let Some(steps) = shortest_link(&links, &linked, table) else {
            continue;
        };
        for step in &steps {
            if !linked.contains(&step.to) {
                linked.push(step.to);
            }
        }
        let composite = steps
            .iter()
            .any(|s| schema.relations[s.relation].from_columns.len() > 1);
        if steps.len() < 2 && !composite {
            continue;
        }
        let start = steps.first().map_or(table, |s| s.from);
        let mut clause = super::context::sql_name(schema.dialect, &schema.tables[start]);
        for step in &steps {
            clause.push_str(&join_clause(schema, step));
        }
        notes.push(format!(
            "To link {} and {}: {clause}.",
            schema.tables[start].name, schema.tables[table].name
        ));
    }
    notes
}

/// One hop of a join path: from a table already in the query to the next one, through a
/// relation in either direction.
struct Step {
    from: usize,
    to: usize,
    relation: usize,
}

/// For each allowed table, its neighbours with the relation that links them.
fn links(schema: &Schema, allowed: &[usize]) -> HashMap<usize, Vec<(usize, usize)>> {
    let position = |id: &str| schema.tables.iter().position(|t| t.id == id);
    let mut links: HashMap<usize, Vec<(usize, usize)>> = HashMap::new();
    for (r, relation) in schema.relations.iter().enumerate() {
        let (Some(a), Some(b)) = (position(&relation.from_table), position(&relation.to_table))
        else {
            continue;
        };
        if a == b || !allowed.contains(&a) || !allowed.contains(&b) {
            continue;
        }
        links.entry(a).or_default().push((b, r));
        links.entry(b).or_default().push((a, r));
    }
    links
}

/// The fewest hops from any table in `from` to `to`, in order from the linked side.
fn shortest_link(
    links: &HashMap<usize, Vec<(usize, usize)>>,
    from: &[usize],
    to: usize,
) -> Option<Vec<Step>> {
    let mut previous: HashMap<usize, (usize, usize)> = HashMap::new();
    let mut queue: VecDeque<usize> = from.iter().copied().collect();
    let mut seen: HashSet<usize> = from.iter().copied().collect();
    while let Some(node) = queue.pop_front() {
        if node == to {
            let mut steps = Vec::new();
            let mut current = to;
            while let Some(&(parent, relation)) = previous.get(&current) {
                steps.push(Step {
                    from: parent,
                    to: current,
                    relation,
                });
                current = parent;
            }
            steps.reverse();
            return Some(steps);
        }
        for &(next, relation) in links.get(&node).into_iter().flatten() {
            if seen.insert(next) {
                previous.insert(next, (node, relation));
                queue.push_back(next);
            }
        }
    }
    None
}

/// ` JOIN <to> ON <from>.a = <to>.b [AND ...]`, every column pair of the relation.
fn join_clause(schema: &Schema, step: &Step) -> String {
    let dialect = schema.dialect;
    let relation = &schema.relations[step.relation];
    let from = &schema.tables[step.from];
    let to = &schema.tables[step.to];
    // The relation may point either way along the step.
    let (from_columns, to_columns) = if relation.from_table == from.id {
        (&relation.from_columns, &relation.to_columns)
    } else {
        (&relation.to_columns, &relation.from_columns)
    };
    let from_name = super::context::sql_name(dialect, from);
    let to_name = super::context::sql_name(dialect, to);
    let pairs: Vec<String> = from_columns
        .iter()
        .zip(to_columns)
        .map(|(a, b)| {
            format!(
                "{from_name}.{} = {to_name}.{}",
                super::context::quote(dialect, a),
                super::context::quote(dialect, b)
            )
        })
        .collect();
    format!(" JOIN {to_name} ON {}", pairs.join(" AND "))
}

/// The (table id, lower-case column) pairs whose names match a word of the question, synonyms
/// included: "fatturato" names `righe_ordine.prezzo` and `righe_ordine.quantita`.
#[must_use]
pub fn question_columns(schema: &Schema, question: &str) -> super::context::Keep {
    let words = question_words(question);
    let mut found = super::context::Keep::new();
    for table in &schema.tables {
        for column in &table.columns {
            if name_parts(&column.name)
                .iter()
                .any(|part| words.iter().any(|w| similar(w, part)))
            {
                found.insert((table.id.clone(), column.name.to_lowercase()));
            }
        }
    }
    found
}

/// Words that describe time, calculation or quantity in general. A note that mentions "anno" or
/// "media" is not about every question that does: matched against such words, notes pulled
/// return dates into questions per year and line prices into plain averages, and the
/// evaluation dropped from 50 to 43 of 57.
#[rustfmt::skip]
const GENERIC: &[&str] = &[
    "anno", "anni", "mese", "mesi", "giorno", "giorni", "data", "date", "settimana", "ora",
    "year", "years", "month", "months", "day", "days", "week",
    "media", "medio", "medi", "medie", "average", "mean", "totale", "totali", "total", "somma",
    "sum", "valore", "valori", "value", "values", "numero", "number", "conteggio", "count",
    "prima", "poi", "ogni", "first", "then", "each", "every", "calcolare", "compute", "usarlo",
    "use", "scritta", "scritto", "written",
];

/// A note whose words meet the question's: the definition the question relies on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoteHit {
    pub table: usize,
    pub column: Option<String>,
    pub text: String,
}

/// Notes that share a meaningful word with the question: "annullati" meets the note
/// "4 = annullato" on `ordini.stato`, "fatturato" the note on `righe_ordine.prezzo`.
///
/// Only words that are not names in the schema count. Notes mention tables and columns all the
/// time ("la somma di quantita * prezzo delle sue righe"), and those words would pull in the
/// note's table for any question about prices; the words that say what something means are the
/// ones that carry information.
#[must_use]
pub fn notes_matching(schema: &Schema, facts: &Facts, question: &str) -> Vec<NoteHit> {
    // The question's own words: the synonym list links "prezzo" to "fatturato" and "spesa" to
    // choose tables, which would make every question about a price meet the revenue note.
    let words = plain_words(question);
    let names: Vec<String> = schema
        .tables
        .iter()
        .flat_map(|t| {
            name_parts(&t.name)
                .into_iter()
                .chain(t.columns.iter().flat_map(|c| name_parts(&c.name)))
        })
        .collect();
    let mut hits = Vec::new();
    for (table_id, column, text) in facts.notes() {
        let Some(table) = schema.tables.iter().position(|t| t.id == table_id) else {
            continue;
        };
        // Without synonyms: "ordine" in a note would otherwise also become "order", a word no
        // schema name excludes, and match every question about orders.
        let meaningful: Vec<String> = plain_words(&text)
            .into_iter()
            .filter(|w| !names.iter().any(|n| similar(w, n)))
            .filter(|w| !GENERIC.iter().any(|g| similar(w, g)))
            .collect();
        if meaningful
            .iter()
            .any(|m| words.iter().any(|w| similar(w, m)))
        {
            hits.push(NoteHit {
                table,
                column,
                text,
            });
        }
    }
    hits
}

/// The tables the question is about: named by a word of it, or holding a value it names. Tables
/// matched through columns are not: counting them made the model join tables it did not need.
#[must_use]
pub fn core_tables(schema: &Schema, question: &str, holding_values: &[usize]) -> Vec<usize> {
    scores(schema, question, holding_values)
        .into_iter()
        .filter(|&(_, score)| score >= TABLE_MATCH)
        .map(|(i, _)| i)
        .collect()
}

/// Column name parts shared by this many tables say nothing about which table a question means:
/// "nome", "id" and "data" are everywhere.
const COMMON_COLUMN_TABLES: usize = 3;

/// Tables with a positive score, best first; equal scores keep schema order, so the choice is
/// deterministic.
fn scores(schema: &Schema, question: &str, holding_values: &[usize]) -> Vec<(usize, u32)> {
    let words = question_words(question);
    let mut tables_with_part: HashMap<String, usize> = HashMap::new();
    for table in &schema.tables {
        let parts: HashSet<String> = table
            .columns
            .iter()
            .flat_map(|c| name_parts(&c.name))
            .collect();
        for part in parts {
            *tables_with_part.entry(part).or_default() += 1;
        }
    }
    let distinctive =
        |part: &String| tables_with_part.get(part).copied().unwrap_or(0) < COMMON_COLUMN_TABLES;

    let mut scored: Vec<(usize, u32)> = schema
        .tables
        .iter()
        .enumerate()
        .map(|(i, table)| {
            let table_parts = name_parts(&table.name);
            let column_parts: Vec<String> = table
                .columns
                .iter()
                .flat_map(|c| name_parts(&c.name))
                .filter(distinctive)
                .collect();
            let score = words
                .iter()
                .map(|word| {
                    if table_parts.iter().any(|p| similar(word, p)) {
                        TABLE_MATCH
                    } else if column_parts.iter().any(|p| similar(word, p)) {
                        COLUMN_MATCH
                    } else {
                        0
                    }
                })
                .sum::<u32>();
            let named_value = if holding_values.contains(&i) {
                TABLE_MATCH
            } else {
                0
            };
            (i, score + named_value)
        })
        .filter(|&(_, score)| score > 0)
        .collect();
    scored.sort_by_key(|&(_, score)| std::cmp::Reverse(score));
    scored
}

/// Adds the tables on the shortest relation path between each matched table and the ones before
/// it, while there is room.
fn connect(graph: &Graph, chosen: &mut Vec<usize>, max_tables: usize) {
    let matched = chosen.clone();
    let mut connected: HashSet<usize> = HashSet::from([matched[0]]);
    for &table in &matched[1..] {
        if let Some(path) = graph.path_to_any(table, &connected) {
            for &bridge in &path {
                if chosen.len() >= max_tables {
                    break;
                }
                if !chosen.contains(&bridge) {
                    chosen.push(bridge);
                }
                connected.insert(bridge);
            }
        }
        connected.insert(table);
    }
}

/// Relations as an undirected graph: a join works in both directions.
struct Graph {
    edges: HashMap<usize, Vec<usize>>,
    /// Tables each table points to with a foreign key.
    outgoing: HashMap<usize, Vec<usize>>,
}

impl Graph {
    fn new(schema: &Schema) -> Self {
        let index: HashMap<&str, usize> = schema
            .tables
            .iter()
            .enumerate()
            .map(|(i, t)| (t.id.as_str(), i))
            .collect();
        let mut edges: HashMap<usize, Vec<usize>> = HashMap::new();
        let mut outgoing: HashMap<usize, Vec<usize>> = HashMap::new();
        for relation in &schema.relations {
            let (Some(&a), Some(&b)) = (
                index.get(relation.from_table.as_str()),
                index.get(relation.to_table.as_str()),
            ) else {
                continue;
            };
            if a != b {
                edges.entry(a).or_default().push(b);
                edges.entry(b).or_default().push(a);
                outgoing.entry(a).or_default().push(b);
            }
        }
        Self { edges, outgoing }
    }

    fn targets(&self, table: usize) -> impl Iterator<Item = usize> + '_ {
        self.outgoing.get(&table).into_iter().flatten().copied()
    }

    fn degree(&self, table: usize) -> usize {
        self.edges.get(&table).map_or(0, Vec::len)
    }

    /// Tables strictly between `from` and the nearest table of `targets`, nearest to `from`
    /// first. `None` when no target is reachable within [`MAX_BRIDGE`] steps.
    fn path_to_any(&self, from: usize, targets: &HashSet<usize>) -> Option<Vec<usize>> {
        let mut previous: HashMap<usize, usize> = HashMap::new();
        let mut queue = VecDeque::from([(from, 0usize)]);
        let mut seen = HashSet::from([from]);
        while let Some((node, depth)) = queue.pop_front() {
            if node != from && targets.contains(&node) {
                let mut path = Vec::new();
                let mut step = previous.get(&node).copied();
                while let Some(current) = step {
                    if current == from {
                        break;
                    }
                    path.push(current);
                    step = previous.get(&current).copied();
                }
                path.reverse();
                return Some(path);
            }
            if depth > MAX_BRIDGE {
                continue;
            }
            for &next in self.edges.get(&node).into_iter().flatten() {
                if seen.insert(next) {
                    previous.insert(next, node);
                    queue.push_back((next, depth + 1));
                }
            }
        }
        None
    }
}

/// Words of a text worth matching, as written: no stopwords, no short words, no translations.
fn plain_words(text: &str) -> Vec<String> {
    let mut words: Vec<String> = Vec::new();
    for word in text
        .split(|c: char| !c.is_alphanumeric())
        .map(str::to_lowercase)
    {
        if word.chars().count() >= 3
            && !STOPWORDS.contains(&word.as_str())
            && !words.contains(&word)
        {
            words.push(word);
        }
    }
    words
}

fn question_words(question: &str) -> Vec<String> {
    let mut words: Vec<String> = Vec::new();
    for word in question
        .split(|c: char| !c.is_alphanumeric())
        .map(str::to_lowercase)
    {
        if word.chars().count() < 3 || STOPWORDS.contains(&word.as_str()) {
            continue;
        }
        let translations = SYNONYMS.iter().filter_map(|&(en, it)| {
            if similar(&word, en) {
                Some(it)
            } else if similar(&word, it) {
                Some(en)
            } else {
                None
            }
        });
        for candidate in std::iter::once(word.as_str()).chain(translations) {
            if !words.iter().any(|w| w == candidate) {
                words.push(candidate.to_owned());
            }
        }
    }
    words
}

/// Lower-case parts of an identifier, split on separators and camel case, plus the whole name.
fn name_parts(name: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut current = String::new();
    let mut previous_lower = false;
    for c in name.chars() {
        if !c.is_alphanumeric() {
            previous_lower = false;
            if !current.is_empty() {
                parts.push(std::mem::take(&mut current));
            }
            continue;
        }
        if c.is_uppercase() && previous_lower && !current.is_empty() {
            parts.push(std::mem::take(&mut current));
        }
        previous_lower = c.is_lowercase() || c.is_ascii_digit();
        current.extend(c.to_lowercase());
    }
    if !current.is_empty() {
        parts.push(current);
    }
    let whole = name.to_lowercase();
    if parts.len() > 1 && !parts.contains(&whole) {
        parts.push(whole);
    }
    parts.retain(|p| p.chars().count() >= 3);
    parts
}

/// Same word up to its ending: a shared start of at least four letters that covers all but the
/// last two letters of the shorter word, with lengths at most three apart. `clienti` matches
/// `cliente` and `client`; `anno` does not match `annullato`.
fn similar(word: &str, part: &str) -> bool {
    if word == part {
        return true;
    }
    let shared = word
        .chars()
        .zip(part.chars())
        .take_while(|(a, b)| a == b)
        .count();
    let (a, b) = (word.chars().count(), part.chars().count());
    // The length check keeps a short word from matching every longer one it starts:
    // `data` is not `database`.
    shared >= 4 && shared + 2 >= a.min(b) && a.abs_diff(b) <= 3
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shop() -> Schema {
        use crate::schema::{Column, Relation, RelationSource, Table, TableKind};
        let table = |name: &str, columns: &[&str]| Table {
            id: name.into(),
            namespace: None,
            name: name.into(),
            kind: TableKind::Table,
            columns: columns
                .iter()
                .map(|c| Column {
                    name: (*c).into(),
                    data_type: "INTEGER".into(),
                    nullable: true,
                })
                .collect(),
            primary_key: vec!["id".into()],
            indexes: Vec::new(),
            estimated_rows: None,
            definition: None,
        };
        let relation = |from: &str, fc: &[&str], to: &str, tc: &[&str]| Relation {
            from_table: from.into(),
            from_columns: fc.iter().map(|c| (*c).to_string()).collect(),
            to_table: to.into(),
            to_columns: tc.iter().map(|c| (*c).to_string()).collect(),
            source: RelationSource::Declared,
            confidence: None,
        };
        Schema {
            dialect: crate::dialect::Dialect::Sqlite,
            tables: vec![
                table("customers", &["id", "name"]),
                table("orders", &["id", "customer_id"]),
                table("lines", &["order_id", "line", "quantity"]),
                table("returns", &["id", "order_id", "line"]),
            ],
            relations: vec![
                relation("orders", &["customer_id"], "customers", &["id"]),
                relation("lines", &["order_id"], "orders", &["id"]),
                relation(
                    "returns",
                    &["order_id", "line"],
                    "lines",
                    &["order_id", "line"],
                ),
            ],
        }
    }

    #[test]
    fn join_paths_are_written_in_full_with_every_key_column() {
        let schema = shop();
        let all: Vec<usize> = (0..4).collect();
        assert_eq!(
            join_paths(&schema, &[0, 3], &all),
            [
                "To link customers and returns: customers JOIN orders ON customers.id = orders.customer_id JOIN lines ON orders.id = lines.order_id JOIN returns ON lines.order_id = returns.order_id AND lines.line = returns.line."
            ]
        );
        // A path through a table the model does not see is not given.
        assert_eq!(join_paths(&schema, &[0, 3], &[0, 2, 3]).len(), 0);
        // One table needs no join, and neither do two linked by a simple key.
        assert_eq!(join_paths(&schema, &[1], &all).len(), 0);
        assert_eq!(join_paths(&schema, &[0, 1], &all).len(), 0);
        // A composite key is written even between neighbours.
        assert_eq!(join_paths(&schema, &[2, 3], &all).len(), 1);
    }

    #[test]
    fn words_match_across_endings() {
        assert!(similar("clienti", "cliente"));
        assert!(similar("customers", "customer"));
        assert!(similar("ordini", "ordine"));
        assert!(similar("totale", "total"));
        assert!(!similar("anno", "annullato"));
        assert!(!similar("data", "database"));
        assert!(!similar("prodotti", "produttore"));
    }

    #[test]
    fn identifiers_split_into_parts() {
        assert_eq!(name_parts("order_lines"), ["order", "lines", "order_lines"]);
        assert_eq!(name_parts("customerId"), ["customer", "customerid"]);
        assert_eq!(name_parts("id"), Vec::<String>::new());
    }

    #[test]
    fn stopwords_and_short_words_are_dropped() {
        assert_eq!(
            question_words("Quali sono i clienti di Roma?"),
            ["clienti", "customer", "cliente", "roma"]
        );
    }
}
