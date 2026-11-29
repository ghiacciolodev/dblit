//! The pipeline against a scripted model and a real SQLite file: every branch without Ollama.

use std::sync::Mutex;
use std::time::Duration;

use serde_json::json;
use tokio_util::sync::CancellationToken;

use super::*;
use crate::connect::Database;
use crate::llm::{GenerateRequest, Generated, LlmError, Provider};
use crate::schema;
use crate::test_support::{SHOP_SQL, sqlite_fixture};

/// Answers with the scripted replies in order and keeps every request it received.
struct Scripted {
    replies: Mutex<Vec<String>>,
    seen: Mutex<Vec<GenerateRequest>>,
}

impl Scripted {
    fn new(replies: &[serde_json::Value]) -> Self {
        Self {
            replies: Mutex::new(replies.iter().rev().map(ToString::to_string).collect()),
            seen: Mutex::new(Vec::new()),
        }
    }

    fn requests(&self) -> Vec<GenerateRequest> {
        self.seen.lock().unwrap().clone()
    }
}

impl Provider for Scripted {
    fn model(&self) -> &'static str {
        "scripted"
    }

    fn context_tokens(&self) -> u32 {
        8192
    }

    // The trait method is async; the script answers at once.
    #[allow(clippy::unused_async_trait_impl)]
    async fn generate(
        &self,
        request: &GenerateRequest,
        on_progress: &(dyn Fn(u32) + Send + Sync),
        cancel: &CancellationToken,
    ) -> Result<Generated, LlmError> {
        if cancel.is_cancelled() {
            return Err(LlmError::Cancelled);
        }
        self.seen.lock().unwrap().push(request.clone());
        let text = self
            .replies
            .lock()
            .unwrap()
            .pop()
            .expect("the pipeline asked more often than scripted");
        on_progress(1);
        Ok(Generated {
            text,
            prompt_tokens: 100,
            output_tokens: 20,
            elapsed_ms: 5,
        })
    }
}

fn query(plan: &str, sql: &str) -> serde_json::Value {
    json!({ "plan": plan, "sql": sql, "missing_tables": [], "question": "" })
}

const DATA: &str = "
    INSERT INTO customers VALUES (1, 'Ada', 'ada@example.com'), (2, 'Bruno', NULL);
    INSERT INTO orders VALUES (10, 1, 1, '2025-01-05'), (11, 1, 2, '2025-02-01'), (12, 2, 1, '2025-03-10');
    INSERT INTO order_lines VALUES (10, 1, 3), (11, 1, 1), (12, 1, 5);
";

struct Fixture {
    _dir: tempfile::TempDir,
    db: Database,
    schema: Schema,
}

async fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let path = sqlite_fixture(dir.path(), &format!("{SHOP_SQL}{DATA}")).await;
    let db = Database::open_file(&path).await.unwrap();
    let schema = schema::introspect(&db).await.unwrap();
    Fixture {
        _dir: dir,
        db,
        schema,
    }
}

fn settings() -> Settings {
    Settings::new(4000, 2, 100, Duration::from_secs(5))
}

async fn ask_with(model: &Scripted, fx: &Fixture, question: &str) -> (Answer, Vec<Step>) {
    let steps = Mutex::new(Vec::new());
    let answer = ask(
        model,
        &fx.db,
        &fx.schema,
        &Facts::default(),
        question,
        &settings(),
        &|step| steps.lock().unwrap().push(step),
        &CancellationToken::new(),
    )
    .await
    .unwrap();
    (answer, steps.into_inner().unwrap())
}

