//! Canonical identifiers. Syntactic validity never establishes authority.
use crate::ProtocolError;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::fmt;
use std::str::FromStr;

fn decode_hex<const N: usize>(s: &str, error: ProtocolError) -> Result<[u8; N], ProtocolError> {
    if s.len() != N * 2 {
        return Err(error);
    }
    let mut out = [0; N];
    for (i, pair) in s.as_bytes().as_chunks::<2>().0.iter().enumerate() {
        fn nibble(c: u8) -> Option<u8> {
            match c {
                b'0'..=b'9' => Some(c - b'0'),
                b'a'..=b'f' => Some(c - b'a' + 10),
                _ => None,
            }
        }
        out[i] = (nibble(pair[0]).ok_or(error)? << 4) | nibble(pair[1]).ok_or(error)?;
    }
    Ok(out)
}

macro_rules! hex_id {
    ($(#[$meta:meta])* $name:ident, $n:expr, $kind:ident) => {
        $(#[$meta])*
        #[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub struct $name([u8; $n]);
        impl $name {
            pub const fn from_bytes(bytes: [u8; $n]) -> Self {
                Self(bytes)
            }
            pub const fn as_bytes(&self) -> &[u8; $n] {
                &self.0
            }
        }
        impl FromStr for $name {
            type Err = ProtocolError;
            fn from_str(s: &str) -> Result<Self, Self::Err> {
                decode_hex(s, ProtocolError::$kind).map(Self)
            }
        }
        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                for byte in self.0 {
                    write!(f, "{byte:02x}")?;
                }
                Ok(())
            }
        }
        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{}({})", stringify!($name), self)
            }
        }
        impl Serialize for $name {
            fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.collect_str(self)
            }
        }
        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                let text = String::deserialize(deserializer)?;
                text.parse().map_err(serde::de::Error::custom)
            }
        }
    }
}

hex_id!(
    /// A 128-bit request ID, serialized as exactly 32 lowercase hex digits.
    RequestId,
    16,
    InvalidRequestId
);
hex_id!(
    /// The 160-bit Git object ID used by the legacy deployment contract.
    CommitSha,
    20,
    InvalidCommitSha
);
hex_id!(
    /// A SHA-256 digest, distinct from a Git object ID.
    Sha256Digest,
    32,
    InvalidDigest
);

impl RequestId {
    /// Generate using the OS random source. Never fall back to a weak generator.
    pub fn generate() -> Result<Self, ProtocolError> {
        let mut bytes = [0_u8; 16];
        getrandom::fill(&mut bytes).map_err(|_| ProtocolError::RandomUnavailable)?;
        Ok(Self(bytes))
    }
}

/// A syntactically valid, canonical host identifier, not an enrolled identity.
///
/// Individual adapters/authority must validate which nodes the legacy
/// receiver actually recognizes and what operations the enrolled node permits.
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
pub struct NodeId(String);

impl NodeId {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl FromStr for NodeId {
    type Err = ProtocolError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let bytes = s.as_bytes();
        let valid_edge = |c: u8| c.is_ascii_lowercase() || c.is_ascii_digit();
        if bytes.is_empty()
            || bytes.len() > 63
            || !valid_edge(bytes[0])
            || !valid_edge(bytes[bytes.len() - 1])
            || !bytes.iter().all(|&c| valid_edge(c) || c == b'-')
        {
            return Err(ProtocolError::InvalidNodeId);
        }
        Ok(Self(s.to_owned()))
    }
}

impl fmt::Display for NodeId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
impl Serialize for NodeId {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}
impl<'de> Deserialize<'de> for NodeId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        text.parse().map_err(serde::de::Error::custom)
    }
}
