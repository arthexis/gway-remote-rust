//! Bounded staging for an already authorized artifact transfer.
//! The caller owns a fresh private sink and supplies the verified identity.

use remote_auth::PrincipalId;
use remote_protocol::{NodeId, RequestId, Sha256Digest};
use sha2::{Digest, Sha256};
use std::{
    io,
    time::{Duration, Instant},
};

#[cfg(unix)]
mod private;

#[cfg(unix)]
pub use private::{
    PrivateFileSink, PrivateTransferError, PrivateTransferKey, PrivateTransferStore,
};

mod quota;

pub use quota::{QuotaError, QuotaLimit, QuotaUsage, TransferQuotas, TransferReservation};

pub const MAX_TRANSFER_BYTES: u64 = 64 * 1024 * 1024;
pub const MAX_CHUNK_BYTES: usize = 64 * 1024;
pub const MAX_TRANSFER_LIFETIME: Duration = Duration::from_secs(300);
const MAX_IO_WAIT: Duration = Duration::from_secs(5);

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TransferIdentity {
    pub principal: PrincipalId,
    pub node: NodeId,
    pub id: RequestId,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TransferError {
    InvalidBounds,
    IdentityMismatch,
    Expired,
    InvalidChunk,
    OffsetMismatch,
    Storage,
    IoDeadline,
    Cleanup,
    Incomplete,
    DigestMismatch,
}

/// The sink must bound each operation by its absolute deadline. An arbitrary
/// blocking Write cannot implement this guarantee. A failed write may have
/// consumed part of its input; discard must be idempotent.
pub trait PrivateTransferSink {
    fn write_before(&mut self, chunk: &[u8], deadline: Instant) -> io::Result<()>;
    fn flush_before(&mut self, deadline: Instant) -> io::Result<()>;
    fn discard_before(&mut self, deadline: Instant) -> io::Result<()>;
}

/// Bytes remain private until length, digest and flush are verified.
pub struct TransferStage<W: PrivateTransferSink> {
    sink: Option<W>,
    identity: TransferIdentity,
    expected_size: u64,
    expected_digest: Sha256Digest,
    expires: Instant,
    offset: u64,
    digest: Sha256,
    failed: bool,
}

impl<W: PrivateTransferSink> TransferStage<W> {
    pub fn new(
        mut sink: W,
        identity: TransferIdentity,
        expected_size: u64,
        expected_digest: Sha256Digest,
        lifetime: Duration,
    ) -> Result<Self, TransferError> {
        let expires = Instant::now().checked_add(lifetime);
        let Some(expires) = expires.filter(|_| {
            expected_size <= MAX_TRANSFER_BYTES
                && !lifetime.is_zero()
                && lifetime <= MAX_TRANSFER_LIFETIME
        }) else {
            sink.discard_before(cleanup_deadline())
                .map_err(|_| TransferError::Cleanup)?;
            return Err(TransferError::InvalidBounds);
        };
        Ok(Self {
            sink: Some(sink),
            identity,
            expected_size,
            expected_digest,
            expires,
            offset: 0,
            digest: Sha256::new(),
            failed: false,
        })
    }

    pub fn write_chunk(
        &mut self,
        identity: &TransferIdentity,
        offset: u64,
        chunk: &[u8],
    ) -> Result<u64, TransferError> {
        self.write_chunk_with_clock(identity, offset, chunk, Instant::now)
    }

    fn write_chunk_with_clock(
        &mut self,
        identity: &TransferIdentity,
        offset: u64,
        chunk: &[u8],
        mut clock: impl FnMut() -> Instant,
    ) -> Result<u64, TransferError> {
        let now = clock();
        self.check(identity, now)?;
        if offset != self.offset {
            return Err(TransferError::OffsetMismatch);
        }
        if chunk.is_empty() || chunk.len() > MAX_CHUNK_BYTES {
            return Err(TransferError::InvalidChunk);
        }
        let end = self
            .offset
            .checked_add(chunk.len() as u64)
            .filter(|end| *end <= self.expected_size)
            .ok_or(TransferError::InvalidChunk)?;
        let deadline = self.io_deadline(now);
        let mut digest = self.digest.clone();
        digest.update(chunk);
        self.confirm_io(Ok(()), clock(), deadline)?;
        let result = self
            .sink
            .as_mut()
            .ok_or(TransferError::Storage)?
            .write_before(chunk, deadline);
        self.confirm_io(result, clock(), deadline)?;
        self.digest = digest;
        self.offset = end;
        Ok(end)
    }

    /// Return the verified sink. Durable synchronization and atomic
    /// publication remain the installation's responsibility.
    pub fn finish(&mut self, identity: &TransferIdentity) -> Result<W, TransferError> {
        self.finish_with_clock(identity, Instant::now)
    }

    fn finish_with_clock(
        &mut self,
        identity: &TransferIdentity,
        mut clock: impl FnMut() -> Instant,
    ) -> Result<W, TransferError> {
        let now = clock();
        self.check(identity, now)?;
        if self.offset != self.expected_size {
            return Err(TransferError::Incomplete);
        }
        if Sha256Digest::from_bytes(self.digest.clone().finalize().into()) != self.expected_digest {
            return Err(self.invalidate(TransferError::DigestMismatch));
        }
        let deadline = self.io_deadline(now);
        let result = self
            .sink
            .as_mut()
            .ok_or(TransferError::Storage)?
            .flush_before(deadline);
        self.confirm_io(result, clock(), deadline)?;
        self.sink.take().ok_or(TransferError::Storage)
    }

    fn io_deadline(&self, now: Instant) -> Instant {
        now.checked_add(MAX_IO_WAIT)
            .map_or(self.expires, |deadline| deadline.min(self.expires))
    }

    fn confirm_io(
        &mut self,
        result: io::Result<()>,
        now: Instant,
        deadline: Instant,
    ) -> Result<(), TransferError> {
        if now >= self.expires {
            return Err(self.invalidate(TransferError::Expired));
        }
        if now >= deadline
            || result
                .as_ref()
                .is_err_and(|err| err.kind() == io::ErrorKind::TimedOut)
        {
            return Err(self.invalidate(TransferError::IoDeadline));
        }
        result.map_err(|_| self.invalidate(TransferError::Storage))
    }

    fn check(&mut self, identity: &TransferIdentity, now: Instant) -> Result<(), TransferError> {
        if identity != &self.identity {
            return Err(TransferError::IdentityMismatch);
        }
        if self.failed || self.sink.is_none() {
            return Err(TransferError::Storage);
        }
        if now >= self.expires {
            return Err(self.invalidate(TransferError::Expired));
        }
        Ok(())
    }

    fn invalidate(&mut self, error: TransferError) -> TransferError {
        self.failed = true;
        if self
            .sink
            .as_mut()
            .is_some_and(|sink| sink.discard_before(cleanup_deadline()).is_err())
        {
            return TransferError::Cleanup;
        }
        self.sink = None;
        error
    }
}

fn cleanup_deadline() -> Instant {
    let now = Instant::now();
    now.checked_add(MAX_IO_WAIT).unwrap_or(now)
}

impl<W: PrivateTransferSink> Drop for TransferStage<W> {
    fn drop(&mut self) {
        if let Some(sink) = &mut self.sink {
            let _ = sink.discard_before(cleanup_deadline());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::Cell, rc::Rc};

    struct Sink {
        bytes: Rc<Cell<usize>>,
        late: Option<Rc<Cell<Instant>>>,
        partial: bool,
    }

    impl PrivateTransferSink for Sink {
        fn write_before(&mut self, bytes: &[u8], deadline: Instant) -> io::Result<()> {
            if self.partial {
                self.bytes.set(1);
                return Err(io::ErrorKind::StorageFull.into());
            }
            self.bytes.set(self.bytes.get() + bytes.len());
            if let Some(clock) = &self.late {
                clock.set(deadline);
            }
            Ok(())
        }

        fn flush_before(&mut self, deadline: Instant) -> io::Result<()> {
            if let Some(clock) = &self.late {
                clock.set(deadline);
            }
            Ok(())
        }

        fn discard_before(&mut self, _: Instant) -> io::Result<()> {
            self.bytes.set(0);
            Ok(())
        }
    }

    fn identity() -> TransferIdentity {
        TransferIdentity {
            principal: "01".repeat(12).parse().unwrap(),
            node: "gway-880032".parse().unwrap(),
            id: RequestId::from_bytes([2; 16]),
        }
    }

    fn digest(bytes: &[u8]) -> Sha256Digest {
        Sha256Digest::from_bytes(Sha256::digest(bytes).into())
    }

    fn sink() -> Sink {
        Sink {
            bytes: Rc::new(Cell::new(0)),
            late: None,
            partial: false,
        }
    }

    #[test]
    fn verifies_sequential_offsets_identity_and_digest() {
        let id = identity();
        let mut other = id.clone();
        other.principal = "03".repeat(12).parse().unwrap();
        let mut stage = TransferStage::new(
            sink(),
            id.clone(),
            6,
            digest(b"abcdef"),
            MAX_TRANSFER_LIFETIME,
        )
        .unwrap();
        assert_eq!(
            stage.write_chunk(&other, 0, b"abc"),
            Err(TransferError::IdentityMismatch)
        );
        assert_eq!(stage.write_chunk(&id, 0, b"abc"), Ok(3));
        assert_eq!(
            stage.write_chunk(&id, 0, b"abc"),
            Err(TransferError::OffsetMismatch)
        );
        assert_eq!(
            stage.write_chunk(&id, 3, b"defg"),
            Err(TransferError::InvalidChunk)
        );
        assert!(matches!(stage.finish(&id), Err(TransferError::Incomplete)));
        assert_eq!(stage.write_chunk(&id, 3, b"def"), Ok(6));
        assert_eq!(stage.finish(&id).unwrap().bytes.get(), 6);

        let sink = sink();
        let bytes = Rc::clone(&sink.bytes);
        let mut stage =
            TransferStage::new(sink, id.clone(), 3, digest(b"abc"), MAX_TRANSFER_LIFETIME).unwrap();
        stage.write_chunk(&id, 0, b"abd").unwrap();
        assert!(matches!(
            stage.finish(&id),
            Err(TransferError::DigestMismatch)
        ));
        assert_eq!(bytes.get(), 0);
    }

    #[test]
    fn enforces_bounds_and_allows_empty_artifacts() {
        let id = identity();
        assert!(matches!(
            TransferStage::new(
                sink(),
                id.clone(),
                MAX_TRANSFER_BYTES + 1,
                digest(b""),
                MAX_TRANSFER_LIFETIME
            ),
            Err(TransferError::InvalidBounds)
        ));
        assert!(matches!(
            TransferStage::new(
                sink(),
                id.clone(),
                0,
                digest(b""),
                MAX_TRANSFER_LIFETIME + Duration::from_secs(1)
            ),
            Err(TransferError::InvalidBounds)
        ));
        let mut stage = TransferStage::new(
            sink(),
            id.clone(),
            MAX_TRANSFER_BYTES,
            digest(b""),
            MAX_TRANSFER_LIFETIME,
        )
        .unwrap();
        assert_eq!(
            stage.write_chunk(&id, 0, &vec![0; MAX_CHUNK_BYTES + 1]),
            Err(TransferError::InvalidChunk)
        );
        assert_eq!(
            stage.write_chunk(&id, 0, &vec![0; MAX_CHUNK_BYTES]),
            Ok(MAX_CHUNK_BYTES as u64)
        );
        let mut empty =
            TransferStage::new(sink(), id.clone(), 0, digest(b""), MAX_TRANSFER_LIFETIME).unwrap();
        assert_eq!(empty.finish(&id).unwrap().bytes.get(), 0);
    }

    #[test]
    fn late_and_partial_writes_are_removed_without_offset_advance() {
        let id = identity();
        for (lifetime, expected) in [
            (Duration::from_secs(1), TransferError::Expired),
            (MAX_TRANSFER_LIFETIME, TransferError::IoDeadline),
        ] {
            let clock = Rc::new(Cell::new(Instant::now()));
            let sink = Sink {
                late: Some(Rc::clone(&clock)),
                ..sink()
            };
            let bytes = Rc::clone(&sink.bytes);
            let mut stage =
                TransferStage::new(sink, id.clone(), 3, digest(b"abc"), lifetime).unwrap();
            assert_eq!(
                stage.write_chunk_with_clock(&id, 0, b"abc", || clock.get()),
                Err(expected)
            );
            assert_eq!(stage.offset, 0);
            assert_eq!(bytes.get(), 0);
            assert_eq!(
                stage.write_chunk(&id, 0, b"abc"),
                Err(TransferError::Storage)
            );
        }
        let sink = Sink {
            partial: true,
            ..sink()
        };
        let bytes = Rc::clone(&sink.bytes);
        let mut stage =
            TransferStage::new(sink, id.clone(), 3, digest(b"abc"), MAX_TRANSFER_LIFETIME).unwrap();
        assert_eq!(
            stage.write_chunk(&id, 0, b"abc"),
            Err(TransferError::Storage)
        );
        assert_eq!(stage.offset, 0);
        assert_eq!(bytes.get(), 0);
    }

    #[test]
    fn late_flush_does_not_return_the_sink() {
        let id = identity();
        let clock = Rc::new(Cell::new(Instant::now()));
        let sink = Sink {
            late: Some(Rc::clone(&clock)),
            ..sink()
        };
        let mut stage =
            TransferStage::new(sink, id.clone(), 0, digest(b""), MAX_TRANSFER_LIFETIME).unwrap();
        assert!(matches!(
            stage.finish_with_clock(&id, || clock.get()),
            Err(TransferError::IoDeadline)
        ));
        assert!(stage.sink.is_none());
    }
}
