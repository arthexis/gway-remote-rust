//! Private terminal output. Lifecycle evidence retains its original meaning
//! after the output expires or cannot be stored.
use super::*;
use remote_protocol::LegacyCursor;
use remote_runtime::linux::{CapturedOutput, STREAM_LIMIT};

const RETENTION_MICROS: i64 = 300_000_000;
const MAX_RETAINED: i64 = 32;
// Lossy UTF-8 can grow up to threefold. Even the worst-case rendered stderr
// remains inside the existing legacy protocol limit.
const PAGE_BYTES: usize = 4096;

impl WriterSession {
    pub fn supports_linux_output(&self) -> bool {
        self.ledger.native_output
    }

    /// Reap one bounded batch under the existing writer lease. Unchanged
    /// polls and empty cleanup calls do not write to the ledger.
    pub fn expire_linux_output(&mut self, now: i64) -> Result<(), LedgerError> {
        if !self.supports_linux_output() {
            return Err(LedgerError::InvalidSchema);
        }
        let ids = {
            let mut select = self
                .ledger
                .db
                .prepare(
                    "SELECT request_id FROM linux_private_output WHERE expires_at<=?1
                 ORDER BY expires_at,request_id LIMIT 32",
                )
                .map_err(storage)?;
            select
                .query_map([now], |row| row.get::<_, String>(0))
                .map_err(storage)?
                .map(|id| {
                    id.map_err(storage)?
                        .parse()
                        .map_err(|_| LedgerError::InvalidSchema)
                })
                .collect::<Result<Vec<RequestId>, _>>()?
        };
        if ids.is_empty() {
            return Ok(());
        }
        let tx = self
            .ledger
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage)?;
        for id in ids {
            let mut row = lookup(&tx, id)?.ok_or(LedgerError::InvalidSchema)?;
            expire(&tx, &mut row, now)?;
        }
        tx.commit().map_err(storage)
    }

    /// Trusted receiver entry. The receiver first checks the authenticated
    /// owner and exact profile. The full immutable binding is checked again
    /// before any private bytes are read or released.
    pub fn retained_linux_result(
        &mut self,
        binding: &RequestBinding,
        cursor: LegacyCursor,
        now: i64,
    ) -> Result<Option<ResultObservation>, LedgerError> {
        if !self.supports_linux_output() {
            return Err(LedgerError::InvalidSchema);
        }
        let db = &self.ledger.db;
        let id = binding.owner().request_id();
        let Some(mut row) = lookup(db, id)? else {
            return Err(LedgerError::UnknownRequest);
        };
        require_binding(&row, binding)?;
        let LedgerState::Terminal(state) = row.state else {
            return Ok(None);
        };
        if row.worker_evidence == WorkerEvidence::TerminalExpired {
            return Ok(Some(ResultObservation::Expired { state }));
        }
        let Some(expires): Option<i64> = db
            .query_row(
                "SELECT expires_at FROM linux_private_output WHERE request_id=?1",
                [id.to_string()],
                |r| r.get(0),
            )
            .optional()
            .map_err(storage)?
        else {
            return Ok(None);
        };
        if now >= expires {
            let tx = self
                .ledger
                .db
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(storage)?;
            expire(&tx, &mut row, now)?;
            tx.commit().map_err(storage)?;
            return Ok(Some(ResultObservation::Expired { state }));
        }
        let (stdout, stderr, truncated): (Vec<u8>, Vec<u8>, bool) = db
            .query_row(
                "SELECT stdout,stderr,truncated FROM linux_private_output WHERE request_id=?1",
                [id.to_string()],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .map_err(storage)?;
        Ok(Some(ResultObservation::Terminal {
            state,
            exit_code: row.legacy_exit_code,
            output: page(&stdout, &stderr, truncated, cursor),
            started_at: None,
            finished_at: None,
        }))
    }
}

fn expire(db: &Connection, row: &mut RequestSnapshot, now: i64) -> Result<(), LedgerError> {
    if row.worker_evidence != WorkerEvidence::TerminalResult {
        return Err(LedgerError::InvalidSchema);
    }
    append_event(
        db,
        row,
        EventObservation {
            state: row.state,
            worker_evidence: WorkerEvidence::TerminalExpired,
            cancel_requested: row.cancel_requested,
            legacy_exit_code: row.legacy_exit_code,
            origin: EventOrigin::Worker,
        },
        now,
    )
}