#[tokio::test]
async fn a_correct_query_runs_on_the_first_attempt() {
    let fx = fixture().await;
    let model = Scripted::new(&[query(
        "Conto gli ordini per cliente.",
        "SELECT c.name, COUNT(*) AS n FROM customers c JOIN orders o ON o.customer_id = c.id \
         GROUP BY c.name ORDER BY n DESC",
    )]);
    let (answer, steps) = ask_with(&model, &fx, "Quanti ordini ha ogni cliente?").await;

    let Answer::Query {
        result,
        attempts,
        plan,
        footprint,
        ..
    } = answer
    else {
        panic!("expected a query, got {answer:?}")
    };
    assert_eq!(attempts, 1);
    assert_eq!(plan, "Conto gli ordini per cliente.");
    assert_eq!(result.rows.len(), 2);
    assert_eq!(footprint.tables.len(), 2);

    let Step::Tables { tables, .. } = &steps[0] else {
        panic!("tables come first")
    };
    assert!(tables.contains(&"orders".to_owned()) && tables.contains(&"customers".to_owned()));
    assert!(steps.iter().any(|s| matches!(s, Step::Running { .. })));

    let request = &model.requests()[0];
    assert!(request.messages[0].content.contains("SQLite"));
    assert!(
        request.messages[0]
            .content
            .contains("customer_id INTEGER -> customers.id")
    );
    // Examples on the real tables come before the question, as earlier turns.
    assert!(request.messages[1].content.starts_with("How many orders"));
    assert!(
        request.messages[2]
            .content
            .contains("GROUP BY p.id, p.name")
    );
    assert_eq!(
        request.messages.last().unwrap().content,
        "Quanti ordini ha ogni cliente?"
    );
}

#[tokio::test]
async fn an_unknown_column_is_repaired_with_the_real_column_names() {
    let fx = fixture().await;
    let model = Scripted::new(&[
        query("", "SELECT o.total FROM orders o"),
        query("", "SELECT o.status FROM orders o"),
    ]);
    let (answer, steps) = ask_with(&model, &fx, "order status").await;

    assert!(
        matches!(answer, Answer::Query { attempts: 2, .. }),
        "{answer:?}"
    );
    assert!(
        steps
            .iter()
            .any(|s| matches!(s, Step::Problems { attempt: 0, .. }))
    );
    let repair = model.requests()[1].messages.last().unwrap().content.clone();
    assert!(repair.contains("total"), "{repair}");
    assert!(
        repair.contains("Columns of orders: id, customer_id, status, ordered_at"),
        "{repair}"
    );
    // The conversation is only appended to, so the server can reuse its cached prefix.
    let first = &model.requests()[0].messages;
    assert_eq!(
        &model.requests()[1].messages[..first.len()],
        first.as_slice()
    );
}

#[tokio::test]
async fn invalid_json_counts_as_an_attempt() {
    let fx = fixture().await;
    let model = Scripted::new(&[
        json!("not an object"),
        query("", "SELECT id FROM customers"),
    ]);
    let (answer, _) = ask_with(&model, &fx, "customers").await;
    assert!(
        matches!(answer, Answer::Query { attempts: 2, .. }),
        "{answer:?}"
    );
}

#[tokio::test]
async fn a_clarifying_question_goes_back_to_the_user() {
    let fx = fixture().await;
    let model = Scripted::new(&[json!({
        "plan": "", "sql": "", "missing_tables": [],
        "question": "Per data dell'ordine o di spedizione?"
    })]);
    let (answer, _) = ask_with(&model, &fx, "ordini di marzo").await;
    assert!(
        matches!(answer, Answer::Question { ref question, .. } if question.contains("spedizione"))
    );
}

#[tokio::test]
async fn a_missing_table_is_added_and_the_question_asked_again() {
    let fx = fixture().await;
    let model = Scripted::new(&[
        json!({ "plan": "", "sql": "", "missing_tables": ["order_lines"], "question": "" }),
        query("", "SELECT SUM(quantity) FROM order_lines"),
    ]);
    let (answer, steps) = ask_with(&model, &fx, "customers").await;

    assert!(
        matches!(answer, Answer::Query { attempts: 1, .. }),
        "{answer:?}"
    );
    let requests = model.requests();
    assert!(
        !requests[0].messages[0]
            .content
            .contains("TABLE order_lines")
    );
    assert!(
        requests[1].messages[0]
            .content
            .contains("TABLE order_lines")
    );
    // The first round's reply is not carried over: the conversation starts over.
    assert!(
        requests[1]
            .messages
            .iter()
            .all(|m| !m.content.contains("\"missing_tables\":[\"order_lines\"]")),
        "{:?}",
        requests[1].messages
    );
    assert_eq!(requests[1].messages.last().unwrap().content, "customers");
    assert_eq!(
        steps
            .iter()
            .filter(|s| matches!(s, Step::Tables { .. }))
            .count(),
        2
    );
}

