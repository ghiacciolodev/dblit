//! Importing a file into a DuckDB database the app then opens read-only, like any other.
//!
//! CSV, TSV and Parquet are read by DuckDB itself; Excel (xlsx, xls, ods) by calamine, because
//! DuckDB's excel extension would be downloaded at run time. Reading needs a DuckDB connection
//! that may open files, so it is a separate one, writable only to the new database and closed when
//! the import ends; the app's own connections keep `enable_external_access = false`.
//!
//! Everything here blocks: callers run it on a blocking thread.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use calamine::{Data, Reader};
use serde::{Deserialize, Serialize};

use crate::exec::Cell;

/// Rows shown in the preview.
const PREVIEW_ROWS: usize = 20;
/// Rows DuckDB reads to guess the columns' types.
const SAMPLE_ROWS: u32 = 20_000;
/// Excel days start on 1899-12-30; Unix time on 1970-01-01, 25 569 days later.
const EXCEL_UNIX_DAYS: f64 = 25_569.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "lowercase")]
pub enum FileKind {
    Csv,
    Parquet,
    Excel,
}

/// What the user can change before importing; `None` lets dblit guess.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
pub struct ImportOptions {
    /// One character, for CSV and TSV.
    pub delimiter: Option<String>,
    /// Whether the first row holds the column names (CSV and Excel).
    pub header: Option<bool>,
    /// The sheet of a workbook; the first one by default.
    pub sheet: Option<String>,
    /// The table to create; from the file name by default.
    pub table: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
pub struct PreviewColumn {
    pub name: String,
    /// The type the column will have, as DuckDB names it.
    pub data_type: String,
}

/// The first rows of a file as they would be imported, with what was guessed about it.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
pub struct ImportPreview {
    pub kind: FileKind,
    pub delimiter: Option<String>,
    pub header: bool,
    pub sheets: Vec<String>,
    pub sheet: Option<String>,
    pub table: String,
    pub columns: Vec<PreviewColumn>,
    pub rows: Vec<Vec<Cell>>,
}

#[derive(Debug, thiserror::Error)]
pub enum ImportError {
    #[error("{0} files cannot be imported; CSV, TSV, Parquet, xlsx, xls and ods can")]
    Unsupported(String),
    #[error("the delimiter must be a single character")]
    BadDelimiter,
    #[error("the workbook has no sheet named {0}")]
    NoSheet(String),
    #[error("the file has no rows to import")]
    Empty,
    #[error("the file could not be read: {0}")]
    Read(String),
    #[error("the database could not be written: {0}")]
    Write(String),
}

impl From<duckdb::Error> for ImportError {
    fn from(error: duckdb::Error) -> Self {
        Self::Read(error.to_string())
    }
}

/// The kind of file, from its extension: unlike a database, a CSV has no magic bytes.
///
/// # Errors
///
/// Fails for any other extension.
pub fn kind_of(path: &Path) -> Result<FileKind, ImportError> {
    let extension = path
        .extension()
        .map_or_default(|e| e.to_string_lossy().to_lowercase());
    match extension.as_str() {
        "csv" | "tsv" | "txt" => Ok(FileKind::Csv),
        "parquet" => Ok(FileKind::Parquet),
        "xlsx" | "xlsm" | "xlsb" | "xls" | "ods" => Ok(FileKind::Excel),
        other => Err(ImportError::Unsupported(if other.is_empty() {
            "these".into()
        } else {
            format!(".{other}")
        })),
    }
}

/// A table name from the file name: letters, digits and underscores, starting with a letter.
#[must_use]
pub fn table_name_for(path: &Path) -> String {
    let stem = path
        .file_stem()
        .map_or_default(|s| s.to_string_lossy().to_lowercase());
    let name: String = stem
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    let name = name.trim_matches('_');
    if name.is_empty() {
        "imported".into()
    } else if name.starts_with(|c: char| c.is_ascii_digit()) {
        format!("t_{name}")
    } else {
        name.to_owned()
    }
}

/// Reads the first rows of `path` with `options`, guessing what they leave open.
///
/// # Errors
///
/// Fails when the file cannot be read or the options do not fit it.
pub fn preview(path: &Path, options: &ImportOptions) -> Result<ImportPreview, ImportError> {
    let kind = kind_of(path)?;
    let table = options
        .table
        .clone()
        .filter(|t| !t.trim().is_empty())
        .unwrap_or_else(|| table_name_for(path));
    match kind {
        FileKind::Csv | FileKind::Parquet => {
            let conn = reader()?;
            let (source, delimiter, header) = duckdb_source(&conn, path, kind, options)?;
            let columns = describe(&conn, &source)?;
            let rows = first_rows(&conn, &source, columns.len())?;
            Ok(ImportPreview {
                kind,
                delimiter,
                header,
                sheets: Vec::new(),
                sheet: None,
                table,
                columns,
                rows,
            })
        }
        FileKind::Excel => {
            let sheet = Sheet::read(path, options)?;
            Ok(ImportPreview {
                kind,
                delimiter: None,
                header: sheet.header,
                sheets: sheet.names.clone(),
                sheet: Some(sheet.name.clone()),
                table,
                columns: sheet.columns(),
                rows: sheet
                    .rows
                    .iter()
                    .take(PREVIEW_ROWS)
                    .map(|r| sheet.cells(r))
                    .collect(),
            })
        }
    }
}

/// What an import made.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
pub struct Imported {
    pub path: String,
    pub table: String,
    /// Typed as a JavaScript number: far below 2^53 rows.
    #[cfg_attr(feature = "specta", specta(type = f64))]
    pub rows: u64,
}

/// Imports `path` into a new DuckDB file in `folder`, named after the table; an existing file of
/// that name is kept, and the new one gets a number.
///
/// # Errors
///
/// Fails when the file cannot be read or the database cannot be written. A failed import leaves
/// no database behind.
pub fn import(
    path: &Path,
    options: &ImportOptions,
    folder: &Path,
) -> Result<Imported, ImportError> {
    let kind = kind_of(path)?;
    let table = sanitize_table(
        options
            .table
            .as_deref()
            .filter(|t| !t.trim().is_empty())
            .unwrap_or(&table_name_for(path)),
    );
    std::fs::create_dir_all(folder).map_err(|e| ImportError::Write(e.to_string()))?;
    let target = free_path(folder, &table);
    let result = write_table(path, kind, options, &target, &table);
    if result.is_err() {
        let _ = std::fs::remove_file(&target);
    }
    let rows = result?;
    Ok(Imported {
        path: target.display().to_string(),
        table,
        rows,
    })
}

fn write_table(
    path: &Path,
    kind: FileKind,
    options: &ImportOptions,
    target: &Path,
    table: &str,
) -> Result<u64, ImportError> {
    let config = duckdb::Config::default()
        .enable_autoload_extension(false)
        .map_err(|e| ImportError::Write(e.to_string()))?;
    let conn = duckdb::Connection::open_with_flags(target, config)
        .map_err(|e| ImportError::Write(e.to_string()))?;
    let quoted = quote_ident(table);
    match kind {
        FileKind::Csv | FileKind::Parquet => {
            let (source, _, _) = duckdb_source(&conn, path, kind, options)?;
            conn.execute_batch(&format!("CREATE TABLE {quoted} AS SELECT * FROM {source}"))?;
        }
        FileKind::Excel => {
            let sheet = Sheet::read(path, options)?;
            let columns: Vec<String> = sheet
                .columns()
                .iter()
                .map(|c| format!("{} {}", quote_ident(&c.name), c.data_type))
                .collect();
            conn.execute_batch(&format!("CREATE TABLE {quoted} ({})", columns.join(", ")))?;
            let mut appender = conn.appender(table)?;
            for row in &sheet.rows {
                let values: Vec<duckdb::types::Value> = (0..sheet.names_of_columns.len())
                    .map(|i| Sheet::value(row.get(i), sheet.types[i]))
                    .collect();
                appender.append_row(duckdb::appender_params_from_iter(values))?;
            }
            appender.flush()?;
        }
    }
    let rows: i64 = conn.query_row(&format!("SELECT COUNT(*) FROM {quoted}"), [], |r| r.get(0))?;
    if rows == 0 {
        return Err(ImportError::Empty);
    }
    Ok(u64::try_from(rows).unwrap_or(0))
}

/// A DuckDB connection that reads files: in memory, no extensions loaded on demand.
fn reader() -> Result<duckdb::Connection, ImportError> {
    let config = duckdb::Config::default()
        .enable_autoload_extension(false)
        .map_err(|e| ImportError::Read(e.to_string()))?;
    Ok(duckdb::Connection::open_in_memory_with_flags(config)?)
}

/// The `read_csv(...)` or `read_parquet(...)` call for the file, with the delimiter and header
/// it uses; guessed by DuckDB's sniffer when the options leave them open.
fn duckdb_source(
    conn: &duckdb::Connection,
    path: &Path,
    kind: FileKind,
    options: &ImportOptions,
) -> Result<(String, Option<String>, bool), ImportError> {
    let file = literal(&path.display().to_string());
    if kind == FileKind::Parquet {
        return Ok((format!("read_parquet({file})"), None, true));
    }
    let (sniffed_delimiter, sniffed_header): (String, bool) = conn.query_row(
        &format!("SELECT Delimiter, HasHeader FROM sniff_csv({file}, sample_size = {SAMPLE_ROWS})"),
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let delimiter = match options.delimiter.as_deref() {
        Some(d) if d.chars().count() == 1 => d.to_owned(),
        Some("\\t") => "\t".to_owned(),
        Some(_) => return Err(ImportError::BadDelimiter),
        None => sniffed_delimiter,
    };
    let header = options.header.unwrap_or(sniffed_header);
    let source = format!(
        "read_csv({file}, delim = {}, header = {header}, sample_size = {SAMPLE_ROWS})",
        literal(&delimiter)
    );
    Ok((source, Some(delimiter), header))
}

fn describe(conn: &duckdb::Connection, source: &str) -> Result<Vec<PreviewColumn>, ImportError> {
    let mut statement = conn.prepare(&format!("DESCRIBE SELECT * FROM {source}"))?;
    let columns = statement
        .query_map([], |r| {
            Ok(PreviewColumn {
                name: r.get(0)?,
                data_type: r.get(1)?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(columns)
}

/// The first rows as text: the preview shows values, the types are in the column list.
fn first_rows(
    conn: &duckdb::Connection,
    source: &str,
    width: usize,
) -> Result<Vec<Vec<Cell>>, ImportError> {
    let mut statement = conn.prepare(&format!(
        "SELECT COLUMNS(*)::VARCHAR FROM {source} LIMIT {PREVIEW_ROWS}"
    ))?;
    let rows = statement
        .query_map([], |r| {
            (0..width)
                .map(|i| {
                    Ok(r.get::<_, Option<String>>(i)?
                        .map_or(Cell::Null, Cell::Text))
                })
                .collect::<Result<Vec<_>, _>>()
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

/// The type an Excel column gets: the narrowest that holds every value in it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ExcelType {
    Empty,
    Boolean,
    Integer,
    Double,
    Timestamp,
    Text,
}

impl ExcelType {
    fn of(cell: &Data) -> Self {
        match cell {
            Data::Empty | Data::Error(_) => Self::Empty,
            Data::Bool(_) => Self::Boolean,
            Data::Int(_) => Self::Integer,
            Data::Float(f) if f.fract() == 0.0 && f.abs() < 9.0e15 => Self::Integer,
            Data::Float(_) => Self::Double,
            Data::DateTime(d) if !d.is_duration() => Self::Timestamp,
            _ => Self::Text,
        }
    }

    fn merge(self, other: Self) -> Self {
        match (self, other) {
            (a, b) if a == b => a,
            (Self::Empty, b) => b,
            (a, Self::Empty) => a,
            (Self::Integer, Self::Double) | (Self::Double, Self::Integer) => Self::Double,
            _ => Self::Text,
        }
    }

    fn sql(self) -> &'static str {
        match self {
            Self::Boolean => "BOOLEAN",
            Self::Integer => "BIGINT",
            Self::Double => "DOUBLE",
            Self::Timestamp => "TIMESTAMP",
            Self::Empty | Self::Text => "VARCHAR",
        }
    }
}

/// One sheet of a workbook, read whole: workbooks that fit in a spreadsheet fit in memory.
struct Sheet {
    names: Vec<String>,
    name: String,
    header: bool,
    names_of_columns: Vec<String>,
    types: Vec<ExcelType>,
    rows: Vec<Vec<Data>>,
}

impl Sheet {
    fn read(path: &Path, options: &ImportOptions) -> Result<Self, ImportError> {
        let mut workbook =
            calamine::open_workbook_auto(path).map_err(|e| ImportError::Read(e.to_string()))?;
        let names = workbook.sheet_names();
        let name = match &options.sheet {
            Some(wanted) if names.contains(wanted) => wanted.clone(),
            Some(wanted) => return Err(ImportError::NoSheet(wanted.clone())),
            None => names.first().cloned().ok_or(ImportError::Empty)?,
        };
        let range = workbook
            .worksheet_range(&name)
            .map_err(|e| ImportError::Read(e.to_string()))?;
        let mut rows: Vec<Vec<Data>> = range.rows().map(<[Data]>::to_vec).collect();
        rows.retain(|r| r.iter().any(|c| !matches!(c, Data::Empty)));
        let width = rows.iter().map(Vec::len).max().ok_or(ImportError::Empty)?;
        // A first row of text over data that is not all text is a header; the user can say
        // otherwise in the preview.
        let header = options.header.unwrap_or_else(|| {
            rows.first().is_some_and(|first| {
                first
                    .iter()
                    .all(|c| matches!(c, Data::String(_) | Data::Empty))
                    && rows.iter().skip(1).any(|r| {
                        r.iter()
                            .any(|c| !matches!(c, Data::String(_) | Data::Empty))
                    })
            })
        });
        let titles: Vec<String> = if header {
            let first = rows.remove(0);
            (0..width)
                .map(|i| first.get(i).map_or_default(ToString::to_string))
                .collect()
        } else {
            Vec::new()
        };
        let mut types = vec![ExcelType::Empty; width];
        for row in &rows {
            for (i, cell) in row.iter().enumerate() {
                types[i] = types[i].merge(ExcelType::of(cell));
            }
        }
        Ok(Self {
            names,
            name,
            header,
            names_of_columns: unique_names(&titles, width),
            types,
            rows,
        })
    }

    fn columns(&self) -> Vec<PreviewColumn> {
        self.names_of_columns
            .iter()
            .zip(&self.types)
            .map(|(name, t)| PreviewColumn {
                name: name.clone(),
                data_type: t.sql().into(),
            })
            .collect()
    }

    fn cells(&self, row: &[Data]) -> Vec<Cell> {
        (0..self.names_of_columns.len())
            .map(|i| match row.get(i) {
                None | Some(Data::Empty | Data::Error(_)) => Cell::Null,
                Some(cell) => Cell::Text(display(cell)),
            })
            .collect()
    }

    fn value(cell: Option<&Data>, column: ExcelType) -> duckdb::types::Value {
        use duckdb::types::{TimeUnit, Value};
        let Some(cell) = cell else {
            return Value::Null;
        };
        match (column, cell) {
            (_, Data::Empty | Data::Error(_)) => Value::Null,
            (ExcelType::Boolean, Data::Bool(b)) => Value::Boolean(*b),
            (ExcelType::Integer, Data::Int(i)) => Value::BigInt(*i),
            #[allow(clippy::cast_possible_truncation)] // whole numbers below 9e15, checked above
            (ExcelType::Integer, Data::Float(f)) => Value::BigInt(*f as i64),
            #[allow(clippy::cast_precision_loss)]
            (ExcelType::Double, Data::Int(i)) => Value::Double(*i as f64),
            (ExcelType::Double, Data::Float(f)) => Value::Double(*f),
            #[allow(clippy::cast_possible_truncation)] // microseconds since 1970 fit an i64
            (ExcelType::Timestamp, Data::DateTime(d)) => Value::Timestamp(
                TimeUnit::Microsecond,
                ((d.as_f64() - EXCEL_UNIX_DAYS) * 86_400_000_000.0).round() as i64,
            ),
            (_, other) => Value::Text(display(other)),
        }
    }
}

fn display(cell: &Data) -> String {
    match cell {
        Data::DateTime(d) if !d.is_duration() => {
            // ISO text for the preview, like DuckDB shows a timestamp.
            #[allow(clippy::cast_possible_truncation)]
            let seconds = ((d.as_f64() - EXCEL_UNIX_DAYS) * 86_400.0).round() as i64;
            iso_datetime(seconds)
        }
        other => other.to_string(),
    }
}

/// `YYYY-MM-DD HH:MM:SS` for seconds since 1970, without a date library.
fn iso_datetime(seconds: i64) -> String {
    let days = seconds.div_euclid(86_400);
    let rest = seconds.rem_euclid(86_400);
    // Civil date from days, Howard Hinnant's algorithm.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    let (h, m, s) = (rest / 3_600, rest % 3_600 / 60, rest % 60);
    if rest == 0 {
        format!("{year:04}-{month:02}-{day:02}")
    } else {
        format!("{year:04}-{month:02}-{day:02} {h:02}:{m:02}:{s:02}")
    }
}

/// Column names from the header, or `column1`, `column2`...; blanks and repeats get a number.
fn unique_names(titles: &[String], width: usize) -> Vec<String> {
    let mut seen = HashSet::new();
    (0..width)
        .map(|i| {
            let base = titles
                .get(i)
                .map(|t| t.trim().to_owned())
                .filter(|t| !t.is_empty())
                .unwrap_or_else(|| format!("column{}", i + 1));
            let mut name = base.clone();
            let mut n = 2;
            while !seen.insert(name.to_lowercase()) {
                name = format!("{base}_{n}");
                n += 1;
            }
            name
        })
        .collect()
}

fn sanitize_table(name: &str) -> String {
    table_name_for(Path::new(&format!("{}.x", name.trim())))
}

/// A path in `folder` for `table`, numbered when the plain one exists.
fn free_path(folder: &Path, table: &str) -> PathBuf {
    let plain = folder.join(format!("{table}.duckdb"));
    if !plain.exists() {
        return plain;
    }
    (2..10_000)
        .map(|n| folder.join(format!("{table}-{n}.duckdb")))
        .find(|p| !p.exists())
        .unwrap_or(plain)
}

fn literal(text: &str) -> String {
    format!("'{}'", text.replace('\'', "''"))
}

fn quote_ident(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

#[cfg(test)]
mod tests;
