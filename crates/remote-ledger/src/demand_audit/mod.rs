//! Bounded aggregate-only census of an authorized legacy SQLite backup.
use super::{LedgerError, offline, storage};
use rusqlite::{Connection, limits::Limit, params, types::ValueRef};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    path::Path,
    time::{Duration, Instant},
};
use time::{Date, OffsetDateTime, UtcOffset, format_description::well_known::Rfc3339};

mod classifier;
#[cfg(target_os = "linux")]
pub mod runner;

const IMAGE_BYTES: u64 = 512 * 1024 * 1024;
const ROWS: u32 = 100_000;
const PAGE: u32 = 128;
const MAX_COMMAND_BYTES: i32 = 64 * 1024;
const REPORT_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_VM_STEPS: u32 = 8_000_000;
const MIN_COMBINATION_COUNT: u32 = 5;
const MAX_COMBINATIONS: usize = 25;

const READ_PAGE: &str = "
    SELECT rowid, created_at, state,
        CASE WHEN substr(CAST(command AS BLOB),1,11)=x'6465706c6f796d656e743a' THEN 'marker'
             WHEN typeof(command)!='text' THEN 'invalid'
             WHEN length(CAST(command AS BLOB))>?1 THEN 'limit'
             ELSE 'command' END,
        CASE WHEN typeof(command)='text' AND length(CAST(command AS BLOB))<=?1
                  AND substr(CAST(command AS BLOB),1,11)!=x'6465706c6f796d656e743a'
             THEN CAST(command AS BLOB) END
    FROM main.requests WHERE rowid>=?2 ORDER BY rowid LIMIT ?3";

#[derive(Default)]
struct Counts {
    scanned: u32,
    unattributed_dates: u32,
    in_window: u32,
    marker: u32,
    syntax: BTreeMap<&'static str, u32>,
    parser: BTreeMap<&'static str, u32>,
    steps: BTreeMap<&'static str, u32>,
    reducibility: BTreeMap<&'static str, u32>,
    features: BTreeMap<&'static str, u32>,
    feature_by_sequence: BTreeMap<(&'static str, &'static str), u32>,
    state_by_sequence: BTreeMap<(&'static str, &'static str), u32>,
    combinations: BTreeMap<Vec<&'static str>, u32>,
}