#[tokio::test]
async fn writes_are_refused_and_the_attempts_run_out() {
    let fx = fixture().await;
    let model = Scripted::new(&[
        query("", "DELETE FROM orders"),
        query("", "DELETE FROM orders"),
        query("", "UPDATE orders SET status = 0"),
    ]);
    let (answer, _) = ask_with(&model, &fx, "remove all orders").await;

    let Answer::Failed {
        sql,
        problems,
        attempts,
        ..
    } = answer
    else {
        panic!("expected a failure, got {answer:?}")
    };
    assert_eq!(attempts, 3);
    assert_eq!(sql.as_deref(), Some("UPDATE orders SET status = 0"));
    assert!(
        problems[0].contains("only queries that read data"),
        "{problems:?}"
    );
    assert_eq!(model.requests().len(), 3);
}

#[tokio::test]
async fn a_repeated_query_is_called_out_and_the_temperature_rises() {
    let fx = fixture().await;
    let bad = "SELECT status FROM orders ORDER BY COUNT(*) DESC";
    let model = Scripted::new(&[
        query("", bad),
        query("", &format!("{bad};")),
        query(
            "",
            "SELECT status FROM orders GROUP BY status ORDER BY COUNT(*) DESC",
        ),
    ]);
    let (answer, _) = ask_with(&model, &fx, "most common order status").await;

    assert!(
        matches!(answer, Answer::Query { attempts: 3, .. }),
        "{answer:?}"
    );
    let requests = model.requests();
    assert!(requests[1].temperature < 0.01);
    assert!(
        !requests[1]
            .messages
            .last()
            .unwrap()
            .content
            .contains("same query")
    );
    assert!(requests[2].temperature > 0.1);
    assert!(
        requests[2]
            .messages
            .last()
            .unwrap()
            .content
            .contains("same query")
    );
}

#[tokio::test]
async fn a_query_is_run_even_when_the_model_also_asks_something() {
    let fx = fixture().await;
    let model = Scripted::new(&[json!({
        "plan": "", "sql": "SELECT COUNT(*) FROM customers",
        "missing_tables": [], "question": "Do you want inactive customers too?"
    })]);
    let (answer, _) = ask_with(&model, &fx, "how many customers").await;
    assert!(matches!(answer, Answer::Query { .. }), "{answer:?}");
}

#[tokio::test]
async fn a_question_that_repeats_the_users_words_is_sent_back() {
    let fx = fixture().await;
    let model = Scripted::new(&[
        json!({ "plan": "", "sql": "", "missing_tables": [], "question": "How many customers?" }),
        query("", "SELECT COUNT(*) FROM customers"),
    ]);
    let (answer, _) = ask_with(&model, &fx, "how many  customers?").await;
    assert!(
        matches!(answer, Answer::Query { attempts: 2, .. }),
        "{answer:?}"
    );
}