pub(super) fn eligible(
    db: &Connection,
    output: &CapturedOutput,
    budget: Option<WriterByteBudget>,
) -> Result<bool, LedgerError> {
    if output.stdout.len() > STREAM_LIMIT || output.stderr.len() > STREAM_LIMIT {
        return Err(LedgerError::InvalidTransition);
    }
    let count: i64 = db
        .query_row("SELECT count(*) FROM linux_private_output", [], |r| {
            r.get(0)
        })
        .map_err(storage)?;
    if count >= MAX_RETAINED {
        return Ok(false);
    }
    if let Some(budget) = budget {
        // Output is optional. Do not consume the follow-up page margin due
        // to a private blob. Even so, real disk errors can race this check.
        let projected =
            offline::page_bytes(db)?.saturating_add(2 * STREAM_LIMIT as u64 + 16 * 1024);
        return Ok(projected <= budget.admission_bytes);
    }
    Ok(true)
}

pub(super) fn store_output(
    db: &Connection,
    id: RequestId,
    output: &CapturedOutput,
    now: i64,
) -> Result<(), LedgerError> {
    db.execute(
        "INSERT INTO linux_private_output(request_id,event_no,expires_at,stdout,stderr,truncated)
         SELECT request_id,event_no,MAX(updated_at,?2)+?3,?4,?5,?6 FROM request_current
         WHERE request_id=?1",
        params![
            id.to_string(),
            now,
            RETENTION_MICROS,
            &output.stdout,
            &output.stderr,
            output.truncated
        ],
    )
    .map_err(storage)?;
    Ok(())
}

fn page(stdout: &[u8], stderr: &[u8], truncated: bool, cursor: LegacyCursor) -> OutputChunk {
    let from = cursor.get() as usize;
    let total = stdout.len() + stderr.len();
    if from >= total {
        return OutputChunk::new(String::new(), String::new(), truncated, None);
    }
    let (is_stdout, remaining) = if from < stdout.len() {
        (true, &stdout[from..])
    } else {
        (false, &stderr[from - stdout.len()..])
    };
    let mut length = remaining.len().min(PAGE_BYTES);
    // Leave a partial valid UTF-8 sequence for the next page of this
    // stream. Invalid bytes are consumed with replacement.
    if length < remaining.len() {
        let mut tail = &remaining[..length];
        while let Err(error) = std::str::from_utf8(tail) {
            let valid = error.valid_up_to();
            if let Some(invalid) = error.error_len() {
                tail = &tail[valid + invalid..];
            } else {
                length -= tail.len() - valid;
                break;
            }
        }
    }
    let text = String::from_utf8_lossy(&remaining[..length]).into_owned();
    let end = from + length;
    let next = (end < total).then(|| LegacyCursor::new(end as u64).expect("bounded cursor"));
    let (stdout, stderr) = if is_stdout {
        (text, String::new())
    } else {
        (String::new(), text)
    };
    OutputChunk::new(stdout, stderr, truncated, next)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pages_resume_at_utf8_and_stream_boundaries() {
        let mut stdout = vec![b'a'; PAGE_BYTES - 1];
        stdout.extend_from_slice("é".as_bytes());
        let stderr = b"private\xff";
        let first = page(&stdout, stderr, false, LegacyCursor::new(0).unwrap());
        let second = page(&stdout, stderr, false, first.next_cursor().unwrap());
        let last = page(&stdout, stderr, false, second.next_cursor().unwrap());
        assert_eq!(first.stdout().len(), PAGE_BYTES - 1);
        assert_eq!(second.stdout(), "é");
        assert_eq!(second.stderr(), "");
        assert_eq!(last.stderr(), "private�");
        assert_eq!(last.next_cursor(), None);
        let past = page(&stdout, stderr, true, LegacyCursor::new(16_384).unwrap());
        assert!(past.stdout().is_empty() && past.stderr().is_empty());
        assert!(past.truncated());
        assert_eq!(past.next_cursor(), None);
    }
}
