//! Synthetic transition fixture. There is no socket, dispatcher or real ledger.
use remote_protocol::RequestId;
use rusqlite::{Connection, OpenFlags, TransactionBehavior, params};
use std::{
    fs,
    path::PathBuf,
    sync::atomic::{AtomicU32, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

const OLD: &str = "11111111111111111111111111111111";
const UNCERTAIN: &str = "33333333333333333333333333333333";
const NEW: &str = "22222222222222222222222222222222";

#[derive(Clone, Copy, PartialEq, Eq)]
enum AuthenticatedPath {
    NewEnrolledRelay,
    LegacyRelay,
    DirectSocket,
    Maintenance,
}

#[derive(Debug, PartialEq, Eq)]
enum Outcome {
    Closed,
    WrongRoute,
    WrongNamespace,
    HistoricalId,
    AlreadyClaimed,
    Claimed,
}

struct Lab(PathBuf);

impl Lab {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "gway-generation-{}-{stamp}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let mut directory = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            directory.mode(0o700);
        }
        directory.create(&path).unwrap();
        let archive = Connection::open(path.join("archive.sqlite")).unwrap();
        archive
            .execute_batch(
                "CREATE TABLE receipts(id TEXT PRIMARY KEY, state TEXT);
             INSERT INTO receipts VALUES
                 ('11111111111111111111111111111111','succeeded'),
                 ('33333333333333333333333333333333','uncertain');",
            )
            .unwrap();
        let writer = Connection::open(path.join("fresh.sqlite")).unwrap();
        writer.execute_batch(
            "CREATE TABLE control(singleton INTEGER PRIMARY KEY CHECK(singleton=1),
               generation TEXT NOT NULL, active INTEGER NOT NULL, legacy_ssh_closed INTEGER NOT NULL,
               legacy_socket_closed INTEGER NOT NULL, legacy_maintenance_closed INTEGER NOT NULL,
               archive_inert INTEGER NOT NULL);
             INSERT INTO control VALUES (1,'fresh-installation',0,0,0,0,0);
             CREATE TABLE excluded(id TEXT PRIMARY KEY);
             INSERT INTO excluded VALUES ('11111111111111111111111111111111'),
                 ('33333333333333333333333333333333');
             CREATE TABLE claims(generation TEXT NOT NULL, id TEXT NOT NULL,
               PRIMARY KEY(generation,id));"
        ).unwrap();
        Self(path)
    }

    fn writer(&self) -> Connection {
        let db = Connection::open_with_flags(
            self.0.join("fresh.sqlite"),
            OpenFlags::SQLITE_OPEN_READ_WRITE,
        )
        .unwrap();
        db.busy_timeout(std::time::Duration::ZERO).unwrap();
        db
    }

    fn archive(&self) -> Vec<u8> {
        fs::read(self.0.join("archive.sqlite")).unwrap()
    }
}

impl Drop for Lab {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

// These inputs stand in for independently verified operating-system and
// transport assertions. They never come from a request's own frame.
fn seal(db: &Connection) {
    db.execute(
        "UPDATE control SET legacy_ssh_closed=1, legacy_socket_closed=1,
         legacy_maintenance_closed=1, archive_inert=1 WHERE singleton=1",
        [],
    )
    .unwrap();
}

fn activate(db: &Connection) -> bool {
    db.execute(
        "UPDATE control SET active=1 WHERE singleton=1 AND active=0
         AND legacy_ssh_closed=1 AND legacy_socket_closed=1
         AND legacy_maintenance_closed=1 AND archive_inert=1",
        [],
    )
    .unwrap()
        == 1
}

fn rollback(db: &Connection) {
    db.execute("UPDATE control SET active=2 WHERE singleton=1", [])
        .unwrap();
}

fn reserve(
    db: &mut Connection,
    verified_start: bool,
    origin: AuthenticatedPath,
    reference: &str,
) -> rusqlite::Result<Outcome> {
    if origin != AuthenticatedPath::NewEnrolledRelay {
        return Ok(Outcome::WrongRoute);
    }
    if !verified_start {
        return Ok(Outcome::Closed);
    }
    let Some((generation, raw_id)) = reference.split_once('/') else {
        return Ok(Outcome::WrongNamespace);
    };
    let Ok(id) = raw_id.parse::<RequestId>() else {
        return Ok(Outcome::WrongNamespace);
    };
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let (expected, open) = tx.query_row(
        "SELECT generation, active=1 AND legacy_ssh_closed AND legacy_socket_closed
         AND legacy_maintenance_closed AND archive_inert FROM control WHERE singleton=1",
        [],
        |row| Ok((row.get::<_, String>(0)?, row.get::<_, bool>(1)?)),
    )?;
    if generation != expected {
        return Ok(Outcome::WrongNamespace);
    }
    if !open {
        return Ok(Outcome::Closed);
    }
    let historical: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM excluded WHERE id=?1)",
        [id.to_string()],
        |row| row.get(0),
    )?;
    if historical {
        return Ok(Outcome::HistoricalId);
    }
    let inserted = tx.execute(
        "INSERT INTO claims VALUES (?1,?2) ON CONFLICT(generation,id) DO NOTHING",
        params![generation, id.to_string()],
    )?;
    tx.commit()?;
    Ok(if inserted == 1 {
        Outcome::Claimed
    } else {
        Outcome::AlreadyClaimed
    })
}

