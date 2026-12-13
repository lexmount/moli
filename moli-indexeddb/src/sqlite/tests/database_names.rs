use super::*;
use crate::IndexedDbName;

#[test]
fn database_name_codec_preserves_code_units_and_rejects_malformed_payloads() {
    for units in [
        vec![],
        vec![0],
        vec![0xd800],
        vec![0xd801],
        vec![0xfffd],
        vec![0xd800, 0xdc00],
        vec![0xdc00, 0xd800],
        vec![0xd800, 0],
    ] {
        let name = IndexedDbName::from_utf16(units.clone());
        let bytes = names::encode(&name).unwrap();
        assert_eq!(names::decode(&bytes).unwrap().as_utf16(), units);
        let mut database = Database::create(
            moli_sqlite::open_private_memory(Default::default()).unwrap(),
            DatabaseIdentity {
                name: name.clone(),
                ..identity()
            },
        )
        .unwrap();
        database
            .begin(TX, TransactionMode::VersionChange, BTreeSet::new(), Some(1))
            .unwrap();
        database.commit(TX).unwrap();
        assert_eq!(database.committed().name, name);
        let stored: Vec<u8> = database
            .connection
            .query_row("SELECT name FROM database_metadata", [], |row| row.get(0))
            .unwrap();
        assert_eq!(stored, bytes);
    }
    assert!(names::decode(&[0xd8]).is_err());
}
