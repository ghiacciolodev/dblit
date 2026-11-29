//! Any text, in any dialect: the guard never panics, and what it accepts is a single read it
//! accepts again unchanged. A query that changed meaning when printed back would run something
//! other than what was checked.
#![no_main]

use dblit_core::dialect::Dialect;
use dblit_core::guard::{GuardContext, guard};
use libfuzzer_sys::fuzz_target;

const DIALECTS: [Dialect; 4] = [
    Dialect::Sqlite,
    Dialect::Duckdb,
    Dialect::Postgres,
    Dialect::Mysql,
];

fuzz_target!(|data: &[u8]| {
    let Some((&first, rest)) = data.split_first() else {
        return;
    };
    let Ok(sql) = std::str::from_utf8(rest) else {
        return;
    };
    let ctx = GuardContext {
        dialect: DIALECTS[usize::from(first) % DIALECTS.len()],
        max_rows: 100,
    };
    if let Ok(checked) = guard(sql, &ctx) {
        let again = guard(checked.sql(), &ctx).expect("an accepted query is accepted again");
        assert_eq!(
            again.sql(),
            checked.sql(),
            "the checked query changed when checked again"
        );
        let lower = checked.sql().to_lowercase();
        for write in [
            "insert ", "update ", "delete ", "drop ", "create ", "alter ", "attach ",
        ] {
            // A word inside a string literal is data; at the start it would be a statement.
            assert!(
                !lower.starts_with(write),
                "accepted a write: {}",
                checked.sql()
            );
        }
    }
});
