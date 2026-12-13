//! Disk staging, recovery, and catalog-integrity regression scenarios.
//!
//! Source baseline: Chromium `a03603fe9af6`, primarily
//! `file_system_access_file_writer_impl_browsertest.cc`,
//! `obfuscated_file_util_unittest.cc`, and
//! `sandbox_directory_database_unittest.cc`.

pub mod common;

use std::{
    fs,
    sync::{Arc, Barrier},
    thread,
};

use common::{TempRoot, directory_entries, file_text};
use moli_opfs::{Opfs, OpfsBucketKey, OpfsError, SyncAccessMode, WritableCommand, WritableMode};

fn disk_bucket(name: &str) -> OpfsBucketKey {
    OpfsBucketKey::new(format!("test:disk:{name}")).unwrap()
}

#[test]
fn disk_writable_keeps_the_target_old_until_swap_promotion() {
    // Chromium: ContentsWrittenToSwapFileFirst and WriterDestroyedAfterClose.
    let temp = TempRoot::new("disk-swap-promotion");
    let opfs = Opfs::on_disk(temp.path()).unwrap();
    let bucket = disk_bucket("swap-promotion");
    let root = opfs.ensure_root(&bucket).unwrap();
    let file = opfs.get_file(&bucket, &root, "file", true).unwrap();
    opfs.write_file(&bucket, &file, b"old contents", None)
        .unwrap();
    let bucket_directory = temp.only_bucket_directory();
    let staging_directory = bucket_directory.join("staging");
    let writer = opfs
        .create_writable(&bucket, &file, false, WritableMode::Siloed)
        .unwrap();

    opfs.writable_command(
        writer,
        WritableCommand::Write {
            data: b"new contents".to_vec(),
            position: None,
        },
        None,
    )
    .unwrap();
    assert_eq!(file_text(&opfs, &bucket, &file), "old contents");
    assert_eq!(directory_entries(&staging_directory).len(), 1);

    opfs.close_writable(writer, None).unwrap();
    assert_eq!(file_text(&opfs, &bucket, &file), "new contents");
    assert!(directory_entries(&staging_directory).is_empty());
    assert_eq!(
        directory_entries(&bucket_directory.join("contents")).len(),
        1
    );

    drop(opfs);
    let reopened = Opfs::on_disk(temp.path()).unwrap();
    assert_eq!(file_text(&reopened, &bucket, &file), "new contents");
}

#[test]
fn restart_leaves_orphans_alone_and_writers_do_not_reuse_stale_stages() {
    let temp = TempRoot::new("disk-orphan-gc");
    let bucket = disk_bucket("orphan-gc");
    let file;
    let bucket_directory;
    {
        let opfs = Opfs::on_disk(temp.path()).unwrap();
        let root = opfs.ensure_root(&bucket).unwrap();
        file = opfs.get_file(&bucket, &root, "file", true).unwrap();
        opfs.write_file(&bucket, &file, b"kept", None).unwrap();
        bucket_directory = temp.only_bucket_directory();
    }

    let staging_directory = bucket_directory.join("staging");
    fs::create_dir(&staging_directory).unwrap();
    let stale = staging_directory.join("writer-0000000000000001.stage");
    fs::write(&stale, b"unfinished").unwrap();
    let orphan_content = bucket_directory
        .join("contents")
        .join("ffffffffffffffff.bin");
    fs::write(&orphan_content, b"orphan").unwrap();

    let reopened = Opfs::on_disk(temp.path()).unwrap();
    assert_eq!(file_text(&reopened, &bucket, &file), "kept");
    let writer = reopened
        .create_writable(&bucket, &file, false, WritableMode::Exclusive)
        .unwrap();
    reopened.abort_writable(writer).unwrap();
    assert_eq!(fs::read(&stale).unwrap(), b"unfinished");
    assert_eq!(fs::read(&orphan_content).unwrap(), b"orphan");
    reopened.clear_bucket(&bucket).unwrap();
    assert!(!stale.exists());
    assert!(!orphan_content.exists());
}

