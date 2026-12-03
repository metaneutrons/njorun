//! Host tests for the real firmware asset store.

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::{
    AssetFormat, AssetKind, Catalog, SoundStoreError, SoundTransfer, load_catalog, read_sound,
};

const NOW: u64 = 1_800_000_000;
const RESERVE_BYTES: u64 = 65_536;
const FREE_BYTES: u64 = 2_000_000;

struct TempRoot(PathBuf);

impl TempRoot {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let root = std::env::temp_dir().join(format!(
            "njorun-sound-store-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&root).unwrap();
        Self(root)
    }

    fn asset_root(&self) -> PathBuf {
        self.0.join("assets").join("v1")
    }
}

impl Drop for TempRoot {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn digest(bytes: &[u8]) -> String {
    let mut text = String::with_capacity(64);
    for byte in Sha256::digest(bytes) {
        use std::fmt::Write as _;
        write!(text, "{byte:02x}").unwrap();
    }
    text
}

fn command(command_id: &str, name: &str, value: Value) -> Value {
    let mut result = json!({
        "type": "command",
        "command_id": command_id,
        "name": name,
        "expires_at": NOW + 10,
    });
    result["value"] = value;
    result
}

fn send(store: &mut SoundTransfer, message: &Value) -> Value {
    store
        .handle(message, NOW, true, FREE_BYTES)
        .expect("valid command has a result")
}

fn succeeds(result: &Value) -> bool {
    result["type"] == "command_result" && result["ok"] == true
}

fn sound_begin(store: &mut SoundTransfer, command_id: &str, id: &str, bytes: &[u8]) -> Value {
    send(
        store,
        &command(
            command_id,
            "sound_begin",
            json!({
                "id": id,
                "bytes": bytes.len(),
                "sha256": digest(bytes),
            }),
        ),
    )
}

fn sound_chunk(
    store: &mut SoundTransfer,
    command_id: &str,
    id: &str,
    offset: u32,
    data: &[u8],
) -> Value {
    send(
        store,
        &command(
            command_id,
            "sound_chunk",
            json!({
                "id": id,
                "offset": offset,
                "data": STANDARD.encode(data),
            }),
        ),
    )
}

fn sound_commit(store: &mut SoundTransfer, command_id: &str, id: &str) -> Value {
    send(
        store,
        &command(command_id, "sound_commit", json!({"id": id})),
    )
}

fn upload(store: &mut SoundTransfer, id: &str, prefix: &str, bytes: &[u8]) -> Value {
    let begin_id = format!("{prefix}-begin");
    assert!(succeeds(&sound_begin(store, &begin_id, id, bytes)));
    for (index, chunk) in bytes.chunks(2_048).enumerate() {
        let offset = u32::try_from(index * 2_048).unwrap();
        assert!(succeeds(&sound_chunk(
            store,
            &format!("{prefix}-chunk-{index}"),
            id,
            offset,
            chunk,
        )));
    }
    sound_commit(store, &format!("{prefix}-commit"), id)
}

#[test]
fn upload_commits_a_versioned_catalog_and_read_verifies_blob_bytes() {
    let temp = TempRoot::new();
    let root = temp.asset_root();
    assert_eq!(load_catalog(&root), Ok(Catalog::default()));
    let bytes = [1, 0, 2, 0, 255, 127];
    let mut transfer = SoundTransfer::new(root.clone());
    assert!(succeeds(&send(
        &mut transfer,
        &command("status", "sound_status", json!({})),
    )));
    for (index, payload) in [json!([]), json!({"unexpected": true})]
        .into_iter()
        .enumerate()
    {
        let result = send(
            &mut transfer,
            &command(&format!("bad-status-{index}"), "sound_status", payload),
        );
        assert_eq!(result["reason"], "invalid");
    }
    assert!(succeeds(&upload(
        &mut transfer,
        "doorbell",
        "upload",
        &bytes
    )));

    let catalog = load_catalog(&root).unwrap();
    assert_eq!(catalog.version, 1);
    assert_eq!(catalog.assets.len(), 1);
    assert_eq!(catalog.assets[0].id, "doorbell");
    assert_eq!(catalog.assets[0].kind, AssetKind::Audio);
    assert_eq!(catalog.assets[0].format, AssetFormat::PcmS16le16000Mono);
    assert_eq!(catalog.assets[0].bytes, u32::try_from(bytes.len()).unwrap());
    assert_eq!(read_sound(&root, "doorbell"), Ok(bytes.to_vec()));

    let blob = root.join("blobs").join(format!("{}.pcm", digest(&bytes)));
    assert!(blob.is_file());
    fs::write(&blob, [9, 9, 9, 9, 9, 9]).unwrap();
    assert_eq!(read_sound(&root, "doorbell"), Err(SoundStoreError::Invalid));
}

#[test]
fn sequence_errors_abort_staging_and_duplicate_command_ids_do_not_repeat_work() {
    let temp = TempRoot::new();
    let root = temp.asset_root();
    let bytes = [1, 2, 3, 4];
    let mut transfer = SoundTransfer::new(root.clone());
    assert!(succeeds(&sound_begin(
        &mut transfer,
        "begin",
        "tone",
        &bytes
    )));
    assert!(!succeeds(&sound_chunk(
        &mut transfer,
        "wrong-offset",
        "tone",
        2,
        &bytes,
    )));
    assert!(!root.join("staging/tone.part").exists());
    assert!(!succeeds(&sound_commit(
        &mut transfer,
        "commit-without-begin",
        "tone"
    )));

    assert!(succeeds(&sound_begin(
        &mut transfer,
        "reused",
        "tone",
        &bytes
    )));
    let duplicate = send(
        &mut transfer,
        &command(
            "reused",
            "sound_begin",
            json!({"id":"other", "bytes":4, "sha256":digest(&bytes)}),
        ),
    );
    assert_eq!(duplicate["ok"], false);
    assert_eq!(duplicate["reason"], "duplicate");
    assert!(root.join("staging/tone.part").is_file());
}

#[test]
fn bad_digest_and_corrupt_replacement_never_change_the_old_catalog_asset() {
    let temp = TempRoot::new();
    let root = temp.asset_root();
    let old_bytes = [1, 0, 2, 0];
    let new_bytes = [3, 0, 4, 0];
    let mut transfer = SoundTransfer::new(root.clone());
    assert!(succeeds(&upload(
        &mut transfer,
        "doorbell",
        "old",
        &old_bytes
    )));
    let old_catalog = load_catalog(&root).unwrap();

    assert!(succeeds(&sound_begin(
        &mut transfer,
        "new-begin",
        "doorbell",
        &new_bytes
    )));
    let corrupted_bytes = [8, 0, 9, 0];
    assert!(succeeds(&sound_chunk(
        &mut transfer,
        "new-chunk",
        "doorbell",
        0,
        &corrupted_bytes,
    )));
    let result = sound_commit(&mut transfer, "new-commit", "doorbell");
    assert_eq!(result["ok"], false);
    assert_eq!(load_catalog(&root).unwrap(), old_catalog);
    assert_eq!(read_sound(&root, "doorbell"), Ok(old_bytes.to_vec()));
    assert!(!root.join("staging/doorbell.part").exists());

    let invalid = command(
        "bad-id",
        "sound_begin",
        json!({"id":"../outside", "bytes":4, "sha256":digest(&new_bytes)}),
    );
    let result = send(&mut transfer, &invalid);
    assert_eq!(result["reason"], "invalid");
    assert!(!temp.0.join("outside.part").exists());
}

#[test]
fn free_space_reserve_is_required_and_fresh_sessions_remove_stale_staging() {
    let temp = TempRoot::new();
    let root = temp.asset_root();
    let bytes = [1, 0];
    let mut transfer = SoundTransfer::new(root.clone());
    let too_little = transfer
        .handle(
            &command(
                "low-space",
                "sound_begin",
                json!({"id":"short", "bytes":2, "sha256":digest(&bytes)}),
            ),
            NOW,
            true,
            u64::from(2_u8) + RESERVE_BYTES - 1,
        )
        .unwrap();
    assert_eq!(too_little["ok"], false);
    assert!(!root.join("staging/short.part").exists());

    assert!(succeeds(&sound_begin(
        &mut transfer,
        "begin",
        "crash",
        &bytes
    )));
    assert!(succeeds(&sound_chunk(
        &mut transfer,
        "chunk",
        "crash",
        0,
        &bytes
    )));
    let partial = root.join("staging/crash.part");
    assert!(partial.is_file());
    drop(transfer);
    assert!(!partial.exists());

    fs::create_dir_all(root.join("staging")).unwrap();
    fs::write(root.join("staging/orphan.part"), [1, 0]).unwrap();
    let mut fresh = SoundTransfer::new(root.clone());
    assert!(!root.join("staging/orphan.part").exists());
    assert_eq!(
        send(
            &mut fresh,
            &command("no-resume", "sound_commit", json!({"id":"crash"}))
        )["ok"],
        false
    );
}

#[test]
fn unsupported_catalog_versions_and_unrecognized_files_are_left_untouched() {
    let temp = TempRoot::new();
    let root = temp.asset_root();
    fs::create_dir_all(root.join("staging")).unwrap();
    fs::create_dir_all(root.join("blobs")).unwrap();
    let catalog_path = root.join("catalog.json");
    let catalog = br#"{"version":2,"assets":[]}"#;
    fs::write(&catalog_path, catalog).unwrap();
    let partial = root.join("staging/unknown.part");
    let unrelated = root.join("staging/keep.tmp");
    fs::write(&partial, [1, 0]).unwrap();
    fs::write(&unrelated, [2, 0]).unwrap();

    let _transfer = SoundTransfer::new(root.clone());
    assert_eq!(load_catalog(&root), Err(SoundStoreError::Invalid));
    assert_eq!(fs::read(&catalog_path).unwrap(), catalog);
    assert!(partial.is_file());
    assert!(unrelated.is_file());
}

#[test]
fn asset_catalog_is_capped_and_delete_commits_before_blob_cleanup() {
    let temp = TempRoot::new();
    let root = temp.asset_root();
    let mut transfer = SoundTransfer::new(root.clone());
    for index in 0..32 {
        let id = format!("sound-{index:02}");
        let data = [u8::try_from(index).unwrap(), 0];
        assert!(succeeds(&upload(
            &mut transfer,
            &id,
            &format!("add-{index}"),
            &data
        )));
    }
    assert_eq!(load_catalog(&root).unwrap().assets.len(), 32);

    let too_many = send(
        &mut transfer,
        &command(
            "overflow",
            "sound_begin",
            json!({"id":"sound-32", "bytes":2, "sha256":digest(&[99, 0])}),
        ),
    );
    assert_eq!(too_many["ok"], false);
    assert_eq!(too_many["reason"], "failed");

    let deleted_hash = digest(&[0, 0]);
    let deleted = send(
        &mut transfer,
        &command("delete-first", "sound_delete", json!({"id":"sound-00"})),
    );
    assert!(succeeds(&deleted));
    assert_eq!(load_catalog(&root).unwrap().assets.len(), 31);
    assert!(
        !root
            .join("blobs")
            .join(format!("{deleted_hash}.pcm"))
            .exists()
    );
    assert_eq!(read_sound(&root, "sound-00"), Err(SoundStoreError::Missing));

    let new = send(
        &mut transfer,
        &command(
            "add-after-delete",
            "sound_begin",
            json!({"id":"sound-32", "bytes":2, "sha256":digest(&[99, 0])}),
        ),
    );
    assert!(succeeds(&new));
}