#[tokio::test]
async fn an_english_question_finds_tables_named_in_italian() {
    let dir = tempfile::tempdir().unwrap();
    let path = sqlite_fixture(
        dir.path(),
        "CREATE TABLE paesi (codice TEXT PRIMARY KEY, nome TEXT);
         CREATE TABLE citta (id INTEGER PRIMARY KEY, nome TEXT, codice_paese TEXT REFERENCES paesi (codice));
         CREATE TABLE clienti (id INTEGER PRIMARY KEY, nome TEXT, id_citta INTEGER REFERENCES citta (id));
         CREATE TABLE prodotti (id INTEGER PRIMARY KEY, nome TEXT);",
    )
    .await;
    let db = Database::open_file(&path).await.unwrap();
    let schema = schema::introspect(&db).await.unwrap();
    let names = |indices: Vec<usize>| -> Vec<String> {
        indices
            .into_iter()
            .map(|i| schema.tables[i].name.clone())
            .collect()
    };

    let chosen = names(select::choose(
        &schema,
        "Which country has the most customers?",
        8,
        &[],
    ));
    assert!(
        chosen[..2].contains(&"paesi".to_owned()) && chosen[..2].contains(&"clienti".to_owned()),
        "{chosen:?}"
    );
    assert!(chosen.contains(&"citta".to_owned()), "{chosen:?}");
    assert!(!chosen.contains(&"prodotti".to_owned()), "{chosen:?}");

    // A value such as a city name matches no table, but the table customers point to comes along.
    let chosen = names(select::choose(
        &schema,
        "Quanti clienti abitano a Milano?",
        8,
        &[],
    ));
    assert_eq!(chosen, ["clienti", "citta"]);
}

#[tokio::test]
async fn a_database_error_is_sent_back_for_repair() {
    let fx = fixture().await;
    // Parses and names real columns, but SQLite rejects the aggregate in WHERE.
    let model = Scripted::new(&[
        query("", "SELECT customer_id FROM orders WHERE COUNT(*) > 1"),
        query(
            "",
            "SELECT customer_id FROM orders GROUP BY customer_id HAVING COUNT(*) > 1",
        ),
    ]);
    let (answer, _) = ask_with(&model, &fx, "customers with more than one order").await;
    assert!(
        matches!(answer, Answer::Query { attempts: 2, .. }),
        "{answer:?}"
    );
    let repair = model.requests()[1].messages.last().unwrap().content.clone();
    assert!(repair.contains("the database refused it"), "{repair}");
}

#[tokio::test]
async fn an_empty_result_comes_with_a_note() {
    let fx = fixture().await;
    let model = Scripted::new(&[query("", "SELECT id FROM orders WHERE status = 99")]);
    let (answer, _) = ask_with(&model, &fx, "orders with status 99").await;
    let Answer::Query { notes, .. } = answer else {
        panic!("expected a query")
    };
    assert!(notes.iter().any(|n| n.contains("no rows")), "{notes:?}");
}

#[tokio::test]
async fn cancelling_stops_before_the_model_is_asked() {
    let fx = fixture().await;
    let model = Scripted::new(&[]);
    let cancel = CancellationToken::new();
    cancel.cancel();
    let error = ask(
        &model,
        &fx.db,
        &fx.schema,
        &Facts::default(),
        "anything",
        &settings(),
        &|_| {},
        &cancel,
    )
    .await
    .unwrap_err();
    assert!(matches!(error, AssistError::Cancelled));
}

#[tokio::test]
async fn an_empty_question_is_rejected() {
    let fx = fixture().await;
    let model = Scripted::new(&[]);
    let error = ask(
        &model,
        &fx.db,
        &fx.schema,
        &Facts::default(),
        "   ",
        &settings(),
        &|_| {},
        &CancellationToken::new(),
    )
    .await
    .unwrap_err();
    assert!(matches!(error, AssistError::EmptyQuestion));
}

#[tokio::test]
async fn tables_between_two_matches_are_added_to_connect_them() {
    let fx = fixture().await;
    let ids = |indices: Vec<usize>| -> Vec<String> {
        indices
            .into_iter()
            .map(|i| fx.schema.tables[i].id.clone())
            .collect()
    };
    // `quantity` is a column of order_lines, `customers` a table; orders sits between them.
    let chosen = ids(select::choose(
        &fx.schema,
        "quantity bought by each customer",
        8,
        &[],
    ));
    assert_eq!(chosen[0], "customers");
    assert!(chosen.contains(&"order_lines".to_owned()), "{chosen:?}");
    assert!(chosen.contains(&"orders".to_owned()), "{chosen:?}");

    // With no word in common, a small schema goes in whole.
    let all = ids(select::choose(&fx.schema, "xyz", 8, &[]));
    assert_eq!(all.len(), fx.schema.tables.len());
}