#[test]
fn missing_content_fails_only_the_accessed_file() {
    let temp = TempRoot::new("missing-content");
    let key = disk_bucket("missing-content");
    let opfs = Opfs::on_disk(temp.path()).unwrap();
    let root = opfs.ensure_root(&key).unwrap();
    let broken = opfs.get_file(&key, &root, "missing", true).unwrap();
    let contents = temp.only_bucket_directory().join("contents");
    let path = directory_entries(&contents).pop().unwrap();
    let healthy = opfs.get_file(&key, &root, "healthy", true).unwrap();
    opfs.write_file(&key, &healthy, b"kept", None).unwrap();
    drop(opfs);
    fs::remove_file(&path).unwrap();

    let opfs = Opfs::on_disk(temp.path()).unwrap();
    assert_eq!(opfs.ensure_root(&key).unwrap(), root);
    assert!(opfs.read_file(&key, &broken).is_err());
    assert!(
        opfs.create_writable(&key, &broken, true, WritableMode::Exclusive)
            .is_err()
    );
    assert!(
        opfs.create_sync_access_handle(&key, &broken, SyncAccessMode::ReadOnly)
            .is_err()
    );
    fs::create_dir(&path).unwrap();
    assert!(matches!(
        opfs.read_file(&key, &broken),
        Err(OpfsError::InvalidState)
    ));
    fs::remove_dir(&path).unwrap();
    assert_eq!(file_text(&opfs, &key, &healthy), "kept");
    opfs.remove_entry(&key, &healthy, false).unwrap();
    fs::remove_dir(&contents).unwrap();
    let writer = opfs
        .create_writable(&key, &broken, false, WritableMode::Exclusive)
        .unwrap();
    opfs.close_writable(writer, None).unwrap();
    assert_eq!(file_text(&opfs, &key, &broken), "");
}

#[test]
fn referenced_backing_size_mismatch_updates_usage_only_on_access() {
    let temp = TempRoot::new("disk-backing-size");
    let bucket = disk_bucket("backing-size");
    let bucket_directory;
    {
        let opfs = Opfs::on_disk(temp.path()).unwrap();
        let root = opfs.ensure_root(&bucket).unwrap();
        let file = opfs.get_file(&bucket, &root, "file", true).unwrap();
        opfs.write_file(&bucket, &file, b"expected size", None)
            .unwrap();
        bucket_directory = temp.only_bucket_directory();
    }

    let contents = directory_entries(&bucket_directory.join("contents"));
    assert_eq!(contents.len(), 1);
    fs::write(&contents[0], b"x").unwrap();
    let reopened = Opfs::on_disk(temp.path()).unwrap();
    let root = reopened.ensure_root(&bucket).unwrap();
    let file = reopened.get_file(&bucket, &root, "file", false).unwrap();
    assert_eq!(reopened.usage(&bucket).unwrap(), 13 + 146 + 8);
    assert_eq!(reopened.read_file(&bucket, &file).unwrap().bytes, b"x");
    assert_eq!(reopened.usage(&bucket).unwrap(), 1 + 146 + 8);
}

#[test]
fn equal_length_overwrite_invalidates_a_snapshot_even_with_identical_disk_times() {
    use std::time::{Duration, UNIX_EPOCH};

    let temp = TempRoot::new("disk-snapshot-time");
    let key = disk_bucket("snapshot-time");
    let opfs = Opfs::on_disk(temp.path()).unwrap();
    let root = opfs.ensure_root(&key).unwrap();
    let file = opfs.get_file(&key, &root, "before", true).unwrap();
    opfs.write_file(&key, &file, b"old", None).unwrap();
    let contents = temp.only_bucket_directory().join("contents");
    let backing = directory_entries(&contents).pop().unwrap();
    let stamp = 1_600_000_000_000;
    let set_time = || {
        fs::File::options()
            .write(true)
            .open(&backing)
            .unwrap()
            .set_modified(UNIX_EPOCH + Duration::from_millis(stamp))
            .unwrap();
    };
    set_time();
    let first = opfs.read_file(&key, &file).unwrap();
    assert_eq!(first.modified_ms, stamp);
    let handle = opfs
        .create_sync_access_handle(&key, &file, SyncAccessMode::Readwrite)
        .unwrap();
    opfs.sync_write(handle, b"new", None, None).unwrap();
    let live = opfs.read_file(&key, &file).unwrap();
    assert_eq!(live.bytes, b"new");
    assert_ne!(first.identity, live.identity);
    opfs.close_sync(handle, None).unwrap();
    set_time();
    let moved = opfs
        .move_entry(
            &key,
            &file,
            moli_opfs::EntryKind::File,
            &root,
            "after",
            None,
        )
        .unwrap();
    assert!(!opfs.release_idle(Duration::ZERO));
    let after = opfs.read_file(&key, &moved).unwrap();
    assert_eq!(after.modified_ms, first.modified_ms);
    assert_eq!(after.identity, live.identity);
    assert!(matches!(
        opfs.validate_file_snapshot(&key, &moved, first.identity),
        Err(OpfsError::NotFound(_))
    ));
}