fn state_label(raw: ValueRef<'_>) -> &'static str {
    match raw {
        ValueRef::Text(b"succeeded") => "succeeded",
        ValueRef::Text(b"failed") => "failed",
        ValueRef::Text(b"timed_out") => "timed_out",
        ValueRef::Text(b"cancelled") => "cancelled",
        ValueRef::Text(b"expired" | b"expired_before_dispatch") => "expired",
        ValueRef::Text(b"dispatched") => "dispatched",
        ValueRef::Text(b"uncertain") => "uncertain",
        ValueRef::Text(b"reserved") => "reserved",
        ValueRef::Text(b"dispatching") => "dispatching",
        ValueRef::Text(b"rejected") => "rejected",
        _ => "unknown",
    }
}

impl Counts {
    fn add(&mut self, shape: classifier::Shape, state: &'static str) {
        *self.syntax.entry(shape.sequence).or_default() += 1;
        *self.parser.entry(shape.outcome).or_default() += 1;
        *self.steps.entry(shape.steps).or_default() += 1;
        *self.reducibility.entry(shape.candidate).or_default() += 1;
        *self
            .state_by_sequence
            .entry((shape.sequence, state))
            .or_default() += 1;
        for flag in shape.features {
            *self.features.entry(flag).or_default() += 1;
            *self
                .feature_by_sequence
                .entry((shape.sequence, flag))
                .or_default() += 1;
        }
        if !shape.families.is_empty() {
            *self.combinations.entry(shape.families).or_default() += 1;
        }
    }

    fn output(self, start: Date, end: Date) -> Value {
        let total_combination_requests: u32 = self.combinations.values().sum();
        let mut common: Vec<_> = self
            .combinations
            .into_iter()
            .filter(|(_, count)| *count >= MIN_COMBINATION_COUNT)
            .collect();
        common.sort_unstable_by(|(a, x), (b, y)| y.cmp(x).then_with(|| a.cmp(b)));
        common.truncate(MAX_COMBINATIONS);
        let shown: u32 = common.iter().map(|(_, count)| count).sum();
        let entries = |map: BTreeMap<(&str, &str), u32>| {
            map.into_iter()
                .map(|((a, b), n)| json!([a, b, n]))
                .collect::<Vec<_>>()
        };
        json!({
            "schema": 1,
            "classifier": "gway-shell-demand-v2",
            "dialect": "posix-sh-approximated-by-bash",
            "start_utc": start.to_string(),
            "end_utc_exclusive": end.to_string(),
            "counts": {
                "scanned": self.scanned,
                "unattributed_created_at": self.unattributed_dates,
                "in_window": self.in_window,
                "legacy_shell_candidates": self.in_window - self.marker,
                "ambiguous_deployment_prefix": self.marker,
            },
            "parser": self.parser,
            "steps": self.steps,
            "sequence": self.syntax,
            "reducibility": self.reducibility,
            "overlapping_features": self.features,
            "sequence_by_feature": entries(self.feature_by_sequence),
            "sequence_by_ledger_state": entries(self.state_by_sequence),
            "family_combinations": common,
            "omitted_combination_requests": total_combination_requests - shown,
            "combination_min_requests": MIN_COMBINATION_COUNT,
        })
    }
}

fn scan(
    db: &Connection,
    start: Date,
    end: Date,
    expires: Instant,
    max_rows: u32,
    page: u32,
    check_scope: &impl Fn() -> Result<(), LedgerError>,
) -> Result<Counts, LedgerError> {
    let mut next = Some(i64::MIN);
    let mut counts = Counts::default();
    let mut parser = classifier::parser();
    let mut query = db.prepare(READ_PAGE).map_err(storage)?;
    while let Some(from) = next.take() {
        check_scope()?;
        let bound = page.min(max_rows - counts.scanned + 1);
        let mut rows = query
            .query(params![MAX_COMMAND_BYTES, from, bound])
            .map_err(storage)?;
        while let Some(row) = rows.next().map_err(storage)? {
            if Instant::now() >= expires || counts.scanned == max_rows {
                return Err(LedgerError::Capacity);
            }
            next = row.get::<_, i64>(0).map_err(storage)?.checked_add(1);
            counts.scanned += 1;
            let created = row
                .get_ref(1)
                .map_err(storage)?
                .as_str()
                .ok()
                .and_then(|date| OffsetDateTime::parse(date, &Rfc3339).ok())
                .and_then(|date| date.checked_to_offset(UtcOffset::UTC))
                .map(|date| date.date());
            let Some(created) = created else {
                counts.unattributed_dates += 1;
                continue;
            };
            if !(start..end).contains(&created) {
                continue;
            }
            counts.in_window += 1;
            let shape = match row.get_ref(3).map_err(storage)?.as_str().map_err(storage)? {
                "marker" => {
                    counts.marker += 1;
                    continue;
                }
                "limit" => classifier::Shape::unavailable("command_limit"),
                "invalid" => classifier::Shape::unavailable("invalid_encoding"),
                "command" => classifier::analyze(
                    &mut parser,
                    row.get_ref(4)
                        .map_err(storage)?
                        .as_blob()
                        .map_err(storage)?,
                    expires,
                ),
                _ => return Err(LedgerError::InvalidSchema),
            };
            counts.add(shape, state_label(row.get_ref(2).map_err(storage)?));
        }
    }
    if Instant::now() >= expires {
        return Err(LedgerError::Capacity);
    }
    Ok(counts)
}

fn check_projection(db: &Connection) -> Result<(), LedgerError> {
    let valid: bool = db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_list
            WHERE schema='main' AND name='requests' AND type='table' AND wr=0)
          AND NOT EXISTS(SELECT 1 FROM pragma_table_xinfo('requests', 'main')
            WHERE lower(name) IN ('rowid','_rowid_','oid'))
          AND 3=(SELECT count(*) FROM pragma_table_xinfo('requests', 'main')
            WHERE name IN ('created_at','command','state') AND type='TEXT' AND hidden=0)",
            [],
            |row| row.get(0),
        )
        .map_err(storage)?;
    if !valid {
        return Err(LedgerError::InvalidSchema);
    }
    Ok(())
}

/// Audit an operator-prepared, standalone legacy snapshot. The caller must
/// keep it in offline custody throughout the call. The result contains only
/// fixed labels and counters, with dates describing the requested UTC window.
pub fn legacy_snapshot_report(path: &Path, start: Date, end: Date) -> Result<Value, LedgerError> {
    legacy_snapshot_report_scoped(path, start, end, &|| Ok(()))
}

fn legacy_snapshot_report_scoped(
    path: &Path,
    start: Date,
    end: Date,
    check_scope: &impl Fn() -> Result<(), LedgerError>,
) -> Result<Value, LedgerError> {
    if !(1..=62).contains(&(end - start).whole_days()) {
        return Err(LedgerError::InvalidDeadline);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let parent = path.parent().ok_or(LedgerError::Storage)?;
        let metadata = std::fs::symlink_metadata(parent).map_err(storage)?;
        if !metadata.is_dir() || metadata.mode() & 0o077 != 0 {
            return Err(LedgerError::Storage);
        }
    }
    let expires = Instant::now() + REPORT_TIMEOUT;
    let (mut db, size) = offline::open_image(path, IMAGE_BYTES)?;
    db.busy_timeout(Duration::from_millis(50))
        .map_err(storage)?;
    db.set_limit(Limit::SQLITE_LIMIT_LENGTH, 128 * 1024)
        .map_err(storage)?;
    let mut remaining = MAX_VM_STEPS;
    db.progress_handler(
        1_000,
        Some(move || {
            remaining = remaining.saturating_sub(1_000);
            remaining == 0 || Instant::now() >= expires
        }),
    )
    .map_err(storage)?;
    let tx = db.transaction().map_err(storage)?;
    offline::check_size(&tx, size)?;
    check_projection(&tx)?;
    let counts = scan(&tx, start, end, expires, ROWS, PAGE, check_scope)?;
    tx.rollback().map_err(storage)?;
    Ok(counts.output(start, end))
}

#[cfg(test)]
mod tests;
