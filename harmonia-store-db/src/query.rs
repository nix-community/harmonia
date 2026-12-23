// SPDX-FileCopyrightText: 2025 Jörg Thalheim
// SPDX-License-Identifier: MIT

//! Read query operations for the store database.

use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZero;

use rusqlite::params;

use harmonia_store_content_address::ContentAddress;
use harmonia_store_path::{StoreDir, StorePath, StorePathHash};

use crate::connection::StoreDb;
use crate::error::{Error, Result};
use crate::types::{DerivationOutput, Realisation, ValidPathInfo};

fn parse_from_sql<T: std::str::FromStr>(
    col: usize,
    s: &str,
) -> std::result::Result<T, rusqlite::Error>
where
    T::Err: std::error::Error + Send + Sync + 'static,
{
    s.parse().map_err(|e: T::Err| {
        rusqlite::Error::FromSqlConversionFailure(col, rusqlite::types::Type::Text, Box::new(e))
    })
}

fn parse_store_path(store_dir: &StoreDir, path: &str) -> Result<StorePath> {
    store_dir
        .parse::<StorePath>(path)
        .map_err(|e| Error::InvalidStorePath(e.to_string()))
}

/// Collect the store paths in the first column of `rows`.
fn store_paths<C: FromIterator<StorePath>>(
    store_dir: &StoreDir,
    rows: rusqlite::Rows<'_>,
) -> Result<C> {
    rows.and_then(|row| parse_store_path(store_dir, &row.get::<_, String>(0)?))
        .collect()
}

/// Build a `ValidPathInfo` from a row, parsing proper types from raw SQL strings.
fn valid_path_info_from_row(
    store_dir: &StoreDir,
    row: &rusqlite::Row<'_>,
) -> std::result::Result<ValidPathInfo, rusqlite::Error> {
    let id: i64 = row.get(0)?;
    let path_str: String = row.get(1)?;
    let hash_str: String = row.get(2)?;
    let reg_time: i64 = row.get(3)?;
    let deriver_str: Option<String> = row.get(4)?;
    let nar_size: Option<i64> = row.get(5)?;
    let ultimate: Option<i32> = row.get(6)?;
    let sigs: Option<String> = row.get(7)?;
    let ca_str: Option<String> = row.get(8)?;

    let path = store_dir.parse(&path_str).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(1, rusqlite::types::Type::Text, Box::new(e))
    })?;

    let nar_hash = {
        let parsed = parse_from_sql::<
            harmonia_utils_hash::fmt::Any<harmonia_store_path_info::NarHash>,
        >(2, &hash_str)?;
        parsed.into_hash()
    };

    let deriver = deriver_str
        .map(|s| store_dir.parse(&s))
        .transpose()
        .map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(4, rusqlite::types::Type::Text, Box::new(e))
        })?;

    let signatures = sigs
        .as_deref()
        .map(|s| {
            s.split_whitespace()
                .filter_map(|sig| sig.parse().ok())
                .collect()
        })
        .unwrap_or_default();

    let ca = ca_str
        .map(|s| parse_from_sql::<ContentAddress>(8, &s))
        .transpose()?;

    Ok(ValidPathInfo {
        id,
        path,
        info: harmonia_store_path_info::UnkeyedValidPathInfo {
            deriver,
            nar_hash,
            references: BTreeSet::new(), // filled in by caller
            registration_time: NonZero::new(reg_time),
            nar_size: nar_size.map(|n| n as u64).unwrap_or(0),
            ultimate: ultimate.unwrap_or(0) != 0,
            signatures,
            ca,
            store_dir: store_dir.clone(),
        },
        sigs,
    })
}