#[tokio::test]
async fn the_context_shrinks_to_fit_the_budget() {
    let fx = fixture().await;
    let all: Vec<usize> = (0..fx.schema.tables.len()).collect();
    let none = context::Keep::new();
    let full = context::render(&fx.schema, &Facts::default(), &all, 10_000, &none);
    assert!(full.compacted.is_empty() && full.dropped.is_empty());
    assert!(
        full.text.contains("PRIMARY KEY (order_id, line_no)"),
        "{}",
        full.text
    );

    let tight = context::render(
        &fx.schema,
        &Facts::default(),
        &all,
        crate::llm::estimate_tokens(&full.text) / 2,
        &none,
    );
    assert!(!tight.compacted.is_empty() || !tight.dropped.is_empty());
    assert!(tight.text.len() < full.text.len());

    // Shrunk tables keep the columns the question names.
    let orders = fx
        .schema
        .tables
        .iter()
        .position(|t| t.id == "orders")
        .unwrap();
    let keep = select::question_columns(&fx.schema, "count by status");
    let shrunk = context::render(&fx.schema, &Facts::default(), &[orders], 1, &keep);
    assert_eq!(shrunk.dropped, [orders]);
    let table = &fx.schema.tables[orders];
    let compact = context::render_table(&fx.schema, &Facts::default(), table, Some(&keep));
    assert!(compact.contains("  status INTEGER"), "{compact}");
    assert!(compact.contains("  customer_id INTEGER"), "{compact}");
    assert!(!compact.contains("ordered_at"), "{compact}");
}

#[tokio::test]
async fn values_notes_and_question_notes_reach_the_model() {
    let fx = fixture().await;
    let mut facts = facts::gather(&fx.db, &fx.schema, &CancellationToken::new()).await;
    facts.set_notes([(
        "orders".into(),
        Some("status".into()),
        "1 = paid, 2 = shipped".into(),
    )]);
    let model = Scripted::new(&[query("", "SELECT COUNT(*) FROM orders WHERE status = 1")]);
    let answer = ask(
        &model,
        &fx.db,
        &fx.schema,
        &facts,
        "How many orders were paid in 2025?",
        &settings(),
        &|_| {},
        &CancellationToken::new(),
    )
    .await
    .unwrap();
    assert!(matches!(answer, Answer::Query { .. }), "{answer:?}");

    let request = &model.requests()[0];
    let system = &request.messages[0].content;
    assert!(
        system.contains("status INTEGER -- 1 = paid, 2 = shipped; values: 1, 2"),
        "{system}"
    );
    // Customers hold names and emails: their values never reach the model.
    assert!(
        !system.contains("Ada") && !system.contains("example.com"),
        "{system}"
    );
    let question = &request.messages.last().unwrap().content;
    assert!(
        question.starts_with("How many orders were paid in 2025?\n\nNotes:"),
        "{question}"
    );
    assert!(question.contains("2025 is a year"), "{question}");
}

#[tokio::test]
async fn the_native_template_is_one_message_in_the_models_own_format() {
    let fx = fixture().await;
    let mut settings = settings();
    settings.reply_format = prompt::ReplyFormat::Sql;
    settings.native_prompt = true;
    // Plain text, not a JSON value: what a model made for SQL answers.
    let raw = Scripted {
        replies: Mutex::new(vec!["SELECT COUNT(*) FROM customers".into()]),
        seen: Mutex::new(Vec::new()),
    };
    let answer = ask(
        &raw,
        &fx.db,
        &fx.schema,
        &Facts::default(),
        "how many customers",
        &settings,
        &|_| {},
        &CancellationToken::new(),
    )
    .await
    .unwrap();
    assert!(matches!(answer, Answer::Query { .. }), "{answer:?}");

    let request = &raw.requests()[0];
    assert_eq!(request.format, None);
    // One user message in the template the model was trained on: M-Schema, then the question.
    assert_eq!(request.messages.len(), 1);
    let text = &request.messages[0].content;
    assert!(text.starts_with("你是一名SQLite专家"), "{text}");
    assert!(
        text.contains("# Table: customers\n[\n(id:INTEGER, Primary Key)"),
        "{text}"
    );
    assert!(text.ends_with("how many customers\n\n```sql"), "{text}");
    assert!(!text.contains("missing_tables"), "{text}");
}

