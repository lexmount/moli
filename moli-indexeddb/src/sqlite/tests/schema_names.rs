use super::*;
use crate::IndexedDbName;

struct Directory(std::path::PathBuf);
impl Directory {
    fn new() -> Self {
        let mut token = [0; 16];
        moli_crypto::fill_secure_random(&mut token).unwrap();
        let directory = Self(std::env::temp_dir().join(format!(
            "moli-idb-schema-names-{}",
            moli_crypto::sha256_hex(token)
        )));
        std::fs::create_dir(&directory.0).unwrap();
        directory
    }
    fn path(&self) -> std::path::PathBuf {
        self.0.join("database.sqlite")
    }
}
impl Drop for Directory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn lossless_store_and_index_names_preserve_separate_records_across_disk_restart() {
    let directory = Directory::new();
    let names = [
        vec![],
        vec![0],
        vec![0xd800],
        vec![0xd801],
        vec![0xdc00],
        vec![0xfffd],
        vec![0xdc00, 0xd800],
        vec![0xd83d, 0xde00],
        vec![0xe000],
    ]
    .into_iter()
    .map(IndexedDbName::from_utf16)
    .collect::<Vec<_>>();
    let connection = moli_sqlite::open_disk(
        &directory.path(),
        moli_sqlite::OpenMode::Create,
        Default::default(),
    )
    .unwrap();
    let mut database = Database::create(connection, identity()).unwrap();
    database
        .begin(TX, TransactionMode::VersionChange, BTreeSet::new(), Some(1))
        .unwrap();
    for (ordinal, name) in names.iter().enumerate() {
        database
            .create_object_store(
                TX,
                database.allocate_store_id().unwrap(),
                name,
                ObjectStoreOptions {
                    auto_increment: true,
                    ..Default::default()
                },
            )
            .unwrap();
        for index in &names {
            database
                .create_index(
                    TX,
                    database.lookup_store_id(name).unwrap(),
                    database.allocate_index_id().unwrap(),
                    index,
                    IndexOptions {
                        key_path: KeyPath::String("label".into()),
                        unique: true,
                        multi_entry: false,
                    },
                )
                .unwrap();
        }
        database
            .write(
                TX,
                database.lookup_store_id(name).unwrap(),
                RecordWrite {
                    key: None,
                    value: vec![ordinal as u8].into(),
                    indexes: names
                        .iter()
                        .map(|index_name| IndexKeys {
                            index: database
                                .lookup_index_id(
                                    database.lookup_store_id(name).unwrap(),
                                    index_name,
                                )
                                .unwrap(),
                            keys: vec![(ordinal as i64).into()],
                        })
                        .collect(),
                    add_only: true,
                    quota: None,
                },
            )
            .unwrap();
    }
    let original = database.commit(TX).unwrap();
    database.close().unwrap();
    let connection = moli_sqlite::open_disk(
        &directory.path(),
        moli_sqlite::OpenMode::Existing,
        Default::default(),
    )
    .unwrap();
    let mut database = Database::open(connection, identity()).unwrap();
    assert_eq!(database.committed(), &original);
    database
        .begin(
            TX,
            TransactionMode::ReadOnly,
            names
                .iter()
                .cloned()
                .map(|name: crate::IndexedDbName| database.lookup_store_id(name).unwrap())
                .collect(),
            None,
        )
        .unwrap();
    for (ordinal, name) in names.iter().enumerate() {
        for index in &names {
            let entries = database
                .query(
                    TX,
                    database.lookup_store_id(name).unwrap(),
                    &Query {
                        source: QuerySource::Index(
                            database
                                .lookup_index_id(
                                    database.lookup_store_id(name).unwrap(),
                                    index.clone(),
                                )
                                .unwrap(),
                        ),
                        ..Default::default()
                    },
                )
                .unwrap();
            assert_eq!(entries.len(), 1);
            assert_eq!(entries[0].key, (ordinal as i64).into());
            assert_eq!(
                entries[0].value.as_ref().unwrap().wire_bytes(),
                &[ordinal as u8]
            );
        }
    }
    database.commit(TX).unwrap();
    database
        .begin(TX, TransactionMode::VersionChange, BTreeSet::new(), Some(2))
        .unwrap();
    for (ordinal, name) in names.iter().enumerate() {
        let temporary = format!("temporary-{ordinal}");
        database
            .rename_object_store(
                TX,
                database.lookup_store_id(name).unwrap(),
                temporary.as_str(),
            )
            .unwrap();
        database
            .rename_index(
                TX,
                database.lookup_store_id(temporary.as_str()).unwrap(),
                database
                    .lookup_index_id(database.lookup_store_id(temporary.as_str()).unwrap(), name)
                    .unwrap(),
                "temporary-index",
            )
            .unwrap();
    }
    database.abort(TX).unwrap();
    assert_eq!(database.committed(), &original);
    database.close().unwrap();
}