impl StoreDb {
    /// Query path info by full store path.
    ///
    /// Returns `None` if the path is not in the database.
    pub fn query_path_info(
        &self,
        store_dir: &StoreDir,
        path: &StorePath,
    ) -> Result<Option<ValidPathInfo>> {
        let full = store_dir.display(path).to_string();
        let mut stmt = self.conn.prepare_cached(
            r#"
            SELECT id, path, hash, registrationTime, deriver, narSize, ultimate, sigs, ca
            FROM ValidPaths
            WHERE path = ?1
            "#,
        )?;

        let info = stmt.query_row(params![full], |row| {
            valid_path_info_from_row(store_dir, row)
        });

        match info {
            Ok(mut info) => {
                info.info.references = self.query_reference_paths_by_id(store_dir, info.id)?;
                Ok(Some(info))
            }
            Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    /// Query path info by database ID.
    pub fn query_path_info_by_id(
        &self,
        store_dir: &StoreDir,
        id: i64,
    ) -> Result<Option<ValidPathInfo>> {
        let mut stmt = self.conn.prepare_cached(
            r#"
            SELECT id, path, hash, registrationTime, deriver, narSize, ultimate, sigs, ca
            FROM ValidPaths
            WHERE id = ?1
            "#,
        )?;

        let info = stmt.query_row(params![id], |row| valid_path_info_from_row(store_dir, row));

        match info {
            Ok(mut info) => {
                info.info.references = self.query_reference_paths_by_id(store_dir, info.id)?;
                Ok(Some(info))
            }
            Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    /// Look up `roots` and everything they refer to, read from one state of
    /// the database.
    ///
    /// A root that is not valid has the value `None`.
    pub fn query_closure(
        &self,
        store_dir: &StoreDir,
        roots: impl IntoIterator<Item = StorePath>,
    ) -> Result<BTreeMap<StorePath, Option<ValidPathInfo>>> {
        // SQLite cannot nest transactions, so use the one of the caller if there is one.
        let _transaction = if self.conn.is_autocommit() {
            Some(self.conn.unchecked_transaction()?)
        } else {
            None
        };

        let mut closure = BTreeMap::new();
        let mut queue: Vec<StorePath> = roots.into_iter().collect();
        while let Some(path) = queue.pop() {
            if closure.contains_key(&path) {
                continue;
            }
            let info = self.query_path_info(store_dir, &path)?;
            if let Some(info) = &info {
                queue.extend(info.info.references.iter().cloned());
            }
            closure.insert(path, info);
        }
        Ok(closure)
    }

    /// Look up full path info by the store path's 32-char hash part.
    pub fn query_path_info_by_hash_part(
        &self,
        store_dir: &StoreDir,
        hash_part: &StorePathHash,
    ) -> Result<Option<ValidPathInfo>> {
        let (lo, hi) = hash_part_range(store_dir, hash_part);
        let mut stmt = self.conn.prepare_cached(
            r#"
            SELECT id, path, hash, registrationTime, deriver, narSize, ultimate, sigs, ca
            FROM ValidPaths
            WHERE path >= ?1 AND path < ?2 LIMIT 1
            "#,
        )?;

        let info = stmt.query_row(params![lo, hi], |row| {
            valid_path_info_from_row(store_dir, row)
        });

        match info {
            Ok(mut info) => {
                info.info.references = self.query_reference_paths_by_id(store_dir, info.id)?;
                Ok(Some(info))
            }
            Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    /// Look up a store path by its hash part (the 32-character prefix).
    pub fn query_path_from_hash_part(
        &self,
        store_dir: &StoreDir,
        hash_part: &StorePathHash,
    ) -> Result<Option<StorePath>> {
        let (lo, hi) = hash_part_range(store_dir, hash_part);
        let mut stmt = self.conn.prepare_cached(
            r#"
            SELECT path FROM ValidPaths WHERE path >= ?1 AND path < ?2 LIMIT 1
            "#,
        )?;

        match stmt.query_row(params![lo, hi], |row| row.get::<_, String>(0)) {
            Ok(path) => parse_store_path(store_dir, &path).map(Some),
            Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    /// Check if a store path is valid (exists in the database).
    pub fn is_valid_path(&self, store_dir: &StoreDir, path: &StorePath) -> Result<bool> {
        let full = store_dir.display(path).to_string();
        let mut stmt = self.conn.prepare_cached(
            r#"
            SELECT 1 FROM ValidPaths WHERE path = ?1 LIMIT 1
            "#,
        )?;

        Ok(stmt.exists(params![full])?)
    }

    /// Get all paths referenced by a given path.
    pub fn query_references(
        &self,
        store_dir: &StoreDir,
        path: &StorePath,
    ) -> Result<BTreeSet<StorePath>> {
        let full = store_dir.display(path).to_string();
        let mut stmt = self.conn.prepare_cached(
            r#"
            SELECT v.path
            FROM Refs r
            JOIN ValidPaths v ON r.reference = v.id
            WHERE r.referrer = (SELECT id FROM ValidPaths WHERE path = ?1)
            "#,
        )?;

        store_paths(store_dir, stmt.query(params![full])?)
    }

    /// Get all paths referenced by a given path (by ID).
    fn query_reference_paths_by_id(
        &self,
        store_dir: &StoreDir,
        id: crate::types::ValidPathId,
    ) -> Result<BTreeSet<StorePath>> {
        let mut stmt = self.conn.prepare_cached(
            r#"
            SELECT v.path
            FROM Refs r
            JOIN ValidPaths v ON r.reference = v.id
            WHERE r.referrer = ?1
            "#,
        )?;

        store_paths(store_dir, stmt.query(params![id])?)
    }

    /// Get all paths that reference a given path (reverse dependencies).
    pub fn query_referrers(
        &self,
        store_dir: &StoreDir,
        path: &StorePath,
    ) -> Result<BTreeSet<StorePath>> {
        let full = store_dir.display(path).to_string();
        let mut stmt = self.conn.prepare_cached(
            r#"
            SELECT v.path
            FROM Refs r
            JOIN ValidPaths v ON r.referrer = v.id
            WHERE r.reference = (SELECT id FROM ValidPaths WHERE path = ?1)
            "#,
        )?;

        store_paths(store_dir, stmt.query(params![full])?)
    }

    /// Get all derivations that produced a given output path.
    pub fn query_valid_derivers(
        &self,
        store_dir: &StoreDir,
        output_path: &StorePath,
    ) -> Result<Vec<StorePath>> {
        let full = store_dir.display(output_path).to_string();
        let mut stmt = self.conn.prepare_cached(
            r#"
            SELECT v.path
            FROM DerivationOutputs d
            JOIN ValidPaths v ON d.drv = v.id
            WHERE d.path = ?1
            "#,
        )?;

        store_paths(store_dir, stmt.query(params![full])?)
    }

    /// Get all outputs of a derivation.
    pub fn query_derivation_outputs(
        &self,
        store_dir: &StoreDir,
        drv_path: &StorePath,
    ) -> Result<Vec<DerivationOutput>> {
        let full = store_dir.display(drv_path).to_string();
        let mut stmt = self.conn.prepare_cached(
            r#"
            SELECT d.drv, d.id, d.path
            FROM DerivationOutputs d
            JOIN ValidPaths v ON d.drv = v.id
            WHERE v.path = ?1
            "#,
        )?;

        let mut outputs = Vec::new();
        let mut rows = stmt.query(params![full])?;
        while let Some(row) = rows.next()? {
            let output_id_str: String = row.get(1)?;
            let path_str: String = row.get(2)?;
            let path = store_dir.parse(&path_str).map_err(|e| {
                rusqlite::Error::FromSqlConversionFailure(
                    2,
                    rusqlite::types::Type::Text,
                    Box::new(e),
                )
            })?;
            outputs.push(DerivationOutput {
                drv_id: row.get(0)?,
                output_id: parse_from_sql(1, &output_id_str)?,
                path,
            });
        }
        Ok(outputs)
    }

    /// Get all valid paths in the database.
    ///
    /// Warning: This can be slow for large stores!
    pub fn query_all_valid_paths(&self, store_dir: &StoreDir) -> Result<Vec<StorePath>> {
        let mut stmt = self.conn.prepare_cached("SELECT path FROM ValidPaths")?;

        store_paths(store_dir, stmt.query([])?)
    }

    /// Count the number of valid paths.
    pub fn count_valid_paths(&self) -> Result<u64> {
        let count: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM ValidPaths", [], |row| row.get(0))?;
        Ok(count as u64)
    }

    /// Query a realisation by derivation path and output name.
    ///
    /// Nix stores full paths (e.g. `/nix/store/hash-name`) in `BuildTraceV3`,
    /// so we need the store dir to build the WHERE value and parse results.
    pub fn query_realisation(
        &self,
        store_dir: &StoreDir,
        drv_path: &StorePath,
        output_name: &harmonia_store_derivation::derived_path::OutputName,
    ) -> Result<Option<Realisation>> {
        use harmonia_store_derivation::realisation;

        let mut stmt = self.conn.prepare_cached(
            r#"
            SELECT id, drvPath, outputName, outputPath, signatures
            FROM BuildTraceV3
            WHERE drvPath = ?1 AND outputName = ?2
            "#,
        )?;

        let drv_path_s = drv_path.to_string();
        let output_name_s: &str = output_name.as_ref();
        let result = stmt.query_row(params![drv_path_s, output_name_s], |row| {
            let id: i64 = row.get(0)?;
            let drv_path_str: String = row.get(1)?;
            let output_name_str: String = row.get(2)?;
            let output_path_str: String = row.get(3)?;
            let sigs: Option<String> = row.get(4)?;

            let drv_path = drv_path_str.parse().map_err(|e| {
                rusqlite::Error::FromSqlConversionFailure(
                    1,
                    rusqlite::types::Type::Text,
                    Box::new(e),
                )
            })?;
            let output_name = output_name_str.parse().map_err(|e| {
                rusqlite::Error::FromSqlConversionFailure(
                    2,
                    rusqlite::types::Type::Text,
                    Box::new(e),
                )
            })?;
            let out_path = store_dir.parse(&output_path_str).map_err(|e| {
                rusqlite::Error::FromSqlConversionFailure(
                    3,
                    rusqlite::types::Type::Text,
                    Box::new(e),
                )
            })?;
            let signatures = sigs
                .as_deref()
                .map(|s| {
                    s.split_whitespace()
                        .filter_map(|sig| sig.parse().ok())
                        .collect()
                })
                .unwrap_or_default();

            Ok(Realisation {
                id,
                realisation: realisation::Realisation {
                    key: realisation::DrvOutput {
                        drv_path,
                        output_name,
                    },
                    value: realisation::UnkeyedRealisation {
                        out_path,
                        signatures,
                    },
                },
                sigs,
            })
        });

        match result {
            Ok(r) => Ok(Some(r)),
            Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
            Err(e) => Err(e.into()),
        }
    }
}

/// `[lo, hi)` range on `ValidPaths.path` covering exactly `<store>/<hash>-*`
/// ('.' is the byte after '-').
fn hash_part_range(store_dir: &StoreDir, hash_part: &StorePathHash) -> (String, String) {
    (
        format!("{store_dir}/{hash_part}-"),
        format!("{store_dir}/{hash_part}."),
    )
}
