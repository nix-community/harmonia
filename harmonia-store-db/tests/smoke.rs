// SPDX-FileCopyrightText: 2025 Jörg Thalheim
// SPDX-License-Identifier: MIT

//! Smoke tests for harmonia-store-db.
//!
//! These tests verify the schema and basic operations work correctly
//! using an in-memory database.

use std::collections::{BTreeMap, BTreeSet};

use harmonia_store_db::{Error, OpenMode, Result, StoreDb};
use harmonia_store_path::{StoreDir, StorePath, StorePathHash};
use harmonia_store_path_info::{NarHash, UnkeyedValidPathInfo};
use harmonia_utils_signature::Signature;

fn sd() -> StoreDir {
    StoreDir::default()
}

/// Create a `StorePath` from a name, hashing the name to produce a unique
/// hash part (like Hydra's test helper).
fn sp(name: &str) -> StorePath {
    let digest = harmonia_utils_hash::Algorithm::SHA256.digest(name);
    let sha = harmonia_utils_hash::Sha256::from_slice(&digest).unwrap();
    StorePath::from_hash(&sha, name.parse().unwrap())
}

/// A zero NarHash for tests.
fn zero_nar_hash() -> NarHash {
    NarHash::from_slice(&[0u8; 32]).unwrap()
}

fn test_sig() -> Signature {
    Signature::from_parts("test", &[0u8; 64]).unwrap()
}

fn empty_info() -> UnkeyedValidPathInfo {
    UnkeyedValidPathInfo {
        deriver: None,
        nar_hash: zero_nar_hash(),
        references: BTreeSet::new(),
        registration_time: None,
        nar_size: 0,
        ultimate: false,
        signatures: BTreeSet::new(),
        ca: None,
        store_dir: sd(),
    }
}

/// Verify schema creation and empty queries work.
#[test]
fn test_schema_creation() {
    let db = StoreDb::open_memory().unwrap();
    assert!(db.has_schema().unwrap());
    assert!(db.has_ca_schema().unwrap());
    assert_eq!(db.count_valid_paths().unwrap(), 0);
}

/// Verify path registration and query roundtrip.
#[test]
fn test_path_roundtrip() {
    let mut db = StoreDb::open_memory().unwrap();

    let path = sp("hello");
    let info = UnkeyedValidPathInfo {
        nar_size: 12345,
        ultimate: true,
        signatures: [test_sig()].into_iter().collect(),
        ..empty_info()
    };

    let id = db.register_valid_path(&sd(), &path, &info).unwrap();
    assert!(id > 0);

    let result = db.query_path_info(&sd(), &path).unwrap().unwrap();
    assert_eq!(result.path, path);
    assert_eq!(result.info.nar_size, 12345);
    assert!(result.info.ultimate);
    assert!(!result.info.signatures.is_empty());
}

/// `query_path_info_by_hash_part` must not return the lexicographic neighbour
/// when the requested hash is absent, and must include references on a hit.
#[test]
fn test_query_path_info_by_hash_part() {
    let mut db = StoreDb::open_memory().unwrap();

    let dep = sp("dep");
    let pkg = sp("hello");

    db.register_valid_path(
        &sd(),
        &dep,
        &UnkeyedValidPathInfo {
            nar_size: 1,
            ..empty_info()
        },
    )
    .unwrap();
    db.register_valid_path(
        &sd(),
        &pkg,
        &UnkeyedValidPathInfo {
            nar_size: 42,
            references: BTreeSet::from([dep.clone()]),
            ..empty_info()
        },
    )
    .unwrap();

    // Hit: exact hash part returns the row plus its references.
    let info = db
        .query_path_info_by_hash_part(&sd(), pkg.hash())
        .unwrap()
        .unwrap();
    assert_eq!(info.path, pkg);
    assert_eq!(info.info.nar_size, 42);
    assert!(info.info.references.contains(&dep));

    // Miss: a hash part that sorts before an existing entry must not leak it.
    let miss_hash = StorePathHash::new([0u8; 20]);
    let miss = db.query_path_info_by_hash_part(&sd(), &miss_hash).unwrap();
    assert!(miss.is_none());
}