#[tokio::test]
async fn candidates_vote_and_the_most_agreed_result_wins() {
    let fx = fixture().await;
    let mut settings = settings();
    settings.reply_format = prompt::ReplyFormat::Sql;
    settings.candidates = 3;
    // The first candidate filters by mistake; the two extra ones agree with each other.
    let model = Scripted {
        replies: Mutex::new(vec![
            "SELECT COUNT(*) FROM customers".into(),
            "SELECT COUNT(id) FROM customers".into(),
            "SELECT COUNT(*) FROM customers WHERE id = 1".into(),
        ]),
        seen: Mutex::new(Vec::new()),
    };
    let steps = Mutex::new(Vec::new());
    let answer = ask(
        &model,
        &fx.db,
        &fx.schema,
        &Facts::default(),
        "how many customers",
        &settings,
        &|step| steps.lock().unwrap().push(step),
        &CancellationToken::new(),
    )
    .await
    .unwrap();

    let Answer::Query { sql, result, .. } = answer else {
        panic!("expected a query, got {answer:?}")
    };
    assert_eq!(sql, "SELECT COUNT(id) FROM customers");
    assert_eq!(result.rows, [[crate::exec::Cell::Number(2.0)]]);
    assert!(steps.into_inner().unwrap().contains(&Step::Voted {
        candidates: 3,
        agreeing: 2
    }));
    let requests = model.requests();
    assert!(requests[0].temperature < 0.01);
    assert!(requests[1].temperature > 0.5 && requests[2].temperature > 0.5);
    assert_ne!(requests[1].seed, requests[2].seed);
}

#[tokio::test]
async fn by_default_a_sql_model_gets_our_rules_and_plain_sql_examples() {
    let fx = fixture().await;
    let mut settings = settings();
    settings.reply_format = prompt::ReplyFormat::Sql;
    let model = Scripted {
        replies: Mutex::new(vec!["SELECT COUNT(*) FROM customers".into()]),
        seen: Mutex::new(Vec::new()),
    };
    let answer = ask(
        &model,
        &fx.db,
        &fx.schema,
        &Facts::default(),
        "how many customers",
        &settings,
        &|_| {},
        &CancellationToken::new(),
    )
    .await
    .unwrap();
    assert!(matches!(answer, Answer::Query { .. }), "{answer:?}");

    let request = &model.requests()[0];
    assert_eq!(request.format, None);
    assert!(
        request.messages[0]
            .content
            .contains("Reply with the SQL query only")
    );
    assert!(request.messages[2].content.starts_with("SELECT p.name"));
}

#[tokio::test]
async fn notes_bring_in_the_definitions_a_question_relies_on() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("shop.sqlite");
    let shop = dblit_test_support::generate(dblit_test_support::SHOP_SEED);
    dblit_test_support::write_sqlite(&shop, &path)
        .await
        .unwrap();
    let db = Database::open_file(&path).await.unwrap();
    let mut schema = schema::introspect(&db).await.unwrap();
    schema::infer_relations(&mut schema);
    let notes_file =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../evals/shop-notes.toml");
    let mut facts = Facts::default();
    let notes = crate::eval::load_notes(&notes_file).unwrap();
    facts.set_notes(notes.into_iter().map(|n| (n.table_id, n.column, n.text)));
    let matched = |q: &str| -> Vec<(String, Option<String>)> {
        select::notes_matching(&schema, &facts, q)
            .into_iter()
            .map(|h| (schema.tables[h.table].name.clone(), h.column))
            .collect()
    };

    assert_eq!(
        matched("Quanti ordini sono stati annullati?"),
        [("ordini".to_owned(), Some("stato".to_owned()))]
    );
    assert_eq!(
        matched("Fatturato per categoria"),
        [("righe_ordine".to_owned(), Some("prezzo".to_owned()))]
    );
    // Words that are names in the schema, or their translations, match no note.
    assert_eq!(matched("Quanti ordini ci sono per ogni canale?"), []);
    // Nor do words about time or calculation that notes happen to use.
    assert_eq!(matched("Quanti ordini ci sono per ogni anno?"), []);
    assert_eq!(matched("Qual è il prezzo medio dei prodotti?"), []);
}

