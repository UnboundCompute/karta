//! Names of tables and columns. They come from the program, so they are never trusted in SQL.

/// A name inside SQL. Works for SQLite and Postgres.
pub fn quote(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

/// A name with the schema it may have in Postgres, such as `sales.orders`.
pub fn quote_path(name: &str) -> String {
    let parts: Vec<String> = name.split('.').map(quote).collect();
    parts.join(".")
}

/// Would SQLite take both for the same name?
pub fn same(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

/// Is this the name of a table of Karta or of SQLite itself?
pub fn is_taken(table: &str) -> bool {
    let lower = table.to_ascii_lowercase();
    lower.starts_with("karta_") || lower.starts_with("sqlite_")
}