/// A miss whose lexicographic successor has an unparseable column (e.g. a
/// `fixed:git:` CA we don't support) must be a miss, not an error.
#[test]
fn test_query_by_hash_part_miss_ignores_unparseable_neighbour() {
    let db = StoreDb::open_memory().unwrap();
    db.connection()
        .execute(
            "INSERT INTO ValidPaths (path, hash, registrationTime, ca) \
             VALUES (?, 'sha256:0000000000000000000000000000000000000000000000000000000000000000', 1, 'fixed:git:sha1:xyz')",
            [format!("{}", sd().display(&sp("git")))],
        )
        .unwrap();
    let miss_hash = StorePathHash::new([0u8; 20]);
    let miss = db.query_path_info_by_hash_part(&sd(), &miss_hash).unwrap();
    assert!(miss.is_none());
}

/// Verify reference graph operations.
#[test]
fn test_reference_graph() {
    let mut db = StoreDb::open_memory().unwrap();

    // Create a dependency chain: app -> lib -> glibc
    let glibc = sp("glibc");
    let lib = sp("mylib");
    let app = sp("myapp");

    db.register_valid_path(&sd(), &glibc, &empty_info())
        .unwrap();
    db.register_valid_path(
        &sd(),
        &lib,
        &UnkeyedValidPathInfo {
            references: BTreeSet::from([glibc.clone()]),
            ..empty_info()
        },
    )
    .unwrap();
    db.register_valid_path(
        &sd(),
        &app,
        &UnkeyedValidPathInfo {
            references: BTreeSet::from([lib.clone(), glibc.clone()]),
            ..empty_info()
        },
    )
    .unwrap();

    // Check forward references
    let app_refs = db.query_references(&sd(), &app).unwrap();
    assert_eq!(app_refs.len(), 2);
    assert!(app_refs.contains(&lib));
    assert!(app_refs.contains(&glibc));

    // Check reverse references (referrers)
    let glibc_referrers = db.query_referrers(&sd(), &glibc).unwrap();
    assert_eq!(glibc_referrers.len(), 2);
    assert!(glibc_referrers.contains(&lib));
    assert!(glibc_referrers.contains(&app));
}

/// Verify derivation output tracking.
#[test]
fn test_derivation_outputs() {
    let mut db = StoreDb::open_memory().unwrap();

    let drv = sp("hello.drv");
    let out = sp("hello");
    let out_name: harmonia_store_derivation::derived_path::OutputName = "out".parse().unwrap();

    db.register_valid_path(&sd(), &drv, &empty_info()).unwrap();
    db.register_valid_path(
        &sd(),
        &out,
        &UnkeyedValidPathInfo {
            deriver: Some(drv.clone()),
            ..empty_info()
        },
    )
    .unwrap();
    db.register_derivation_output(&sd(), &drv, &out_name, &out)
        .unwrap();

    // Query outputs from derivation
    let outputs = db.query_derivation_outputs(&sd(), &drv).unwrap();
    assert_eq!(outputs.len(), 1);
    assert_eq!(outputs[0].output_id.as_ref(), "out");
    assert_eq!(outputs[0].path, out);

    // Query derivers from output
    let derivers = db.query_valid_derivers(&sd(), &out).unwrap();
    assert_eq!(derivers, vec![drv]);
}

/// Verify CA realisations roundtrip through the BuildTraceV3 table.
#[test]
fn test_realisation_roundtrip() {
    let db = StoreDb::open_memory().unwrap();

    let drv_path = sp("hello.drv");
    let out_path = sp("hello");
    let output_name: harmonia_store_derivation::derived_path::OutputName = "out".parse().unwrap();

    assert!(
        db.query_realisation(&sd(), &drv_path, &output_name)
            .unwrap()
            .is_none()
    );

    let realisation = harmonia_store_derivation::realisation::Realisation {
        key: harmonia_store_derivation::realisation::DrvOutput {
            drv_path: drv_path.clone(),
            output_name: output_name.clone(),
        },
        value: harmonia_store_derivation::realisation::UnkeyedRealisation {
            out_path: out_path.clone(),
            signatures: [test_sig()].into_iter().collect(),
        },
    };
    db.register_realisation(&sd(), &realisation).unwrap();

    let r = db
        .query_realisation(&sd(), &drv_path, &output_name)
        .unwrap()
        .unwrap();
    assert_eq!(r.realisation.key.drv_path, drv_path);
    assert_eq!(r.realisation.key.output_name.as_ref(), "out");
    assert_eq!(r.realisation.value.out_path, out_path);
    assert_eq!(r.realisation.value.signatures.len(), 1);

    let dev_name: harmonia_store_derivation::derived_path::OutputName = "dev".parse().unwrap();
    assert!(
        db.query_realisation(&sd(), &drv_path, &dev_name)
            .unwrap()
            .is_none()
    );
}