async fn ask_continuing(model: &Scripted, fx: &Fixture, question: &str, settings: &Settings) {
    ask(
        model,
        &fx.db,
        &fx.schema,
        &Facts::default(),
        question,
        settings,
        &|_| {},
        &CancellationToken::new(),
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn a_question_naming_no_table_continues_the_previous_one() {
    let fx = fixture().await;
    let mut settings = settings();
    settings.previous = Some(Previous {
        question: "How many orders did Ada place?".into(),
        sql: "SELECT COUNT(*) FROM orders WHERE customer_id = 1".into(),
    });
    let model = Scripted::new(&[query(
        "",
        "SELECT COUNT(*) FROM orders WHERE customer_id = 2",
    )]);

    ask_continuing(&model, &fx, "And Bruno?", &settings).await;

    let sent = &model.requests()[0].messages;
    let last = sent.len() - 1;
    assert_eq!(sent[last - 2].content, "How many orders did Ada place?");
    assert!(
        sent[last - 1].content.contains("WHERE customer_id = 1"),
        "{sent:?}"
    );
    assert!(
        sent[0].content.contains("orders"),
        "the previous query's table is sent"
    );
}

#[tokio::test]
async fn a_question_naming_its_tables_starts_afresh() {
    let fx = fixture().await;
    let mut settings = settings();
    settings.previous = Some(Previous {
        question: "How many orders did Ada place?".into(),
        sql: "SELECT COUNT(*) FROM orders WHERE customer_id = 1".into(),
    });
    let model = Scripted::new(&[query("", "SELECT COUNT(*) FROM customers")]);

    ask_continuing(&model, &fx, "How many customers are there?", &settings).await;

    let sent = &model.requests()[0].messages;
    assert!(
        sent.iter()
            .all(|m| m.content != "How many orders did Ada place?"),
        "{sent:?}"
    );
}

#[tokio::test]
async fn a_question_naming_no_table_is_about_the_table_in_view() {
    let fx = fixture().await;
    let mut settings = settings();
    settings.viewed = vec!["order_lines".into()];
    let model = Scripted::new(&[query("", "SELECT COUNT(*) FROM order_lines")]);
    let steps = Mutex::new(Vec::new());

    ask(
        &model,
        &fx.db,
        &fx.schema,
        &Facts::default(),
        "How many are there?",
        &settings,
        &|step| steps.lock().unwrap().push(step),
        &CancellationToken::new(),
    )
    .await
    .unwrap();

    let tables = steps
        .into_inner()
        .unwrap()
        .into_iter()
        .find_map(|s| match s {
            Step::Tables { tables, .. } => Some(tables),
            _ => None,
        });
    assert_eq!(
        tables.as_deref().map(|t| t[0].as_str()),
        Some("order_lines")
    );
}

#[test]
fn refusals_lose_their_values_but_keep_schema_names() {
    let names: HashSet<String> = ["orders", "status"]
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
    assert_eq!(
        redact_quoted(
            r#"invalid input syntax for type integer: "Mario" in column "status" of "orders""#,
            &names
        ),
        r#"invalid input syntax for type integer: "<value>" in column "status" of "orders""#
    );
    assert_eq!(
        redact_quoted(
            "Could not convert string 'ada@example.com' to INT32",
            &names
        ),
        "Could not convert string '<value>' to INT32"
    );
    assert_eq!(
        redact_quoted("no such column: total", &names),
        "no such column: total"
    );
    assert_eq!(
        redact_quoted("unclosed 'secret", &names),
        "unclosed '<value>"
    );
}
