use thiserror::Error;

use crate::{config::DatabaseVersion, db::Database, DatabaseKey};

impl Database {
    /// A read-only reason for content the KDBX writer cannot preserve.
    pub fn write_blocker(&self) -> Option<&'static str> {
        if self.write_blocker.is_some() {
            return self.write_blocker;
        }
        match self.config.version {
            DatabaseVersion::KDB4(1) => None,
            DatabaseVersion::KDB4(0) => {
                let dated = |data: &std::collections::HashMap<String, crate::db::CustomDataItem>| {
                    data.values().any(|v| v.last_modification_time.is_some())
                };
                let incompatible = |e: &crate::db::Entry| !e.quality_check || dated(&e.custom_data);
                if dated(&self.meta.custom_data)
                    || self
                        .groups
                        .values()
                        .any(|g| !g.tags.is_empty() || dated(&g.custom_data))
                    || self.entries.values().any(|e| {
                        incompatible(e)
                            || e.history
                                .as_ref()
                                .is_some_and(|h| h.get_entries().iter().any(incompatible))
                    })
                    || self
                        .custom_icons
                        .values()
                        .any(|i| i.name.is_some() || i.last_modification_time.is_some())
                {
                    Some("KDBX 4.0 contains features requiring 4.1")
                } else {
                    None
                }
            }
            _ => Some("saving requires KDBX 4.0 or 4.1"),
        }
    }

    /// Saves the database to the given destination, using the provided key for encryption.
    pub fn save(
        &self,
        destination: &mut dyn std::io::Write,
        key: DatabaseKey,
    ) -> Result<(), DatabaseSaveError> {
        use crate::format::kdbx4::dump_kdbx4;

        match self.config.version {
            DatabaseVersion::KDB(_) => Err(DatabaseSaveError::UnsupportedVersion),
            DatabaseVersion::KDB2(_) => Err(DatabaseSaveError::UnsupportedVersion),
            DatabaseVersion::KDB3(_) => Err(DatabaseSaveError::UnsupportedVersion),
            DatabaseVersion::KDB4(_) => dump_kdbx4(self, &key, destination),
        }
    }
}

/// Errors that can occur during saving of the database to a KDBX file
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum DatabaseSaveError {
    /// I/O errors that can occur while writing the database to the destination, such as file system errors
    #[error(transparent)]
    Io(#[from] std::io::Error),

    /// Errors related to XML serialization of the database
    #[error(transparent)]
    Serialization(#[from] quick_xml::SeError),

    /// Errors related to database key operations
    #[error(transparent)]
    Key(#[from] crate::key::DatabaseKeyError),

    /// Errors related to encryption operations
    #[error(transparent)]
    Cryptography(#[from] crate::crypt::CryptographyError),

    /// Errors related to random number generation
    #[error(transparent)]
    Random(#[from] getrandom::Error),

    /// Attempted to save a database with an unsupported version (e.g., KDB, KDBX2, or KDBX3)
    #[error("Unsupported database version")]
    UnsupportedVersion,
}
