//! Names use ordered UTF-16BE BLOBs.
use super::*;
use crate::IndexedDbName;

pub(super) fn encode(name: &IndexedDbName) -> Result<Vec<u8>, IndexedDbError> {
    let len = name
        .as_utf16()
        .len()
        .checked_mul(2)
        .ok_or_else(|| IndexedDbError::Resource("IndexedDB name size overflow".into()))?;
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(len)
        .map_err(|_| IndexedDbError::Resource("Unable to allocate IndexedDB name".into()))?;
    for unit in name.as_utf16() {
        bytes.extend_from_slice(&unit.to_be_bytes());
    }
    Ok(bytes)
}

pub(super) fn decode(bytes: &[u8]) -> Result<IndexedDbName, IndexedDbError> {
    let (code_units, remainder) = bytes.as_chunks::<2>();
    if !remainder.is_empty() {
        return Err(corruption("invalid UTF-16 database name"));
    }
    let mut units = Vec::new();
    units
        .try_reserve_exact(code_units.len())
        .map_err(|_| IndexedDbError::Resource("Unable to allocate IndexedDB name".into()))?;
    units.extend(code_units.iter().copied().map(u16::from_be_bytes));
    Ok(IndexedDbName::from_utf16(units))
}

pub(super) fn read_name(
    row: &rusqlite::Row<'_>,
    column: usize,
) -> Result<IndexedDbName, IndexedDbError> {
    decode(
        row.get_ref(column)?
            .as_blob()
            .map_err(|_| corruption("invalid IndexedDB database name column"))?,
    )
}

pub(super) fn copy(name: &IndexedDbName) -> Result<IndexedDbName, IndexedDbError> {
    let mut units = Vec::new();
    units
        .try_reserve_exact(name.as_utf16().len())
        .map_err(|_| IndexedDbError::Resource("Unable to allocate IndexedDB name".into()))?;
    units.extend_from_slice(name.as_utf16());
    Ok(IndexedDbName::from_utf16(units))
}
