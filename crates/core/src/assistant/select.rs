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
    ("revenue", "prezzo"), ("revenue", "quantita"), ("fatturato", "price"), ("fatturato", "quantity"),
    ("spent", "prezzo"), ("speso", "price"), ("spesa", "price"), ("incasso", "price"),
    ("sold", "quantita"), ("venduti", "quantity"), ("pezzi", "quantity"),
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
    let words = question_words(question);
    let mut scored: Vec<(usize, u32)> = schema
        .tables
        .iter()
        .enumerate()
        .map(|(i, table)| {
            let table_parts = name_parts(&table.name);
            let column_parts: Vec<Vec<String>> =
                table.columns.iter().map(|c| name_parts(&c.name)).collect();
            let score = words
                .iter()
                .map(|word| {
                    if table_parts.iter().any(|p| similar(word, p)) {
                        TABLE_MATCH
                    } else if column_parts.iter().flatten().any(|p| similar(word, p)) {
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
    // Stable sort: equal scores keep schema order, so the choice is deterministic.
    scored.sort_by_key(|&(_, score)| std::cmp::Reverse(score));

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