#[test]
fn old_bucket_directory_is_ignored_and_left_intact() {
    let temp = TempRoot::new("disk-old-layout");
    let key = disk_bucket("old-layout");
    let opfs = Opfs::on_disk(temp.path()).unwrap();
    let root = opfs.ensure_root(&key).unwrap();
    let file = opfs.get_file(&key, &root, "file", true).unwrap();
    opfs.write_file(&key, &file, b"previous", None).unwrap();
    drop(opfs);
    let dir = temp.only_bucket_directory();
    let old = temp.path().join(
        dir.file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .replacen("v3-", "v2-", 1),
    );
    fs::rename(dir, &old).unwrap();
    let opfs = Opfs::on_disk(temp.path()).unwrap();
    let current = opfs.ensure_root(&key).unwrap();
    assert!(opfs.read_directory(&key, &current).unwrap().is_empty());
    assert!(matches!(
        opfs.entry_kind(&key, &file),
        Err(OpfsError::NotFound(_))
    ));
    opfs.clear_bucket(&key).unwrap();
    assert_eq!(
        fs::read(&directory_entries(&old.join("contents"))[0]).unwrap(),
        b"previous"
    );
}

#[test]
fn unrecognized_catalog_is_preserved_and_can_be_retried() {
    let temp = TempRoot::new("disk-unknown");
    let key = disk_bucket("unknown");
    let opfs = Opfs::on_disk(temp.path()).unwrap();
    let root = opfs.ensure_root(&key).unwrap();
    let file = opfs.get_file(&key, &root, "f", true).unwrap();
    opfs.write_file(&key, &file, b"saved", None).unwrap();
    drop(opfs);

    let bucket = temp.only_bucket_directory();
    let path = bucket.join("catalog.sqlite");
    fs::create_dir(bucket.join("staging")).unwrap();
    let foreign = bucket.join("staging").join("unfinished");
    fs::write(&foreign, b"keep").unwrap();
    let set = |key, value: i32| {
        rusqlite::Connection::open(&path)
            .unwrap()
            .pragma_update(None, key, value)
            .unwrap();
    };
    let application: i32 = rusqlite::Connection::open(&path)
        .unwrap()
        .pragma_query_value(None, "application_id", |r| r.get(0))
        .unwrap();
    let opfs = Opfs::on_disk(temp.path()).unwrap();
    for (field, original) in [("application_id", application), ("user_version", 2)] {
        set(field, 1234);
        assert!(opfs.ensure_root(&key).is_err());
        assert_eq!(fs::read(&foreign).unwrap(), b"keep");
        set(field, original);
    }
    assert_eq!(file_text(&opfs, &key, &file), "saved");
}

#[test]
fn reopen_uses_the_recorded_usage_and_leaves_unreachable_nodes_alone() {
    let temp = TempRoot::new("disk-parent-cycle");
    let bucket = disk_bucket("parent-cycle");
    let opfs = Opfs::on_disk(temp.path()).unwrap();
    let root = opfs.ensure_root(&bucket).unwrap();
    let parent = opfs.get_directory(&bucket, &root, "parent", true).unwrap();
    opfs.get_directory(&bucket, &parent, "child", true).unwrap();
    let file = opfs.get_file(&bucket, &root, "healthy", true).unwrap();
    opfs.write_file(&bucket, &file, b"kept", None).unwrap();
    drop(opfs);

    let db =
        rusqlite::Connection::open(temp.only_bucket_directory().join("catalog.sqlite")).unwrap();
    db.execute_batch(
        "UPDATE nodes SET parent=(SELECT id FROM nodes WHERE name='child') WHERE name='parent';
         UPDATE catalog SET usage=12345;",
    )
    .unwrap();
    drop(db);
    let reopened = Opfs::on_disk(temp.path()).unwrap();
    assert_eq!(reopened.ensure_root(&bucket).unwrap(), root);
    assert_eq!(reopened.usage(&bucket).unwrap(), 12345);
    assert_eq!(file_text(&reopened, &bucket, &file), "kept");
}

