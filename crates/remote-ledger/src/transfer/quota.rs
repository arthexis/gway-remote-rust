//! Slot and byte accounting for private transfer storage.
//!
//! One trusted owner serializes this pool. A reservation lives until that
//! owner confirms staging cleanup or a handoff to separately charged storage.
//! This pool does not claim to recover reservations from disk.

use super::{MAX_TRANSFER_BYTES, TransferIdentity};
use remote_auth::PrincipalId;
use remote_protocol::RequestId;
use std::{
    collections::BTreeMap,
    num::{NonZeroU32, NonZeroU64},
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct QuotaLimit {
    pub transfers: NonZeroU32,
    pub bytes: NonZeroU64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum QuotaError {
    InvalidSize,
    Occupied,
    AggregateLimit,
    PrincipalLimit,
    StaleReservation,
    Unavailable,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct QuotaUsage {
    pub transfers: u32,
    pub bytes: u64,
}

impl QuotaUsage {
    fn reserve(self, bytes: u64, limit: QuotaLimit) -> Option<Self> {
        let updated = Self {
            transfers: self.transfers.checked_add(1)?,
            bytes: self.bytes.checked_add(bytes)?,
        };
        (updated.transfers <= limit.transfers.get() && updated.bytes <= limit.bytes.get())
            .then_some(updated)
    }

    fn release(&mut self, bytes: u64) {
        self.transfers -= 1;
        self.bytes -= bytes;
    }
}

/// A stale observer cannot release a subsequent reservation of the same transfer ID.
pub struct TransferReservation {
    identity: TransferIdentity,
    nonce: RequestId,
    bytes: u64,
}

impl TransferReservation {
    pub fn identity(&self) -> &TransferIdentity {
        &self.identity
    }

    pub fn bytes(&self) -> u64 {
        self.bytes
    }
}

pub struct TransferQuotas {
    aggregate: QuotaLimit,
    per_principal: QuotaLimit,
    usage: QuotaUsage,
    principals: BTreeMap<PrincipalId, QuotaUsage>,
    active: BTreeMap<RequestId, RequestId>,
}

impl TransferQuotas {
    pub fn new(aggregate: QuotaLimit, per_principal: QuotaLimit) -> Self {
        Self {
            aggregate,
            per_principal,
            usage: QuotaUsage::default(),
            principals: BTreeMap::new(),
            active: BTreeMap::new(),
        }
    }

    pub fn usage(&self) -> QuotaUsage {
        self.usage
    }

    /// Charge the declared size up front, including a slot for empty files.
    /// Principal quotas are shared across nodes.
    pub fn reserve(
        &mut self,
        identity: TransferIdentity,
        bytes: u64,
    ) -> Result<TransferReservation, QuotaError> {
        if bytes > MAX_TRANSFER_BYTES {
            return Err(QuotaError::InvalidSize);
        }
        if self.active.contains_key(&identity.id) {
            return Err(QuotaError::Occupied);
        }
        let usage = self
            .usage
            .reserve(bytes, self.aggregate)
            .ok_or(QuotaError::AggregateLimit)?;
        let principal = self
            .principals
            .get(&identity.principal)
            .copied()
            .unwrap_or_default()
            .reserve(bytes, self.per_principal)
            .ok_or(QuotaError::PrincipalLimit)?;
        let nonce = RequestId::generate().map_err(|_| QuotaError::Unavailable)?;
        self.active.insert(identity.id, nonce);
        self.principals.insert(identity.principal, principal);
        self.usage = usage;
        Ok(TransferReservation {
            identity,
            nonce,
            bytes,
        })
    }

    /// Call only after storage confirmed cleanup or charged the published
    /// artifact separately. Failed or uncertain cleanup keeps its charge.
    pub fn release_cleaned(&mut self, reservation: &TransferReservation) -> Result<(), QuotaError> {
        let identity = &reservation.identity;
        if self.active.get(&identity.id) != Some(&reservation.nonce) {
            return Err(QuotaError::StaleReservation);
        }
        let principal = self
            .principals
            .get_mut(&identity.principal)
            .ok_or(QuotaError::StaleReservation)?;
        principal.release(reservation.bytes);
        if principal.transfers == 0 {
            self.principals.remove(&identity.principal);
        }
        self.active.remove(&identity.id);
        self.usage.release(reservation.bytes);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn limit(transfers: u32, bytes: u64) -> QuotaLimit {
        QuotaLimit {
            transfers: transfers.try_into().unwrap(),
            bytes: bytes.try_into().unwrap(),
        }
    }

    fn identity(principal: u8, node: &str, id: u8) -> TransferIdentity {
        TransferIdentity {
            principal: format!("{principal:02x}").repeat(12).parse().unwrap(),
            node: node.parse().unwrap(),
            id: RequestId::from_bytes([id; 16]),
        }
    }

    #[test]
    fn principal_cannot_split_a_charge_across_nodes_or_alias_an_active_id() {
        let mut quotas = TransferQuotas::new(limit(3, 10), limit(2, 6));
        let first = quotas.reserve(identity(1, "gway-880031", 1), 5).unwrap();
        assert_eq!(
            quotas.reserve(identity(1, "gway-880032", 2), 2).err(),
            Some(QuotaError::PrincipalLimit)
        );
        assert_eq!(
            quotas.reserve(identity(2, "gway-880032", 1), 1).err(),
            Some(QuotaError::Occupied)
        );
        let _second = quotas.reserve(identity(2, "gway-880032", 2), 5).unwrap();
        assert_eq!(
            quotas.reserve(identity(3, "gway-880033", 3), 1).err(),
            Some(QuotaError::AggregateLimit)
        );
        assert_eq!(
            quotas.usage(),
            QuotaUsage {
                transfers: 2,
                bytes: 10
            }
        );
        quotas.release_cleaned(&first).unwrap();
        assert_eq!(
            quotas.usage(),
            QuotaUsage {
                transfers: 1,
                bytes: 5
            }
        );
    }

    #[test]
    fn charges_empty_stages_and_only_releases_the_matching_reservation() {
        let mut quotas = TransferQuotas::new(limit(1, 10), limit(1, 10));
        let id = identity(1, "gway-880031", 1);
        let old = quotas.reserve(id.clone(), 0).unwrap();
        assert_eq!(
            quotas.reserve(identity(2, "gway-880032", 2), 0).err(),
            Some(QuotaError::AggregateLimit)
        );
        quotas.release_cleaned(&old).unwrap();
        let new = quotas.reserve(id, 3).unwrap();
        assert_eq!(
            quotas.release_cleaned(&old),
            Err(QuotaError::StaleReservation)
        );
        assert_eq!(
            quotas.usage(),
            QuotaUsage {
                transfers: 1,
                bytes: 3
            }
        );
        quotas.release_cleaned(&new).unwrap();
        assert_eq!(quotas.usage(), QuotaUsage::default());
    }
}
