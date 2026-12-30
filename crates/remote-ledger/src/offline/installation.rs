use super::{check_integrity, check_size, open_image};
use crate::{LedgerError, RequestId, storage, validate_schema};
use std::{num::NonZeroU64, path::Path};

/// Verify a stopped standalone ledger against an independently authenticated
/// installation identity, inside one read-only SQLite transaction.
///
/// The caller provides the trusted identity and holds exclusive, stable
/// maintenance custody of the path for the entire operation. An observed
/// identity, including one from a successful earlier check, does not
/// authenticate the installation. This routine does not create, repair,
/// migrate or open a writer, and grants no permission to resume admission.
pub fn verify_offline_installation_identity(
    path: &Path,
    expected: RequestId,
    source_bytes: NonZeroU64,
) -> Result<(), LedgerError> {
    let (mut db, size) = open_image(path, source_bytes.get())?;
    let tx = db.transaction().map_err(storage)?;
    check_size(&tx, size)?;
    let (identity, _, _, _) = validate_schema(&tx)?;
    if identity != expected {
        return Err(LedgerError::WrongLedger);
    }
    check_integrity(&tx)?;
    tx.rollback().map_err(storage)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Ledger;
    use std::{
        fs,
        path::PathBuf,
        sync::atomic::{AtomicU32, Ordering},
        time::{SystemTime, UNIX_EPOCH},
    };

    struct Fixture(PathBuf);

    impl Fixture {
        fn new() -> Self {
            static NEXT: AtomicU32 = AtomicU32::new(0);
            let time = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let sequence = NEXT.fetch_add(1, Ordering::Relaxed);
            let directory = std::env::temp_dir().join(format!(
                "gway-installation-{}-{time}-{sequence}",
                std::process::id()
            ));
            let mut builder = fs::DirBuilder::new();
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                builder.mode(0o700);
            }
            builder.create(&directory).unwrap();
            Self(directory)
        }

        fn ledger(&self) -> PathBuf {
            self.0.join("ledger.sqlite")
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn limit() -> NonZeroU64 {
        NonZeroU64::new(8 * 1024 * 1024).unwrap()
    }

    #[test]
    fn installation_identity_rechecks_fresh_ledger_across_reopens() {
        let fixture = Fixture::new();
        let path = fixture.ledger();
        let ledger = Ledger::create_new(&path).unwrap();
        let expected = ledger.identity;
        drop(ledger);
        let original = fs::read(&path).unwrap();
        for _ in 0..2 {
            verify_offline_installation_identity(&path, expected, limit()).unwrap();
        }
        assert_eq!(fs::read(&path).unwrap(), original);
    }

    #[test]
    fn installation_identity_rejects_substitution_without_adopting_it() {
        let fixture = Fixture::new();
        let path = fixture.ledger();
        let first = Ledger::create_new(&path).unwrap();
        let expected = first.identity;
        drop(first);
        let retained = fixture.0.join("retained.sqlite");
        fs::rename(&path, &retained).unwrap();
        drop(Ledger::create_new(&path).unwrap());
        let replacement = fs::read(&path).unwrap();
        assert_eq!(
            verify_offline_installation_identity(&path, expected, limit()),
            Err(LedgerError::WrongLedger)
        );
        assert_eq!(fs::read(&path).unwrap(), replacement);
        verify_offline_installation_identity(&retained, expected, limit()).unwrap();
    }

    #[test]
    fn installation_identity_never_recreates_missing_or_repairs_corrupt_ledger() {
        let fixture = Fixture::new();
        let path = fixture.ledger();
        let ledger = Ledger::create_new(&path).unwrap();
        let expected = ledger.identity;
        drop(ledger);
        fs::remove_file(&path).unwrap();
        assert!(verify_offline_installation_identity(&path, expected, limit()).is_err());
        assert!(!path.exists());

        let ledger = Ledger::create_new(&path).unwrap();
        let expected = ledger.identity;
        drop(ledger);
        let mut image = fs::read(&path).unwrap();
        image[0] ^= 0xff;
        fs::write(&path, &image).unwrap();
        assert!(verify_offline_installation_identity(&path, expected, limit()).is_err());
        assert_eq!(fs::read(&path).unwrap(), image);
    }
}