#[test]
fn restart_recovers_an_unclosed_live_sync_backing() {
    let temp = TempRoot::new("disk-sync-recovery");
    let bucket = disk_bucket("sync-recovery");
    let file;
    let old_identity;
    {
        let opfs = Opfs::on_disk(temp.path()).unwrap();
        let root = opfs.ensure_root(&bucket).unwrap();
        file = opfs.get_file(&bucket, &root, "file", true).unwrap();
        opfs.write_file(&bucket, &file, b"abcd", None).unwrap();
        old_identity = opfs.read_file(&bucket, &file).unwrap().identity;
        let handle = opfs
            .create_sync_access_handle(&bucket, &file, SyncAccessMode::ReadwriteUnsafe)
            .unwrap();

        opfs.sync_write(handle, b"XY", Some(4), None).unwrap();
        assert_eq!(opfs.read_file(&bucket, &file).unwrap().bytes, b"abcdXY");
        // Dropping the backend models a process exiting without close()/flush().
    }

    let reopened = Opfs::on_disk(temp.path()).unwrap();
    assert!(reopened.ensure_root(&bucket).unwrap().is_root());
    assert!(matches!(
        reopened.validate_file_snapshot(&bucket, &file, old_identity),
        Err(OpfsError::NotFound(_))
    ));
    assert_eq!(reopened.read_file(&bucket, &file).unwrap().bytes, b"abcdXY");

    drop(reopened);
    let reopened_again = Opfs::on_disk(temp.path()).unwrap();
    assert_eq!(
        reopened_again.read_file(&bucket, &file).unwrap().bytes,
        b"abcdXY"
    );
}

#[test]
fn clean_sync_close_persists_catalog_without_flush() {
    let temp = TempRoot::new("disk-sync-clean-close");
    let bucket = disk_bucket("sync-clean-close");
    let file;
    {
        let opfs = Opfs::on_disk(temp.path()).unwrap();
        let root = opfs.ensure_root(&bucket).unwrap();
        file = opfs.get_file(&bucket, &root, "file", true).unwrap();
        let handle = opfs
            .create_sync_access_handle(&bucket, &file, SyncAccessMode::Readwrite)
            .unwrap();
        opfs.sync_write(handle, b"durable", Some(0), None).unwrap();
        opfs.close_sync(handle, None).unwrap();
    }

    let reopened = Opfs::on_disk(temp.path()).unwrap();
    assert_eq!(
        reopened.read_file(&bucket, &file).unwrap().bytes,
        b"durable"
    );
}

#[test]
fn unsafe_disk_handles_share_one_open_backing_until_last_close() {
    let temp = TempRoot::new("disk-sync-unsafe-shared");
    let bucket = disk_bucket("sync-unsafe-shared");
    let file;
    {
        let opfs = Opfs::on_disk(temp.path()).unwrap();
        let root = opfs.ensure_root(&bucket).unwrap();
        file = opfs.get_file(&bucket, &root, "file", true).unwrap();
        opfs.write_file(&bucket, &file, b"abcd", None).unwrap();
        let first = opfs
            .create_sync_access_handle(&bucket, &file, SyncAccessMode::ReadwriteUnsafe)
            .unwrap();
        let second = opfs
            .create_sync_access_handle(&bucket, &file, SyncAccessMode::ReadwriteUnsafe)
            .unwrap();

        opfs.sync_write(first, b"X", Some(0), None).unwrap();
        opfs.sync_write(second, b"Y", Some(3), None).unwrap();
        assert_eq!(opfs.sync_read(first, 4, Some(0)).unwrap(), b"XbcY");
        assert_eq!(opfs.read_file(&bucket, &file).unwrap().bytes, b"XbcY");

        opfs.close_sync(first, None).unwrap();
        opfs.flush_sync(second, None).unwrap();
        opfs.close_sync(second, None).unwrap();
    }

    let reopened = Opfs::on_disk(temp.path()).unwrap();
    assert_eq!(reopened.read_file(&bucket, &file).unwrap().bytes, b"XbcY");
}

