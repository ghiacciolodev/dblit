//! Whether the connected user could write. dblit never writes, but an account that can is one
//! bug away from damage; the app warns and suggests a read-only user.

use serde::Serialize;
use sqlx::Row;
use sqlx::mysql::MySqlPool;
use sqlx::postgres::PgPool;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
pub struct WriteAccess {
    pub can_write: bool,
    /// What the user may do beyond reading, in a few words each.
    pub reasons: Vec<String>,
}

pub(super) async fn postgres(pool: &PgPool) -> Result<WriteAccess, sqlx::Error> {
    let row = sqlx::query(
        "SELECT
             (SELECT rolsuper FROM pg_roles WHERE rolname = current_user),
             EXISTS (
                 SELECT 1 FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
                 WHERE c.relkind IN ('r', 'p')
                   AND n.nspname NOT IN ('pg_catalog', 'information_schema')
                   AND n.nspname NOT LIKE 'pg\\_%'
                   AND has_table_privilege(c.oid, 'INSERT, UPDATE, DELETE, TRUNCATE')
             ),
             EXISTS (
                 SELECT 1 FROM pg_namespace n
                 WHERE n.nspname NOT IN ('pg_catalog', 'information_schema')
                   AND n.nspname NOT LIKE 'pg\\_%'
                   AND has_schema_privilege(n.oid, 'CREATE')
             ),
             has_database_privilege(current_database(), 'CREATE')",
    )
    .fetch_one(pool)
    .await?;

    let mut reasons = Vec::new();
    if row.try_get::<Option<bool>, _>(0)?.unwrap_or(false) {
        reasons.push("superuser".to_owned());
    }
    if row.try_get::<bool, _>(1)? {
        reasons.push("can change table data".to_owned());
    }
    if row.try_get::<bool, _>(2)? {
        reasons.push("can create objects in a schema".to_owned());
    }
    if row.try_get::<bool, _>(3)? {
        reasons.push("can create schemas".to_owned());
    }
    Ok(WriteAccess {
        can_write: !reasons.is_empty(),
        reasons,
    })
}

pub(super) async fn mysql(pool: &MySqlPool) -> Result<WriteAccess, sqlx::Error> {
    let rows = sqlx::query("SHOW GRANTS").fetch_all(pool).await?;
    let grants: Vec<String> = rows
        .iter()
        .filter_map(|row| row.try_get::<String, _>(0).ok())
        .collect();
    Ok(mysql_from_grants(&grants))
}

/// Privileges that change data, structure or the server. Everything else (SELECT, SHOW VIEW,
/// USAGE ...) only reads.
const MYSQL_WRITE_PRIVILEGES: &[&str] = &[
    "ALL",
    "ALL PRIVILEGES",
    "INSERT",
    "UPDATE",
    "DELETE",
    "CREATE",
    "DROP",
    "ALTER",
    "INDEX",
    "CREATE VIEW",
    "CREATE ROUTINE",
    "ALTER ROUTINE",
    "EXECUTE",
    "TRIGGER",
    "EVENT",
    "FILE",
    "SUPER",
    "CREATE TEMPORARY TABLES",
    "LOCK TABLES",
    "REFERENCES",
];

fn mysql_from_grants(grants: &[String]) -> WriteAccess {
    let mut reasons: Vec<String> = Vec::new();
    for grant in grants {
        // "GRANT SELECT, INSERT ON `shop`.* TO ..." -> ["SELECT", "INSERT"]. Role grants
        // ("GRANT `role` TO ...") have no ON clause and are skipped: roles are not active
        // unless set as default, and their own grants show up once they are.
        let upper = grant.to_uppercase();
        let Some(list) = upper
            .strip_prefix("GRANT ")
            .and_then(|rest| rest.split_once(" ON ").map(|(privileges, _)| privileges))
        else {
            continue;
        };
        for privilege in list.split(',').map(str::trim) {
            if MYSQL_WRITE_PRIVILEGES.contains(&privilege)
                && !reasons.iter().any(|r| r == privilege)
            {
                reasons.push(privilege.to_owned());
            }
        }
    }
    WriteAccess {
        can_write: !reasons.is_empty(),
        reasons,
    }
}

#[cfg(test)]
mod tests {
    use super::mysql_from_grants;

    fn grants(lines: &[&str]) -> Vec<String> {
        lines.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn read_only_grants_cannot_write() {
        let access = mysql_from_grants(&grants(&[
            "GRANT USAGE ON *.* TO `dblit_ro`@`%`",
            "GRANT SELECT, SHOW VIEW ON `shop`.* TO `dblit_ro`@`%`",
        ]));
        assert!(!access.can_write);
    }

    #[test]
    fn write_grants_are_listed_once() {
        let access = mysql_from_grants(&grants(&[
            "GRANT SELECT, INSERT, UPDATE ON `shop`.* TO `dblit_rw`@`%`",
            "GRANT INSERT ON `other`.* TO `dblit_rw`@`%`",
        ]));
        assert!(access.can_write);
        assert_eq!(access.reasons, ["INSERT", "UPDATE"]);
    }

    #[test]
    fn all_privileges_and_roles() {
        assert!(
            mysql_from_grants(&grants(&["GRANT ALL PRIVILEGES ON *.* TO `root`@`%`"])).can_write
        );
        assert!(!mysql_from_grants(&grants(&["GRANT `reporting`@`%` TO `u`@`%`"])).can_write);
    }
}
