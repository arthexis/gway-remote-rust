//! Canonical public catalog announcement. Transport identity is out of band.
use super::*;
use crate::RequestId;

pub const MAX_CATALOG_BYTES: usize = 2 * 1024 * 1024;
const MAX_SOURCES: usize = 32;
const MAX_GENERATION: i64 = 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CatalogWireError {
    Invalid,
    Size,
    History,
}

impl CatalogWireError {
    pub const fn code(self) -> &'static str {
        match self {
            Self::Invalid => "provider_catalog_wire",
            Self::Size => "provider_catalog_size",
            Self::History => "provider_catalog_history",
        }
    }
}

pub struct CatalogSnapshot {
    installation: RequestId,
    epoch: i64,
    sources: Vec<Value>,
    bytes: Vec<u8>,
}

impl CatalogSnapshot {
    /// Validate both publisher output and untrusted peer input with the same
    /// named JSON, uniqueness, ordering and schema rules.
    pub fn decode(raw: &[u8]) -> Result<Self, CatalogWireError> {
        use CatalogWireError::{Invalid, Size};
        if raw.len() > MAX_CATALOG_BYTES {
            return Err(Size);
        }
        check_json_depth(raw).map_err(|_| Invalid)?;
        let mut fields = decode_object(raw, MAX_CATALOG_BYTES).map_err(|_| Invalid)?;
        if fields.len() != 4 || fields.get("version").and_then(Value::as_u64) != Some(1) {
            return Err(Invalid);
        }
        let installation = fields
            .get("installation")
            .and_then(Value::as_str)
            .ok_or(Invalid)?
            .parse()
            .map_err(|_| Invalid)?;
        let epoch = fields.get("epoch").and_then(Value::as_i64).ok_or(Invalid)?;
        let Some(Value::Array(mut sources)) = fields.remove("sources") else {
            return Err(Invalid);
        };
        if sources.len() > MAX_SOURCES {
            return Err(Size);
        }
        let mut prior = "";
        let mut sum = 0;
        for source in &mut sources {
            source.sort_all_objects();
            let entry = source.as_object().ok_or(Invalid)?;
            let name = entry
                .get("source_id")
                .and_then(Value::as_str)
                .ok_or(Invalid)?;
            let generation = entry
                .get("generation")
                .and_then(Value::as_i64)
                .ok_or(Invalid)?;
            let active = entry
                .get("active")
                .and_then(Value::as_bool)
                .ok_or(Invalid)?;
            let tools = entry
                .get("tools")
                .and_then(Value::as_array)
                .ok_or(Invalid)?;
            if entry.len() != 4
                || !ProviderManifest::valid_source_id(name)
                || name <= prior
                || !(1..=MAX_GENERATION).contains(&generation)
                || (!active && !tools.is_empty())
                || (generation == 1 && !active)
            {
                return Err(Invalid);
            }
            if tools.len() > MAX_TOOLS {
                return Err(Size);
            }
            let mut prior_tool = "";
            for tool in tools {
                let name = tool.get("name").and_then(Value::as_str).ok_or(Invalid)?;
                if !tool.is_object() || !name_is_valid(name, 1, 64) || name <= prior_tool {
                    return Err(Invalid);
                }
                schema::check_wire(tool.get("inputSchema").ok_or(Invalid)?).map_err(|_| Invalid)?;
                if let Some(output) = tool.get("outputSchema") {
                    schema::check_wire(output).map_err(|_| Invalid)?;
                }
                let parsed: ProviderTool =
                    serde_json::from_value(tool.clone()).map_err(|_| Invalid)?;
                if !bounded_text(parsed.description(), 1024) {
                    return Err(Invalid);
                }
                prior_tool = name;
            }
            prior = name;
            sum += generation;
        }
        if epoch != sum {
            return Err(Invalid);
        }
        let mut canonical = serde_json::json!({
            "version":1,"installation":installation,"epoch":epoch,"sources":sources,
        });
        canonical.sort_all_objects();
        let bytes = serde_json::to_vec(&canonical).map_err(|_| Invalid)?;
        if bytes.len() > MAX_CATALOG_BYTES {
            return Err(Size);
        }
        Ok(Self {
            installation,
            epoch,
            sources,
            bytes,
        })
    }

    pub const fn installation(&self) -> RequestId {
        self.installation
    }

    pub const fn epoch(&self) -> i64 {
        self.epoch
    }

    pub fn canonical_bytes(&self) -> &[u8] {
        &self.bytes
    }

    pub fn active_sources(&self) -> impl Iterator<Item = &Value> {
        self.sources.iter().filter(|row| row["active"] == true)
    }

    pub fn invocation_tool(&self, request: &super::ProviderInvocation) -> Option<ProviderTool> {
        if self.installation != request.installation || self.epoch != request.epoch {
            return None;
        }
        let source = self.active_sources().find(|row| {
            row["source_id"] == request.source
                && row["generation"].as_i64() == Some(request.generation)
        })?;
        let tool = source["tools"]
            .as_array()?
            .iter()
            .find(|tool| tool["name"] == request.tool)?;
        serde_json::from_value(tool.clone()).ok()
    }

    /// Every formerly seen source survives as an active entry or tombstone.
    /// Advancing the node cursor may never roll back one source or rewrite an
    /// already observed generation.
    pub fn verify_successor(&self, newer: &Self) -> Result<(), CatalogWireError> {
        if self.installation != newer.installation || self.epoch >= newer.epoch {
            return Err(CatalogWireError::History);
        }
        for prior in &self.sources {
            let name = prior["source_id"]
                .as_str()
                .ok_or(CatalogWireError::Invalid)?;
            let current = newer
                .sources
                .iter()
                .find(|current| current["source_id"] == name)
                .ok_or(CatalogWireError::History)?;
            let before = prior["generation"]
                .as_i64()
                .ok_or(CatalogWireError::Invalid)?;
            let after = current["generation"]
                .as_i64()
                .ok_or(CatalogWireError::Invalid)?;
            if after < before
                || (after == before && current != prior)
                || (after == before + 1 && prior["active"] == false && current["active"] == false)
            {
                return Err(CatalogWireError::History);
            }
        }
        Ok(())
    }
}
