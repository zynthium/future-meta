//! Archive encoding, decoding, and checksum helpers.

use crate::error::FutureMetaError;
use crate::model::{
    FeeArchiveV1, FeeArchiveV2, FeeArchiveV3, INTRADAY_SCHEMA_VERSION, LEGACY_SCHEMA_VERSION,
    SCHEMA_VERSION, SPEC_SCHEMA_VERSION,
};
use serde::Serialize;
use sha2::{Digest, Sha256};

mod private {
    pub trait Sealed {}
}

/// Payloads that [`encode_archive_bytes`] accepts.
///
/// Sealed: only the published archive payload types implement this trait, so
/// arbitrary serializable values cannot be mistaken for archives.
pub trait ArchivePayload: Serialize + private::Sealed {}

impl ArchivePayload for FeeArchiveV1 {}
impl ArchivePayload for FeeArchiveV2 {}
impl ArchivePayload for FeeArchiveV3 {}

impl private::Sealed for FeeArchiveV1 {}
impl private::Sealed for FeeArchiveV2 {}
impl private::Sealed for FeeArchiveV3 {}

/// Encodes an archive payload into compressed artifact bytes.
///
/// Current materialized payloads are packed into schema 4. Legacy payloads with
/// schema markers 1/2/3 retain their original encoding.
///
/// # Errors
///
/// Returns [`FutureMetaError::CorruptArchive`] if bincode serialization or zstd
/// compression fails.
pub fn encode_archive_bytes(archive: &impl ArchivePayload) -> Result<Vec<u8>, FutureMetaError> {
    let encoded = bincode::serde::encode_to_vec(archive, bincode::config::standard())
        .map_err(FutureMetaError::from_source)?;
    let (schema, _): (u32, usize) =
        bincode::serde::decode_from_slice(&encoded, bincode::config::standard())
            .map_err(FutureMetaError::from_source)?;
    let encoded = if schema == SCHEMA_VERSION {
        let logical = decode_exact::<FeeArchiveV3>(&encoded)?;
        let compact = crate::compact_archive::CompactArchive::pack(&logical)?;
        bincode::serde::encode_to_vec(&compact, bincode::config::standard())
            .map_err(FutureMetaError::from_source)?
    } else {
        encoded
    };

    zstd::stream::encode_all(encoded.as_slice(), 19).map_err(FutureMetaError::from_source)
}

/// Decodes compressed artifact bytes into an archive payload.
///
/// # Errors
///
/// Returns [`FutureMetaError::CorruptArchive`] if zstd decompression or bincode
/// deserialization fails. Returns [`FutureMetaError::UnsupportedSchemaVersion`]
/// when the archive schema is not supported by this client.
pub fn decode_archive_bytes(bytes: &[u8]) -> Result<FeeArchiveV3, FutureMetaError> {
    let decoded = zstd::stream::decode_all(bytes).map_err(FutureMetaError::from_source)?;
    let (schema_version, _): (u32, usize) =
        bincode::serde::decode_from_slice(&decoded, bincode::config::standard())
            .map_err(FutureMetaError::from_source)?;
    match schema_version {
        LEGACY_SCHEMA_VERSION => decode_exact::<FeeArchiveV1>(&decoded).map(Into::into),
        SPEC_SCHEMA_VERSION => decode_exact::<FeeArchiveV2>(&decoded).map(Into::into),
        INTRADAY_SCHEMA_VERSION => {
            let mut archive = decode_exact::<FeeArchiveV3>(&decoded)?;
            archive.schema_version = SCHEMA_VERSION;
            Ok(archive)
        }
        SCHEMA_VERSION => {
            decode_exact::<crate::compact_archive::CompactArchive>(&decoded)?.unpack()
        }
        found => Err(FutureMetaError::UnsupportedSchemaVersion {
            found,
            supported: SCHEMA_VERSION,
        }),
    }
}

fn decode_exact<T>(decoded: &[u8]) -> Result<T, FutureMetaError>
where
    T: serde::de::DeserializeOwned,
{
    let (archive, consumed): (T, usize) =
        bincode::serde::decode_from_slice(decoded, bincode::config::standard())
            .map_err(FutureMetaError::from_source)?;
    if consumed != decoded.len() {
        return Err(FutureMetaError::CorruptArchive(
            "archive contains trailing bytes".to_owned(),
        ));
    }
    Ok(archive)
}

/// Computes the SHA-256 checksum as lowercase hexadecimal text.
#[must_use]
pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    hex::encode(digest)
}