fn ref_id(id: &str) -> String {
    format!("fresh-installation/{id}")
}

#[test]
fn fresh_generation_rejects_bare_old_rewrapped_old_and_uncertain_ids() {
    let lab = Lab::new();
    let before = lab.archive();
    let mut db = lab.writer();
    seal(&db);
    assert!(activate(&db));
    let relay = AuthenticatedPath::NewEnrolledRelay;
    assert_eq!(
        reserve(&mut db, true, relay, OLD).unwrap(),
        Outcome::WrongNamespace
    );
    assert_eq!(
        reserve(&mut db, true, relay, &format!("retired/{NEW}")).unwrap(),
        Outcome::WrongNamespace
    );
    for historical in [OLD, UNCERTAIN] {
        assert_eq!(
            reserve(&mut db, true, relay, &ref_id(historical)).unwrap(),
            Outcome::HistoricalId
        );
    }
    assert_eq!(
        reserve(&mut db, true, relay, &ref_id(NEW)).unwrap(),
        Outcome::Claimed
    );
    drop(db);
    let mut restarted = lab.writer();
    assert_eq!(
        reserve(&mut restarted, false, relay, &ref_id(NEW)).unwrap(),
        Outcome::Closed
    );
    // True here represents a fresh independent recheck for this startup.
    assert_eq!(
        reserve(&mut restarted, true, relay, &ref_id(NEW)).unwrap(),
        Outcome::AlreadyClaimed
    );
    assert_eq!(lab.archive(), before);
}

#[test]
fn direct_socket_and_old_credentials_do_not_inherit_admission() {
    let lab = Lab::new();
    let mut db = lab.writer();
    seal(&db);
    assert!(activate(&db));
    for route in [
        AuthenticatedPath::LegacyRelay,
        AuthenticatedPath::DirectSocket,
        AuthenticatedPath::Maintenance,
    ] {
        assert_eq!(
            reserve(&mut db, true, route, &ref_id(NEW)).unwrap(),
            Outcome::WrongRoute
        );
    }
}

#[test]
fn missing_or_lost_fence_blocks_activation_and_reopened_writer() {
    let lab = Lab::new();
    let db = lab.writer();
    let relay = AuthenticatedPath::NewEnrolledRelay;
    assert!(!activate(&db));
    seal(&db);
    assert!(activate(&db));
    db.execute("UPDATE control SET legacy_socket_closed=0", [])
        .unwrap();
    drop(db);
    assert_eq!(
        reserve(&mut lab.writer(), true, relay, &ref_id(NEW)).unwrap(),
        Outcome::Closed
    );
}

#[test]
fn racing_rollback_denies_stale_reserve_and_preserves_both_histories() {
    let lab = Lab::new();
    let archive = lab.archive();
    let mut a = lab.writer();
    let mut b = lab.writer();
    let relay = AuthenticatedPath::NewEnrolledRelay;
    seal(&a);
    assert!(activate(&a));
    assert_eq!(
        reserve(&mut b, true, relay, &ref_id(NEW)).unwrap(),
        Outcome::Claimed
    );
    let stopping = a
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .unwrap();
    rollback(&stopping);
    let error = reserve(&mut b, true, relay, &ref_id(NEW)).unwrap_err();
    assert_eq!(
        error.sqlite_error_code(),
        Some(rusqlite::ErrorCode::DatabaseBusy)
    );
    stopping.commit().unwrap();
    assert!(!activate(&a));
    assert_eq!(
        reserve(&mut b, true, relay, &ref_id(NEW)).unwrap(),
        Outcome::Closed
    );
    let count: i64 = b
        .query_row("SELECT count(*) FROM claims", [], |r| r.get(0))
        .unwrap();
    assert_eq!(count, 1);
    assert_eq!(lab.archive(), archive);
}
