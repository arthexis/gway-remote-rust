//! Read-only legacy bearer store adapter for the Linux gateway. The caller
//! supplies the protected deployment-owned path and expected writer UID,
//! never either value from an RPC. A single SQLite snapshot binds the
//! verified secret, current credential chain and canonical principal.
use crate::{
    AuthError, AuthorizedPrincipal, CoreAccess, CredentialId, CredentialRecord, CredentialScope,
    CredentialSnapshot, PrincipalId, authorize_core,
};
use rusqlite::{Connection, OpenFlags, OptionalExtension, Transaction, params};
use sha2::{Digest, Sha256};
use std::{fs, os::unix::fs::MetadataExt, path::Path, time::Duration};
use subtle::ConstantTimeEq;

/// Verify existing credentials without issuing, modifying or migrating them.
/// The path and writer UID must come from the trusted server installation.
/// No caller-controlled principal, scope promotion, or second authority.
/// The explicit clock instant is supplied by the trusted serving runtime.
pub fn authorize_legacy_bearer(
    path: &Path,
    expected_owner: u32,
    presented: &str,
    access: CoreAccess,
    now_unix_seconds: i64,
) -> Result<AuthorizedPrincipal, AuthError> {
    validate_store_path(path, expected_owner)?;
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW;
    let mut connection = Connection::open_with_flags(path, flags).map_err(unavailable)?;
    connection
        .busy_timeout(Duration::from_secs(3))
        .map_err(unavailable)?;
    // Connection-local safeguards; neither pragma changes the database.
    connection
        .pragma_update(None, "query_only", true)
        .map_err(unavailable)?;
    connection
        .pragma_update(None, "trusted_schema", false)
        .map_err(unavailable)?;
    let tx = connection.transaction().map_err(unavailable)?;
    let snapshot = LegacySnapshot::new(&tx)?;
    authorize_core(&snapshot, presented, access, now_unix_seconds)
}

fn unavailable(_: rusqlite::Error) -> AuthError {
    // Never expose SQL, database paths, credential digests or raw record values.
    AuthError::RegistryUnavailable
}

fn validate_store_path(path: &Path, owner: u32) -> Result<(), AuthError> {
    if !path.is_absolute() {
        return Err(AuthError::RegistryUnavailable);
    }
    let parent = path.parent().ok_or(AuthError::RegistryUnavailable)?;
    let directory = fs::symlink_metadata(parent).map_err(|_| AuthError::RegistryUnavailable)?;
    if !directory.is_dir()
        || (directory.uid() != owner && directory.uid() != 0)
        || directory.mode() & 0o022 != 0
    {
        return Err(AuthError::RegistryUnavailable);
    }
    let file = fs::symlink_metadata(path).map_err(|_| AuthError::RegistryUnavailable)?;
    if !file.is_file() || file.uid() != owner || file.mode() & 0o027 != 0 {
        return Err(AuthError::RegistryUnavailable);
    }
    Ok(())
}

struct LegacySnapshot<'a> {
    tx: &'a Transaction<'a>,
    has_delegations: bool,
    has_operator_mapping: bool,
}
impl<'a> LegacySnapshot<'a> {
    fn new(tx: &'a Transaction<'a>) -> Result<Self, AuthError> {
        let has_table = |name: &str| -> Result<bool, AuthError> {
            let kind: Option<String> = tx
                .query_row(
                    "SELECT type FROM sqlite_schema WHERE name = ?1",
                    [name],
                    |row| row.get(0),
                )
                .optional()
                .map_err(unavailable)?;
            match kind.as_deref() {
                Some("table") => Ok(true),
                None => Ok(false),
                _ => Err(AuthError::RegistryUnavailable),
            }
        };
        if !has_table("credentials")? {
            return Err(AuthError::RegistryUnavailable);
        }
        let has_delegations = has_table("delegations")?;
        let has_identity = has_table("operator_identity")?;
        let has_credentials = has_table("operator_credentials")?;
        if has_identity != has_credentials || (has_identity && !has_delegations) {
            return Err(AuthError::RegistryUnavailable);
        }
        // Validate the schema used by this adapter before any identity
        // selection. In particular an operator table that is present but
        // malformed must not be mistaken for a healthy unmapped historical
        // root. A credentials-only legacy registry remains supported.
        tx.prepare("SELECT key_id,digest,scope,expires_at,revoked_at FROM credentials LIMIT 0")
            .map_err(unavailable)?;
        if has_delegations {
            tx.prepare("SELECT key_id,parent_id FROM delegations LIMIT 0")
                .map_err(unavailable)?;
        }
        if has_identity {
            tx.prepare("SELECT singleton,principal FROM operator_identity LIMIT 0")
                .map_err(unavailable)?;
            tx.prepare("SELECT key_id,principal FROM operator_credentials LIMIT 0")
                .map_err(unavailable)?;
        }
        Ok(Self {
            tx,
            has_delegations,
            has_operator_mapping: has_identity,
        })
    }

