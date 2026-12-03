//! Bounded, content-addressed storage for Home Assistant sound assets.

use std::collections::VecDeque;
use std::fmt::{Display, Formatter};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use njorun_app_core::live::{Reason, result_message};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

const CATALOG_VERSION: u32 = 1;
const MAX_ASSETS: usize = 32;
const MAX_SOUND_BYTES: u32 = 960_000;
const MIN_SOUND_BYTES: u32 = 2;
const MAX_SOUND_ID_BYTES: usize = 48;
const MAX_COMMAND_ID_BYTES: usize = 64;
const REMEMBERED_COMMANDS: usize = 16;
const MAX_CHUNK_BYTES: usize = 2_048;
const MAX_CHUNK_BASE64_BYTES: usize = MAX_CHUNK_BYTES.div_ceil(3) * 4;
const MAX_CATALOG_BYTES: usize = 16 * 1024;
const REQUIRED_FREE_BYTES: u64 = 65_536;
const MAX_COMMAND_LIFETIME_S: u64 = 10;
const UPLOAD_TIMEOUT: Duration = Duration::from_secs(120);
/// A catalog error that does not expose filesystem paths or contents to the management peer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SoundStoreError {
    /// Storage could not be read or written.
    Io,
    /// The catalog or an asset does not satisfy the sound protocol.
    Invalid,
    /// The requested sound ID is not in the catalog.
    Missing,
}

impl Display for SoundStoreError {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::Io => "sound storage could not be accessed",
            Self::Invalid => "sound catalog or asset is invalid",
            Self::Missing => "sound asset was not found",
        })
    }
}

impl std::error::Error for SoundStoreError {}

/// Versioned catalog for immutable sound blobs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Catalog {
    pub(super) version: u32,
    pub(super) assets: Vec<Asset>,
}

impl Default for Catalog {
    fn default() -> Self {
        Self {
            version: CATALOG_VERSION,
            assets: Vec::new(),
        }
    }
}

/// One stored asset. The current catalog admits only mono 16 kHz signed 16-bit audio.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Asset {
    pub(super) id: String,
    pub(super) kind: AssetKind,
    pub(super) format: AssetFormat,
    pub(super) bytes: u32,
    pub(super) sha256: String,
}

/// Asset kinds currently recognized by catalog version 1.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum AssetKind {
    Audio,
}

/// Audio formats currently recognized by catalog version 1.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum AssetFormat {
    #[serde(rename = "pcm_s16le_16000_mono")]
    PcmS16le16000Mono,
}

/// Loads and validates the bounded asset catalog. A missing catalog means an empty version-1
/// catalog; malformed or unsupported catalogs are never overwritten implicitly.
pub(super) fn load_catalog(root: &Path) -> Result<Catalog, SoundStoreError> {
    let path = root.join("catalog.json");
    let bytes = match read_bounded(&path, MAX_CATALOG_BYTES) {
        Ok(bytes) => bytes,
        Err(SoundStoreError::Missing) => return Ok(Catalog::default()),
        Err(error) => return Err(error),
    };
    let catalog: Catalog = serde_json::from_slice(&bytes).map_err(|_| SoundStoreError::Invalid)?;
    if !valid_catalog(&catalog) {
        return Err(SoundStoreError::Invalid);
    }
    Ok(catalog)
}