#[test]
fn opening_unsafe_handles_without_mutation_does_not_create_recovery_work() {
    let temp = TempRoot::new("disk-sync-clean-open");
    let bucket = disk_bucket("sync-clean-open");
    let file;
    let identity;
    {
        let opfs = Opfs::on_disk(temp.path()).unwrap();
        let root = opfs.ensure_root(&bucket).unwrap();
        file = opfs.get_file(&bucket, &root, "file", true).unwrap();
        opfs.write_file(&bucket, &file, b"unchanged", None).unwrap();
        identity = opfs.read_file(&bucket, &file).unwrap().identity;

        let first = opfs
            .create_sync_access_handle(&bucket, &file, SyncAccessMode::ReadwriteUnsafe)
            .unwrap();
        let second = opfs
            .create_sync_access_handle(&bucket, &file, SyncAccessMode::ReadwriteUnsafe)
            .unwrap();
        opfs.flush_sync(first, None).unwrap();
        assert_eq!(opfs.sync_size(first).unwrap(), 9);
        assert_eq!(opfs.sync_read(second, 9, Some(0)).unwrap(), b"unchanged");
        // Drop without close to model a process exit after a read-only session.
    }

    let reopened = Opfs::on_disk(temp.path()).unwrap();
    reopened
        .validate_file_snapshot(&bucket, &file, identity)
        .unwrap();
    assert_eq!(
        reopened.read_file(&bucket, &file).unwrap().bytes,
        b"unchanged"
    );
}

#[test]
fn flushing_either_unsafe_handle_checkpoints_the_combined_live_version() {
    let temp = TempRoot::new("disk-sync-shared-flush");
    let bucket = disk_bucket("sync-shared-flush");
    let file;
    let flushed_identity;
    {
        let opfs = Opfs::on_disk(temp.path()).unwrap();
        let root = opfs.ensure_root(&bucket).unwrap();
        file = opfs.get_file(&bucket, &root, "file", true).unwrap();
        opfs.write_file(&bucket, &file, b"abcd", None).unwrap();
        let first = opfs
            .create_sync_access_handle(&bucket, &file, SyncAccessMode::ReadwriteUnsafe)
            .unwrap();
        let second = opfs
            .create_sync_access_handle(&bucket, &file, SyncAccessMode::ReadwriteUnsafe)
            .unwrap();

        opfs.sync_write(first, b"X", Some(0), None).unwrap();
        opfs.sync_truncate(second, 6, None).unwrap();
        opfs.sync_write(second, b"Z", Some(5), None).unwrap();
        flushed_identity = opfs.read_file(&bucket, &file).unwrap().identity;

        opfs.flush_sync(first, None).unwrap();
        assert_eq!(opfs.sync_read(second, 6, Some(0)).unwrap(), b"Xbcd\0Z");
    }

    let reopened = Opfs::on_disk(temp.path()).unwrap();
    assert_eq!(
        reopened.read_file(&bucket, &file).unwrap().bytes,
        b"Xbcd\0Z"
    );
    reopened
        .validate_file_snapshot(&bucket, &file, flushed_identity)
        .unwrap();
}

#[test]
fn peer_mutation_after_flush_persists_on_last_close() {
    let temp = TempRoot::new("disk-sync-rearm-after-flush");
    let bucket = disk_bucket("sync-rearm-after-flush");
    let file;
    let flushed_identity;
    let final_identity;
    {
        let opfs = Opfs::on_disk(temp.path()).unwrap();
        let root = opfs.ensure_root(&bucket).unwrap();
        file = opfs.get_file(&bucket, &root, "file", true).unwrap();
        opfs.write_file(&bucket, &file, b"abcd", None).unwrap();
        let first = opfs
            .create_sync_access_handle(&bucket, &file, SyncAccessMode::ReadwriteUnsafe)
            .unwrap();
        let second = opfs
            .create_sync_access_handle(&bucket, &file, SyncAccessMode::ReadwriteUnsafe)
            .unwrap();

        opfs.sync_write(first, b"X", Some(0), None).unwrap();
        opfs.flush_sync(first, None).unwrap();
        flushed_identity = opfs.read_file(&bucket, &file).unwrap().identity;

        opfs.sync_write(second, b"Y", Some(1), None).unwrap();
        final_identity = opfs.read_file(&bucket, &file).unwrap().identity;
        assert_ne!(flushed_identity, final_identity);
        opfs.close_sync(first, None).unwrap();
        opfs.close_sync(second, None).unwrap();
    }

    let reopened = Opfs::on_disk(temp.path()).unwrap();
    assert_eq!(reopened.read_file(&bucket, &file).unwrap().bytes, b"XYcd");
    reopened
        .validate_file_snapshot(&bucket, &file, final_identity)
        .unwrap();
    assert!(matches!(
        reopened.validate_file_snapshot(&bucket, &file, flushed_identity),
        Err(OpfsError::NotFound(_))
    ));
}