    // A protected legacy table normally has a unique key; treat a duplicate
    // row in a malformed store as unavailable, rather than choosing a grant.
    fn one<T>(
        &self,
        sql: &str,
        param: &str,
        decode: impl FnOnce(&rusqlite::Row<'_>) -> rusqlite::Result<T>,
    ) -> Result<Option<T>, AuthError> {
        let mut statement = self.tx.prepare(sql).map_err(unavailable)?;
        let mut rows = statement.query(params![param]).map_err(unavailable)?;
        let Some(first) = rows.next().map_err(unavailable)? else {
            return Ok(None);
        };
        let value = decode(first).map_err(unavailable)?;
        if rows.next().map_err(unavailable)?.is_some() {
            return Err(AuthError::RegistryUnavailable);
        }
        Ok(Some(value))
    }
}

impl CredentialSnapshot for LegacySnapshot<'_> {
    fn authenticate_leaf(&self, presented: &str) -> Result<CredentialId, AuthError> {
        // The legacy token secret is ASCII and includes underscores; split
        // only the prefix and credential ID. Issued secrets are 43 chars.
        // Bound oversized input while keeping older ASCII secret lengths.
        let mut parts = presented.splitn(3, '_');
        if parts.next() != Some("gwr") {
            return Err(AuthError::CredentialRejected);
        }
        let id: CredentialId = parts
            .next()
            .ok_or(AuthError::CredentialRejected)?
            .parse()
            .map_err(|_| AuthError::CredentialRejected)?;
        let secret = parts.next().ok_or(AuthError::CredentialRejected)?;
        if secret.is_empty() || secret.len() > 256 || !secret.is_ascii() {
            return Err(AuthError::CredentialRejected);
        }
        let digest = Sha256::digest(secret.as_bytes());
        let stored = self
            .one(
                "SELECT digest FROM credentials WHERE key_id = ?1",
                &id.to_string(),
                |row| row.get::<_, Vec<u8>>(0),
            )?
            .ok_or(AuthError::CredentialRejected)?;
        let stored: [u8; 32] = stored
            .try_into()
            .map_err(|_| AuthError::CredentialRejected)?;
        if !bool::from(digest.as_slice().ct_eq(&stored)) {
            return Err(AuthError::CredentialRejected);
        }
        Ok(id)
    }

    fn record(&self, id: CredentialId) -> Result<Option<CredentialRecord>, AuthError> {
        let text = id.to_string();
        let record = self.one(
            "SELECT scope,expires_at,revoked_at FROM credentials WHERE key_id = ?1",
            &text,
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, Option<i64>>(2)?,
                ))
            },
        )?;
        let Some((scope, expires_at, revoked_at)) = record else {
            return Ok(None);
        };
        let scope: CredentialScope = scope.parse()?;
        let parent = if self.has_delegations {
            self.one(
                "SELECT parent_id FROM delegations WHERE key_id = ?1",
                &text,
                |row| row.get::<_, String>(0),
            )?
            .map(|value| value.parse::<CredentialId>())
            .transpose()
            .map_err(|_| AuthError::LineageDenied)?
        } else {
            None
        };
        Ok(Some(CredentialRecord {
            id,
            scope,
            expires_at,
            revoked: revoked_at.is_some(),
            parent,
        }))
    }

    fn operator_binding(&self, root: CredentialId) -> Result<Option<PrincipalId>, AuthError> {
        if !self.has_operator_mapping {
            return Ok(None);
        }
        let Some(mapped) = self.one(
            "SELECT principal FROM operator_credentials WHERE key_id = ?1",
            &root.to_string(),
            |row| row.get::<_, String>(0),
        )?
        else {
            return Ok(None);
        };
        let canonical = self
            .one(
                "SELECT principal FROM operator_identity WHERE singleton = ?1",
                "1",
                |row| row.get::<_, String>(0),
            )?
            .ok_or(AuthError::InvalidOperatorBinding)?;
        let principal: PrincipalId = mapped
            .parse()
            .map_err(|_| AuthError::InvalidOperatorBinding)?;
        if canonical != principal.to_string() {
            return Err(AuthError::InvalidOperatorBinding);
        }
        Ok(Some(principal))
    }
}