/// Nix stores `drvPath` as a base path but `outputPath` as a full path
/// (with `/nix/store/` prefix) in `BuildTraceV3`. Verify we can read
/// realisations written that way.
#[test]
fn test_realisation_nix_compat() {
    let db = StoreDb::open_memory().unwrap();

    let drv_path = sp("hello.drv");
    let out_path = sp("hello");
    let output_name: harmonia_store_derivation::derived_path::OutputName = "out".parse().unwrap();

    // Simulate what Nix C++ does: base path for drvPath, full path for outputPath.
    db.connection().execute(
        "INSERT INTO BuildTraceV3 (drvPath, outputName, outputPath, signatures) VALUES (?1, ?2, ?3, ?4)",
        rusqlite::params![
            drv_path.to_string(),
            "out",
            format!("{}/{}", sd(), out_path),
            "test:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
        ],
    ).unwrap();

    let r = db
        .query_realisation(&sd(), &drv_path, &output_name)
        .unwrap()
        .unwrap();
    assert_eq!(r.realisation.key.drv_path, drv_path);
    assert_eq!(r.realisation.value.out_path, out_path);
}

/// Verify path invalidation cascades correctly.
#[test]
fn test_invalidation_cascade() {
    let mut db = StoreDb::open_memory().unwrap();

    let dep = sp("dep");
    let main = sp("main");

    db.register_valid_path(&sd(), &dep, &empty_info()).unwrap();
    db.register_valid_path(
        &sd(),
        &main,
        &UnkeyedValidPathInfo {
            references: BTreeSet::from([dep.clone()]),
            ..empty_info()
        },
    )
    .unwrap();

    // Add self-reference
    db.add_reference(&sd(), &main, &main).unwrap();

    // Invalidate main - should work despite self-reference (trigger handles it)
    assert!(db.invalidate_path(&sd(), &main).unwrap());
    assert!(!db.is_valid_path(&sd(), &main).unwrap());

    // dep should still exist
    assert!(db.is_valid_path(&sd(), &dep).unwrap());
}

/// `Signature` only holds Ed25519, `sigs` has the others too.
#[test]
fn test_unknown_signatures_are_kept_raw() {
    let mut db = StoreDb::open_memory().unwrap();
    let sigs = format!("new:ml-dsa-65:AAAA {}", test_sig());

    let path = sp("hello");
    db.register_valid_path(&sd(), &path, &empty_info()).unwrap();
    db.update_signatures(&sd(), &path, &sigs).unwrap();
    let found = db.query_path_info(&sd(), &path).unwrap().unwrap();
    assert_eq!(found.sigs.as_ref(), Some(&sigs));
    assert_eq!(found.info.signatures, BTreeSet::from([test_sig()]));

    let drv = sp("hello.drv");
    db.connection()
        .execute(
            "INSERT INTO BuildTraceV3 (drvPath, outputName, outputPath, signatures) \
             VALUES (?1, 'out', ?2, ?3)",
            rusqlite::params![drv.to_string(), sd().display(&path).to_string(), sigs],
        )
        .unwrap();
    let found = db
        .query_realisation(&sd(), &drv, &"out".parse().unwrap())
        .unwrap()
        .unwrap();
    assert_eq!(found.sigs, Some(sigs));
    assert_eq!(
        found.realisation.value.signatures,
        BTreeSet::from([test_sig()])
    );
}

/// Skipping the path would make an incomplete result look complete.
#[test]
fn test_malformed_store_path_is_an_error() {
    let mut db = StoreDb::open_memory().unwrap();
    let good = sp("good");
    let id = db.register_valid_path(&sd(), &good, &empty_info()).unwrap();
    let bad = id + 1;
    db.connection()
        .execute_batch(&format!(
            "INSERT INTO ValidPaths (id, path, hash, registrationTime) \
             VALUES ({bad}, '/nix/store/bad', '', 1); \
             INSERT INTO Refs VALUES ({id}, {bad}), ({bad}, {id}); \
             INSERT INTO DerivationOutputs VALUES ({bad}, 'out', '{}');",
            sd().display(&good)
        ))
        .unwrap();

    fn assert_invalid<T: std::fmt::Debug>(what: &str, result: Result<T>) {
        assert!(
            matches!(&result, Err(Error::InvalidStorePath(e)) if e.contains("/nix/store/bad")),
            "{what}: {result:?}"
        );
    }
    assert_invalid("path info", db.query_path_info(&sd(), &good));
    assert_invalid("references", db.query_references(&sd(), &good));
    assert_invalid("referrers", db.query_referrers(&sd(), &good));
    assert_invalid("derivers", db.query_valid_derivers(&sd(), &good));
    assert_invalid("all paths", db.query_all_valid_paths(&sd()));
}