/// Reads a sound by catalog ID, enforcing its size and digest before returning playback bytes.
pub(super) fn read_sound(root: &Path, id: &str) -> Result<Vec<u8>, SoundStoreError> {
    if !valid_sound_id(id) {
        return Err(SoundStoreError::Invalid);
    }
    let catalog = load_catalog(root)?;
    let asset = catalog
        .assets
        .iter()
        .find(|asset| asset.id == id)
        .ok_or(SoundStoreError::Missing)?;
    let path = blob_path(root, &asset.sha256);
    let bytes = read_bounded(
        &path,
        usize::try_from(MAX_SOUND_BYTES).unwrap_or(usize::MAX),
    )?;
    if bytes.len() != usize::try_from(asset.bytes).map_err(|_| SoundStoreError::Invalid)?
        || digest_hex(&bytes) != asset.sha256
    {
        return Err(SoundStoreError::Invalid);
    }
    Ok(bytes)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawCommand {
    #[serde(rename = "type")]
    kind: String,
    command_id: String,
    name: String,
    value: Value,
    expires_at: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawBegin {
    id: String,
    bytes: u32,
    sha256: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawChunk {
    id: String,
    offset: u32,
    data: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawId {
    id: String,
}

// Serde generates an empty field enum when deserializing this empty object.
#[allow(clippy::empty_enums)]
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawEmpty {}

struct Upload {
    id: String,
    expected_bytes: u32,
    expected_digest: [u8; 32],
    received_bytes: u32,
    hasher: Sha256,
    last_activity: Instant,
    temporary_path: PathBuf,
    file: File,
}

/// Per-management-session transfer gate and streaming upload state.
///
/// The root is the mounted `/assets/v1` directory. Upload state exists only in memory for this
/// session; a fresh instance removes stale staging files instead of resuming a partial upload.
pub(super) struct SoundTransfer {
    root: PathBuf,
    seen: VecDeque<String>,
    upload: Option<Upload>,
}

impl SoundTransfer {
    /// Starts a fresh transfer session rooted at the versioned asset directory.
    #[must_use]
    pub(super) fn new(root: PathBuf) -> Self {
        let transfer = Self {
            root,
            seen: VecDeque::new(),
            upload: None,
        };
        if let Ok(catalog) = load_catalog(&transfer.root) {
            transfer.cleanup_staging();
            cleanup_orphan_blobs(&transfer.root, &catalog);
        }
        transfer
    }

    /// Handles one strict sound-management command. `offered` is the negotiated `sounds`
    /// capability; `free_bytes` comes from the mounted filesystem.
    pub(super) fn handle(
        &mut self,
        message: &Value,
        now_unix: u64,
        offered: bool,
        free_bytes: u64,
    ) -> Option<Value> {
        self.expire_upload();

        let command_id = message["command_id"]
            .as_str()
            .filter(|id| valid_command_id(id))
            .map(str::to_owned)?;
        let malformed = || result_message(&command_id, Err(Reason::Invalid));
        if message["type"] != "command" {
            return Some(malformed());
        }
        let raw: RawCommand = match serde_json::from_value(message.clone()) {
            Ok(raw) => raw,
            Err(_) => return Some(malformed()),
        };
        debug_assert_eq!(raw.kind, "command");
        debug_assert_eq!(raw.command_id, command_id);
        if self.seen.contains(&command_id) {
            return Some(result_message(&command_id, Err(Reason::Duplicate)));
        }
        if self.seen.len() == REMEMBERED_COMMANDS {
            self.seen.pop_front();
        }
        self.seen.push_back(command_id.clone());

        if !offered {
            return Some(result_message(&command_id, Err(Reason::Unsupported)));
        }
        if raw.expires_at <= now_unix {
            return Some(result_message(&command_id, Err(Reason::Expired)));
        }
        if raw.expires_at > now_unix.saturating_add(MAX_COMMAND_LIFETIME_S) {
            return Some(result_message(&command_id, Err(Reason::Invalid)));
        }

        let result = match raw.name.as_str() {
            "sound_begin" => serde_json::from_value::<RawBegin>(raw.value)
                .map_err(|_| Reason::Invalid)
                .and_then(|begin| self.begin(begin, free_bytes)),
            "sound_chunk" => serde_json::from_value::<RawChunk>(raw.value)
                .map_err(|_| {
                    self.abort_upload();
                    Reason::Invalid
                })
                .and_then(|chunk| self.chunk(&chunk)),
            "sound_commit" => serde_json::from_value::<RawId>(raw.value)
                .map_err(|_| {
                    self.abort_upload();
                    Reason::Invalid
                })
                .and_then(|commit| self.commit(&commit.id)),
            "sound_delete" => match serde_json::from_value::<RawId>(raw.value) {
                Ok(delete) => self.delete(&delete.id),
                Err(_) => Err(Reason::Invalid),
            },
            "sound_status" => match serde_json::from_value::<RawEmpty>(raw.value) {
                Ok(RawEmpty {}) => Ok(()),
                Err(_) => Err(Reason::Invalid),
            },
            _ => Err(Reason::Unsupported),
        };
        Some(result_message(&command_id, result))
    }

    /// Drops an upload after 120 seconds without a valid chunk.
    pub(super) fn tick(&mut self) {
        self.expire_upload();
    }

    fn begin(&mut self, request: RawBegin, free_bytes: u64) -> Result<(), Reason> {
        if !valid_sound_id(&request.id)
            || !(MIN_SOUND_BYTES..=MAX_SOUND_BYTES).contains(&request.bytes)
            || !request.bytes.is_multiple_of(2)
        {
            return Err(Reason::Invalid);
        }
        let Some(expected_digest) = parse_digest(&request.sha256) else {
            return Err(Reason::Invalid);
        };
        if self.upload.is_some() {
            return Err(Reason::Failed);
        }
        let catalog = load_catalog(&self.root).map_err(|_| Reason::Failed)?;
        let replacing = catalog.assets.iter().any(|asset| asset.id == request.id);
        if !replacing && catalog.assets.len() >= MAX_ASSETS {
            return Err(Reason::Failed);
        }
        if free_bytes < u64::from(request.bytes).saturating_add(REQUIRED_FREE_BYTES) {
            return Err(Reason::Failed);
        }

        let staging = self.root.join("staging");
        let blobs = self.root.join("blobs");
        fs::create_dir_all(&staging).map_err(|_| Reason::Failed)?;
        fs::create_dir_all(&blobs).map_err(|_| Reason::Failed)?;
        let temporary_path = staging.join(format!("{}.part", request.id));
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary_path)
            .map_err(|_| Reason::Failed)?;
        if file.sync_all().is_err() {
            drop(file);
            let _ = fs::remove_file(&temporary_path);
            return Err(Reason::Failed);
        }
        self.upload = Some(Upload {
            id: request.id,
            expected_bytes: request.bytes,
            expected_digest,
            received_bytes: 0,
            hasher: Sha256::new(),
            last_activity: Instant::now(),
            temporary_path,
            file,
        });
        Ok(())
    }

    fn chunk(&mut self, request: &RawChunk) -> Result<(), Reason> {
        if !valid_sound_id(&request.id) {
            self.abort_upload();
            return Err(Reason::Invalid);
        }
        let matches_upload = self.upload.as_ref().is_some_and(|upload| {
            let expected_offset = upload.received_bytes;
            upload.id == request.id && expected_offset == request.offset
        });
        if !matches_upload {
            self.abort_upload();
            return Err(Reason::Failed);
        }
        if request.data.len() > MAX_CHUNK_BASE64_BYTES {
            self.abort_upload();
            return Err(Reason::Invalid);
        }
        let data = match STANDARD.decode(request.data.as_bytes()) {
            Ok(data) if !data.is_empty() && data.len() <= MAX_CHUNK_BYTES => data,
            _ => {
                self.abort_upload();
                return Err(Reason::Invalid);
            }
        };
        let Ok(data_bytes) = u32::try_from(data.len()) else {
            self.abort_upload();
            return Err(Reason::Invalid);
        };
        let write_result = {
            let upload = self.upload.as_mut().ok_or(Reason::Failed)?;
            upload
                .received_bytes
                .checked_add(data_bytes)
                .filter(|total| *total <= upload.expected_bytes)
                .ok_or(Reason::Failed)
                .and_then(|total| {
                    upload.file.write_all(&data).map_err(|_| Reason::Failed)?;
                    upload.file.sync_data().map_err(|_| Reason::Failed)?;
                    upload.hasher.update(&data);
                    upload.received_bytes = total;
                    upload.last_activity = Instant::now();
                    Ok(())
                })
        };
        if write_result.is_err() {
            self.abort_upload();
        }
        write_result
    }

    fn commit(&mut self, id: &str) -> Result<(), Reason> {
        if !valid_sound_id(id) {
            self.abort_upload();
            return Err(Reason::Invalid);
        }
        if self.upload.as_ref().is_none_or(|upload| upload.id != id) {
            self.abort_upload();
            return Err(Reason::Failed);
        }
        let upload = self.upload.take().ok_or(Reason::Failed)?;
        let temporary_path = upload.temporary_path.clone();
        let result = self.commit_upload(upload);
        let _ = fs::remove_file(temporary_path);
        if result.is_ok() {
            return result;
        }
        if let Ok(catalog) = load_catalog(&self.root) {
            cleanup_orphan_blobs(&self.root, &catalog);
        }
        result
    }

    fn commit_upload(&self, upload: Upload) -> Result<(), Reason> {
        if upload.received_bytes != upload.expected_bytes {
            return Err(Reason::Failed);
        }
        let actual_digest: [u8; 32] = upload.hasher.finalize().into();
        if actual_digest != upload.expected_digest {
            return Err(Reason::Failed);
        }
        upload.file.sync_all().map_err(|_| Reason::Failed)?;
        drop(upload.file);

        let mut catalog = load_catalog(&self.root).map_err(|_| Reason::Failed)?;
        let replacing = catalog.assets.iter().any(|asset| asset.id == upload.id);
        if !replacing && catalog.assets.len() >= MAX_ASSETS {
            return Err(Reason::Failed);
        }

        let sha256 = hex_digest(&actual_digest);
        let blob = blob_path(&self.root, &sha256);
        if !blob_matches(&blob, upload.expected_bytes, &upload.expected_digest) {
            fs::rename(&upload.temporary_path, &blob).map_err(|_| Reason::Failed)?;
        }
        OpenOptions::new()
            .write(true)
            .open(&blob)
            .and_then(|file| file.sync_all())
            .map_err(|_| Reason::Failed)?;

        catalog.assets.retain(|asset| asset.id != upload.id);
        catalog.assets.push(Asset {
            id: upload.id,
            kind: AssetKind::Audio,
            format: AssetFormat::PcmS16le16000Mono,
            bytes: upload.expected_bytes,
            sha256,
        });
        catalog
            .assets
            .sort_unstable_by(|left, right| left.id.cmp(&right.id));
        store_catalog(&self.root, &catalog)?;
        cleanup_orphan_blobs(&self.root, &catalog);
        Ok(())
    }

    fn delete(&mut self, id: &str) -> Result<(), Reason> {
        if !valid_sound_id(id) {
            return Err(Reason::Invalid);
        }
        if self.upload.as_ref().is_some_and(|upload| upload.id == id) {
            self.abort_upload();
        }
        let mut catalog = load_catalog(&self.root).map_err(|_| Reason::Failed)?;
        let old_len = catalog.assets.len();
        catalog.assets.retain(|asset| asset.id != id);
        if catalog.assets.len() == old_len {
            return Err(Reason::Failed);
        }
        store_catalog(&self.root, &catalog)?;
        cleanup_orphan_blobs(&self.root, &catalog);
        Ok(())
    }

    fn expire_upload(&mut self) {
        if self
            .upload
            .as_ref()
            .is_some_and(|upload| upload.last_activity.elapsed() >= UPLOAD_TIMEOUT)
        {
            self.abort_upload();
        }
    }

    fn abort_upload(&mut self) {
        if let Some(upload) = self.upload.take() {
            let path = upload.temporary_path.clone();
            drop(upload);
            let _ = fs::remove_file(path);
        }
    }

    fn cleanup_staging(&self) {
        let staging = self.root.join("staging");
        let Ok(entries) = fs::read_dir(staging) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let is_part_file = entry.file_type().is_ok_and(|kind| kind.is_file())
                && path
                    .extension()
                    .is_some_and(|extension| extension == "part")
                && path
                    .file_stem()
                    .and_then(|stem| stem.to_str())
                    .is_some_and(valid_sound_id);
            if is_part_file {
                let _ = fs::remove_file(path);
            }
        }
    }
}

impl Drop for SoundTransfer {
    fn drop(&mut self) {
        self.abort_upload();
    }
}

fn store_catalog(root: &Path, catalog: &Catalog) -> Result<(), Reason> {
    if !valid_catalog(catalog) {
        return Err(Reason::Invalid);
    }
    let encoded = serde_json::to_vec(catalog).map_err(|_| Reason::Failed)?;
    if encoded.len() > MAX_CATALOG_BYTES {
        return Err(Reason::Failed);
    }
    fs::create_dir_all(root).map_err(|_| Reason::Failed)?;
    let temporary_path = root.join("catalog.tmp");
    let final_path = root.join("catalog.json");
    if temporary_path.exists() {
        fs::remove_file(&temporary_path).map_err(|_| Reason::Failed)?;
    }
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temporary_path)
        .map_err(|_| Reason::Failed)?;
    let write_result = file.write_all(&encoded).and_then(|()| file.sync_all());
    if write_result.is_err() {
        drop(file);
        let _ = fs::remove_file(&temporary_path);
        return Err(Reason::Failed);
    }
    drop(file);
    if fs::rename(&temporary_path, &final_path).is_err() {
        let _ = fs::remove_file(&temporary_path);
        return Err(Reason::Failed);
    }
    Ok(())
}

fn valid_catalog(catalog: &Catalog) -> bool {
    catalog.version == CATALOG_VERSION
        && catalog.assets.len() <= MAX_ASSETS
        && catalog.assets.iter().enumerate().all(|(index, asset)| {
            valid_sound_id(&asset.id)
                && (MIN_SOUND_BYTES..=MAX_SOUND_BYTES).contains(&asset.bytes)
                && asset.bytes % 2 == 0
                && parse_digest(&asset.sha256).is_some()
                && !catalog.assets[..index]
                    .iter()
                    .any(|prior| prior.id == asset.id)
        })
}

fn cleanup_orphan_blobs(root: &Path, catalog: &Catalog) {
    let blobs = root.join("blobs");
    let Ok(entries) = fs::read_dir(blobs) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !entry.file_type().is_ok_and(|kind| kind.is_file())
            || path.extension().is_none_or(|extension| extension != "pcm")
        {
            continue;
        }
        let Some(digest) = path.file_stem().and_then(|stem| stem.to_str()) else {
            continue;
        };
        if parse_digest(digest).is_some()
            && !catalog.assets.iter().any(|asset| asset.sha256 == digest)
        {
            let _ = fs::remove_file(path);
        }
    }
}