#[test]
fn crash_recovery_never_resurrects_an_intermediate_shared_snapshot() {
    let temp = TempRoot::new("disk-sync-snapshot-recovery");
    let bucket = disk_bucket("sync-snapshot-recovery");
    let file;
    let intermediate_identity;
    let final_unflushed_identity;
    {
        let opfs = Opfs::on_disk(temp.path()).unwrap();
        let root = opfs.ensure_root(&bucket).unwrap();
        file = opfs.get_file(&bucket, &root, "file", true).unwrap();
        opfs.write_file(&bucket, &file, b"abcd", None).unwrap();
        let first = opfs
            .create_sync_access_handle(&bucket, &file, SyncAccessMode::ReadwriteUnsafe)
            .unwrap();
        let second = opfs
            .create_sync_access_handle(&bucket, &file, SyncAccessMode::ReadwriteUnsafe)
            .unwrap();

        opfs.sync_write(first, b"X", Some(0), None).unwrap();
        intermediate_identity = opfs.read_file(&bucket, &file).unwrap().identity;
        opfs.sync_write(second, b"Y", Some(1), None).unwrap();
        final_unflushed_identity = opfs.read_file(&bucket, &file).unwrap().identity;
        assert_ne!(intermediate_identity, final_unflushed_identity);
        // Neither uncheckpointed identity may become valid after crash recovery.
    }

    let reopened = Opfs::on_disk(temp.path()).unwrap();
    assert_eq!(reopened.read_file(&bucket, &file).unwrap().bytes, b"XYcd");
    for identity in [intermediate_identity, final_unflushed_identity] {
        assert!(matches!(
            reopened.validate_file_snapshot(&bucket, &file, identity),
            Err(OpfsError::NotFound(_))
        ));
    }
}

#[test]
fn concurrent_disk_unsafe_handles_merge_disjoint_writes() {
    const HANDLE_COUNT: usize = 8;
    const BYTES_PER_HANDLE: usize = 4;

    let temp = TempRoot::new("disk-sync-concurrent-shared");
    let opfs = Opfs::on_disk(temp.path()).unwrap();
    let bucket = disk_bucket("sync-concurrent-shared");
    let root = opfs.ensure_root(&bucket).unwrap();
    let file = opfs.get_file(&bucket, &root, "file", true).unwrap();
    let all_open = Arc::new(Barrier::new(HANDLE_COUNT + 1));
    let start_writes = Arc::new(Barrier::new(HANDLE_COUNT + 1));
    let all_written = Arc::new(Barrier::new(HANDLE_COUNT + 1));
    let start_close = Arc::new(Barrier::new(HANDLE_COUNT + 1));

    let threads = (0..HANDLE_COUNT)
        .map(|index| {
            let opfs = opfs.clone();
            let bucket = bucket.clone();
            let file = file.clone();
            let all_open = all_open.clone();
            let start_writes = start_writes.clone();
            let all_written = all_written.clone();
            let start_close = start_close.clone();
            thread::spawn(move || {
                let handle = opfs
                    .create_sync_access_handle(&bucket, &file, SyncAccessMode::ReadwriteUnsafe)
                    .unwrap();
                all_open.wait();
                start_writes.wait();
                let bytes = vec![b'A' + u8::try_from(index).unwrap(); BYTES_PER_HANDLE];
                assert_eq!(
                    opfs.sync_write(
                        handle,
                        &bytes,
                        Some(u64::try_from(index * BYTES_PER_HANDLE).unwrap()),
                        None,
                    )
                    .unwrap(),
                    BYTES_PER_HANDLE
                );
                all_written.wait();
                start_close.wait();
                opfs.close_sync(handle, None).unwrap();
            })
        })
        .collect::<Vec<_>>();

    all_open.wait();
    start_writes.wait();
    all_written.wait();
    start_close.wait();
    for thread in threads {
        thread.join().unwrap();
    }

    let expected = (0..HANDLE_COUNT)
        .flat_map(|index| {
            std::iter::repeat_n(b'A' + u8::try_from(index).unwrap(), BYTES_PER_HANDLE)
        })
        .collect::<Vec<_>>();
    assert_eq!(opfs.read_file(&bucket, &file).unwrap().bytes, expected);
    drop(opfs);
    let reopened = Opfs::on_disk(temp.path()).unwrap();
    assert_eq!(reopened.read_file(&bucket, &file).unwrap().bytes, expected);
}