/// A failed lookup must not look like a path that is not valid.
#[test]
fn test_is_valid_path_reports_database_errors() {
    let db = StoreDb::open_memory().unwrap();
    // The query can be prepared, but abs() overflows when it runs.
    db.connection()
        .execute_batch(
            "DROP TABLE ValidPaths; \
             CREATE VIEW ValidPaths AS SELECT abs(-9223372036854775808) AS path;",
        )
        .unwrap();
    assert!(db.is_valid_path(&sd(), &sp("hello")).is_err());
}

/// Cycles, self references, repeated roots and roots that are not valid.
#[test]
fn test_query_closure() {
    let mut db = StoreDb::open_memory().unwrap();
    let [app, lib, unrelated, missing] = ["app", "lib", "unrelated", "missing"].map(sp);
    for path in [&app, &lib, &unrelated] {
        db.register_valid_path(&sd(), path, &empty_info()).unwrap();
    }
    for (referrer, reference) in [(&app, &app), (&app, &lib), (&lib, &app), (&unrelated, &lib)] {
        db.add_reference(&sd(), referrer, reference).unwrap();
    }
    let info = |path| db.query_path_info(&sd(), path).unwrap();
    let expected = BTreeMap::from([
        (app.clone(), info(&app)),
        (lib.clone(), info(&lib)),
        (missing.clone(), None),
    ]);

    let roots = [app.clone(), missing, app];
    assert_eq!(db.query_closure(&sd(), roots.clone()).unwrap(), expected);

    let transaction = db.connection().unchecked_transaction().unwrap();
    assert_eq!(db.query_closure(&sd(), roots).unwrap(), expected);
    transaction.commit().unwrap();
}

/// An open transaction would keep the connection on an old state.
#[test]
fn test_query_closure_ends_transaction_on_failure() {
    let db = StoreDb::open_memory().unwrap();

    let panicking = std::iter::from_fn(|| panic!("no more roots"));
    let query = std::panic::AssertUnwindSafe(|| db.query_closure(&sd(), panicking));
    assert!(std::panic::catch_unwind(query).is_err());
    assert!(db.connection().is_autocommit());

    db.connection()
        .execute_batch("DROP TABLE ValidPaths")
        .unwrap();
    assert!(db.query_closure(&sd(), [sp("app")]).is_err());
    assert!(db.connection().is_autocommit());
}

/// Another connection changes all paths between the queries of the closure.
#[test]
fn test_query_closure_is_one_snapshot() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("db.sqlite");
    let mut writer = StoreDb::open(&file, OpenMode::Create).unwrap();
    writer.create_schema().unwrap();
    let [app, lib] = ["app", "lib"].map(sp);
    for path in [&app, &lib] {
        writer
            .register_valid_path(&sd(), path, &empty_info())
            .unwrap();
    }
    writer.add_reference(&sd(), &app, &lib).unwrap();

    let mut reader = StoreDb::open_readonly(&file).unwrap();
    let write = move || {
        writer
            .connection()
            .execute("UPDATE ValidPaths SET narSize = narSize + 1", [])
            .unwrap();
        false
    };
    reader
        .connection_mut()
        .progress_handler(1, Some(write))
        .unwrap();

    let closure = reader.query_closure(&sd(), [app.clone()]).unwrap();
    let nar_size = |path| closure[path].as_ref().unwrap().info.nar_size;
    assert_eq!(nar_size(&app), nar_size(&lib));
}

/// The file name has characters that are special in the URI that SQLite gets.
#[test]
fn test_open_immutable_ignores_wal() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("a%20b?c#d.sqlite");
    let writer = StoreDb::open(&file, OpenMode::Create).unwrap();
    writer.create_schema().unwrap();
    drop(writer);

    let is_valid = |db: StoreDb| db.is_valid_path(&sd(), &sp("app")).unwrap();
    assert!(!is_valid(StoreDb::open_immutable(&file).unwrap()));
    assert_eq!(dir.path().read_dir().unwrap().count(), 1);

    let mut writer = StoreDb::open(&file, OpenMode::ReadWrite).unwrap();
    writer
        .register_valid_path(&sd(), &sp("app"), &empty_info())
        .unwrap();
    assert!(!is_valid(StoreDb::open_immutable(&file).unwrap()));
    assert!(is_valid(StoreDb::open_readonly(&file).unwrap()));
}
