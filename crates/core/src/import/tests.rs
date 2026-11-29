use std::path::Path;

use super::*;
use crate::connect::Database;
use crate::exec;
use crate::guard::{GuardContext, guard};

fn write(dir: &Path, name: &str, text: &str) -> PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, text).unwrap();
    path
}

async fn query(path: &str, sql: &str) -> Vec<Vec<Cell>> {
    let db = Database::open_file(Path::new(path)).await.unwrap();
    let guarded = guard(
        sql,
        &GuardContext {
            dialect: db.kind().dialect(),
            max_rows: 100,
        },
    )
    .unwrap();
    exec::run(
        &db,
        &guarded,
        std::time::Duration::from_secs(5),
        &tokio_util::sync::CancellationToken::new(),
    )
    .await
    .unwrap()
    .rows
}

#[test]
fn table_names_come_from_the_file_name() {
    assert_eq!(
        table_name_for(Path::new("Vendite 2024.csv")),
        "vendite_2024"
    );
    assert_eq!(table_name_for(Path::new("2024-sales.xlsx")), "t_2024_sales");
    assert_eq!(table_name_for(Path::new("___.csv")), "imported");
    assert!(kind_of(Path::new("data.json")).is_err());
}

#[test]
fn a_csv_preview_guesses_delimiter_header_and_types() {
    let dir = tempfile::tempdir().unwrap();
    let path = write(
        dir.path(),
        "orders.csv",
        "id,city,total\n1,Roma,12.5\n2,\"Milano, centro\",8\n",
    );

    let preview = preview(&path, &ImportOptions::default()).unwrap();

    assert_eq!(preview.kind, FileKind::Csv);
    assert_eq!(preview.delimiter.as_deref(), Some(","));
    assert!(preview.header);
    assert_eq!(preview.table, "orders");
    let names: Vec<&str> = preview.columns.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, ["id", "city", "total"]);
    assert_eq!(preview.columns[0].data_type, "BIGINT");
    assert_eq!(preview.columns[2].data_type, "DOUBLE");
    assert_eq!(preview.rows[1][1], Cell::Text("Milano, centro".into()));
}

#[tokio::test]
async fn a_csv_with_a_chosen_delimiter_imports_and_opens_read_only() {
    let dir = tempfile::tempdir().unwrap();
    let path = write(dir.path(), "people.txt", "name;age\nAda;36\nBruno;41\n");
    let options = ImportOptions {
        delimiter: Some(";".into()),
        table: Some("Persone!".into()),
        ..ImportOptions::default()
    };

    let imported = import(&path, &options, &dir.path().join("out")).unwrap();

    assert_eq!(imported.table, "persone");
    assert_eq!(imported.rows, 2);
    let rows = query(&imported.path, "SELECT name, age FROM persone ORDER BY age").await;
    assert_eq!(rows[1], [Cell::Text("Bruno".into()), Cell::Number(41.0)]);
    // A second import of the same name keeps the first file.
    let again = import(&path, &options, &dir.path().join("out")).unwrap();
    assert!(again.path.ends_with("persone-2.duckdb"), "{}", again.path);
}

#[tokio::test]
async fn tsv_and_parquet_import() {
    let dir = tempfile::tempdir().unwrap();
    let tsv = write(dir.path(), "cities.tsv", "name\tpeople\nRoma\t2800000\n");
    let imported = import(&tsv, &ImportOptions::default(), dir.path()).unwrap();
    assert_eq!(imported.rows, 1);

    // A Parquet file written by DuckDB from the imported table.
    let parquet = dir.path().join("cities.parquet");
    {
        let conn = duckdb::Connection::open(&imported.path).unwrap();
        conn.execute_batch(&format!(
            "COPY cities TO {} (FORMAT parquet)",
            literal(&parquet.display().to_string())
        ))
        .unwrap();
    }
    let preview = preview(&parquet, &ImportOptions::default()).unwrap();
    assert_eq!(preview.kind, FileKind::Parquet);
    assert_eq!(
        preview.rows,
        [[Cell::Text("Roma".into()), Cell::Text("2800000".into())]]
    );
}

#[tokio::test]
async fn an_excel_sheet_imports_with_types_from_its_cells() {
    use rust_xlsxwriter::{ExcelDateTime, Format, Workbook};

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("budget.xlsx");
    let mut workbook = Workbook::new();
    workbook.add_worksheet().set_name("Notes").unwrap();
    let sheet = workbook.add_worksheet().set_name("Spese").unwrap();
    let date = Format::new().set_num_format("yyyy-mm-dd");
    for (col, title) in ["voce", "importo", "pagato", "data", ""].iter().enumerate() {
        sheet
            .write_string(0, u16::try_from(col).unwrap(), *title)
            .unwrap();
    }
    sheet.write_string(1, 0, "Affitto").unwrap();
    sheet.write_number(1, 1, 950).unwrap();
    sheet.write_boolean(1, 2, true).unwrap();
    sheet
        .write_datetime_with_format(1, 3, ExcelDateTime::from_ymd(2024, 3, 15).unwrap(), &date)
        .unwrap();
    sheet.write_string(2, 0, "Luce").unwrap();
    sheet.write_number(2, 1, 61.4).unwrap();
    sheet.write_boolean(2, 2, false).unwrap();
    sheet.write_string(2, 4, "bolletta").unwrap();
    workbook.save(&path).unwrap();

    let options = ImportOptions {
        sheet: Some("Spese".into()),
        ..ImportOptions::default()
    };
    let preview = preview(&path, &options).unwrap();
    assert_eq!(preview.sheets, ["Notes", "Spese"]);
    assert!(preview.header);
    let columns: Vec<(&str, &str)> = preview
        .columns
        .iter()
        .map(|c| (c.name.as_str(), c.data_type.as_str()))
        .collect();
    assert_eq!(
        columns,
        [
            ("voce", "VARCHAR"),
            ("importo", "DOUBLE"),
            ("pagato", "BOOLEAN"),
            ("data", "TIMESTAMP"),
            ("column5", "VARCHAR"),
        ]
    );
    assert_eq!(preview.rows[0][3], Cell::Text("2024-03-15".into()));

    let imported = import(&path, &options, dir.path()).unwrap();
    assert_eq!(imported.rows, 2);
    let rows = query(
        &imported.path,
        "SELECT voce, importo, pagato, CAST(data AS DATE) FROM budget ORDER BY importo",
    )
    .await;
    assert_eq!(rows[0][1], Cell::Number(61.4));
    assert_eq!(rows[1][2], Cell::Bool(true));
    assert_eq!(rows[1][3], Cell::Text("2024-03-15".into()));

    let missing = ImportOptions {
        sheet: Some("Altro".into()),
        ..ImportOptions::default()
    };
    assert!(matches!(
        preview_err(&path, &missing),
        ImportError::NoSheet(_)
    ));
}

fn preview_err(path: &Path, options: &ImportOptions) -> ImportError {
    preview(path, options).unwrap_err()
}

#[test]
fn dates_print_as_iso_text() {
    assert_eq!(iso_datetime(0), "1970-01-01");
    assert_eq!(iso_datetime(1_710_460_800), "2024-03-15");
    assert_eq!(iso_datetime(1_710_460_800 + 3_661), "2024-03-15 01:01:01");
}
