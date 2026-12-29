use ow_db::Database;
use rusqlite::Connection;

// Explicitly convert only disposable test data, as restore staging does.
pub fn migrate_fixture(path: &std::path::Path) -> ow_db::DbResult<Database> {
    let mut conn = Connection::open(path)?;
    conn.busy_timeout(std::time::Duration::from_secs(30))?;
    ow_db::migrations::run_migrations(&mut conn)?;
    drop(conn);
    Database::open(path)
}