fn read_bounded(path: &Path, maximum: usize) -> Result<Vec<u8>, SoundStoreError> {
    let path_metadata = fs::symlink_metadata(path).map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            SoundStoreError::Missing
        } else {
            SoundStoreError::Io
        }
    })?;
    if !path_metadata.file_type().is_file() {
        return Err(SoundStoreError::Invalid);
    }
    let file = File::open(path).map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            SoundStoreError::Missing
        } else {
            SoundStoreError::Io
        }
    })?;
    let maximum_u64 = u64::try_from(maximum).map_err(|_| SoundStoreError::Invalid)?;
    if file.metadata().map_err(|_| SoundStoreError::Io)?.len() > maximum_u64 {
        return Err(SoundStoreError::Invalid);
    }
    let mut bytes = Vec::new();
    file.take(maximum_u64.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|_| SoundStoreError::Io)?;
    if bytes.len() > maximum {
        return Err(SoundStoreError::Invalid);
    }
    Ok(bytes)
}

fn blob_matches(path: &Path, expected_bytes: u32, expected_digest: &[u8; 32]) -> bool {
    let Ok(bytes) = read_bounded(path, usize::try_from(MAX_SOUND_BYTES).unwrap_or(usize::MAX))
    else {
        return false;
    };
    let actual_digest: [u8; 32] = Sha256::digest(&bytes).into();
    bytes.len() == usize::try_from(expected_bytes).unwrap_or(usize::MAX)
        && actual_digest == *expected_digest
}

fn blob_path(root: &Path, digest: &str) -> PathBuf {
    root.join("blobs").join(format!("{digest}.pcm"))
}

fn valid_command_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= MAX_COMMAND_ID_BYTES && !id.chars().any(char::is_control)
}

fn valid_sound_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_SOUND_ID_BYTES
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}

fn parse_digest(text: &str) -> Option<[u8; 32]> {
    if text.len() != 64
        || !text
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        return None;
    }
    let mut digest = [0_u8; 32];
    for (index, byte) in digest.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&text[index * 2..index * 2 + 2], 16).ok()?;
    }
    Some(digest)
}

fn digest_hex(bytes: &[u8]) -> String {
    hex_digest(&Sha256::digest(bytes))
}

fn hex_digest(digest: &[u8]) -> String {
    let mut text = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(text, "{byte:02x}");
    }
    text
}

#[cfg(test)]
#[path = "../../../crates/simulator/tests/support/sound_store_tests.rs"]
mod tests;
