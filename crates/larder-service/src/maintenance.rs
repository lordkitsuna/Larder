//! Background maintenance (D-027): retention now, the GC sweep next. The
//! server runs it periodically; tests call it directly.

use larder_db::Database;
use larder_db::DatabaseError;
use larder_db::Pruned;

/// What one maintenance run did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MaintenanceReport {
    pub libraries: u64,
    pub pruned: Pruned,
}

/// Applies every library's retention rules, one library (and transaction)
/// at a time.
pub async fn run_maintenance(database: &Database) -> Result<MaintenanceReport, DatabaseError> {
    let mut report = MaintenanceReport::default();
    for library in database.libraries_with_retention().await? {
        let pruned = database.apply_retention(library).await?;
        report.libraries += 1;
        report.pruned.trash_rows += pruned.trash_rows;
        report.pruned.history_rows += pruned.history_rows;
    }
    Ok(report)
}
