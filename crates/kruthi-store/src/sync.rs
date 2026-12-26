use std::collections::{BTreeMap, BTreeSet};
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{params, Connection, OptionalExtension, Row, Transaction, TransactionBehavior};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::annotations::{
    upsert_highlight_row, upsert_note_row, upsert_reading_progress_row, validate_highlight_record,
    validate_note_record, validate_reading_progress,
};
use crate::error::{Result, StoreError};
use crate::library::{
    book_exists_tx, clear_book_chunks_tx, upsert_book_row, validate_book_record,
};
use crate::models::{
    BookRecord, EntityType, HighlightRecord, MergeReport, NoteRecord, OpKind, ReadingProgress,
    SyncOp,
};
use crate::Store;

const META_DEVICE_ID: &str = "device_id";
const META_LAST_HLC: &str = "last_hlc";

/// Canonical JSON payload for soft-delete sync operations.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct DeletePayload {
    pub deleted_at: i64,
}

/// Parsed Hybrid Logical Clock timestamp: `"{wall_ms:016x}-{logical:04x}-{device_id}"`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct HlcTimestamp {
    pub wall_ms: u64,
    pub logical: u16,
    pub device_id: String,
}

impl HlcTimestamp {
    /// Parse and strictly validate a canonical lowercase-hex HLC string.
    pub fn parse(raw: &str) -> Result<Self> {
        let mut parts = raw.splitn(3, '-');
        let wall_hex = parts
            .next()
            .ok_or_else(|| StoreError::InvalidSyncOp(format!("malformed HLC '{raw}'")))?;
        let logical_hex = parts
            .next()
            .ok_or_else(|| StoreError::InvalidSyncOp(format!("malformed HLC '{raw}'")))?;
        let device_id = parts
            .next()
            .ok_or_else(|| StoreError::InvalidSyncOp(format!("malformed HLC '{raw}'")))?;

        if wall_hex.len() != 16 || !wall_hex.bytes().all(is_lower_hex) {
            return Err(StoreError::InvalidSyncOp(format!(
                "invalid HLC wall_ms hex '{wall_hex}'"
            )));
        }
        if logical_hex.len() != 4 || !logical_hex.bytes().all(is_lower_hex) {
            return Err(StoreError::InvalidSyncOp(format!(
                "invalid HLC logical hex '{logical_hex}'"
            )));
        }
        validate_device_id(device_id)?;

        let wall_ms = u64::from_str_radix(wall_hex, 16)
            .map_err(|_| StoreError::InvalidSyncOp(format!("invalid HLC wall_ms '{wall_hex}'")))?;
        let logical = u16::from_str_radix(logical_hex, 16).map_err(|_| {
            StoreError::InvalidSyncOp(format!("invalid HLC logical '{logical_hex}'"))
        })?;

        Ok(Self {
            wall_ms,
            logical,
            device_id: device_id.to_string(),
        })
    }

    /// Format as fixed-width lowercase hex `"{wall_ms:016x}-{logical:04x}-{device_id}"`.
    pub fn to_canonical_string(&self) -> String {
        format!("{:016x}-{:04x}-{}", self.wall_ms, self.logical, self.device_id)
    }
}

/// Monotonic Hybrid Logical Clock for conflict-free local-first sync ordering.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HlcClock {
    wall_ms: u64,
    logical: u16,
    device_id: String,
}

impl HlcClock {
    /// Create a new `HlcClock` starting at `(0, 0)` for `device_id`.
    pub fn new(device_id: impl Into<String>) -> Self {
        Self {
            wall_ms: 0,
            logical: 0,
            device_id: device_id.into(),
        }
    }

    /// Create an `HlcClock` seeded with a persisted `(wall_ms, logical)` state.
    pub fn with_state(wall_ms: u64, logical: u16, device_id: impl Into<String>) -> Self {
        Self {
            wall_ms,
            logical,
            device_id: device_id.into(),
        }
    }

    /// Device identifier embedded in emitted HLC timestamps.
    pub fn device_id(&self) -> &str {
        &self.device_id
    }

    /// Current physical wall-clock high-water mark (ms since Unix epoch).
    pub fn wall_ms(&self) -> u64 {
        self.wall_ms
    }

    /// Current logical counter.
    pub fn logical(&self) -> u16 {
        self.logical
    }

    /// Format the current high-water mark without advancing the clock.
    pub fn current_hlc(&self) -> String {
        format!("{:016x}-{:04x}-{}", self.wall_ms, self.logical, self.device_id)
    }

    /// Emit a strictly monotonic local HLC timestamp using the system wall clock.
    pub fn tick(&mut self) -> String {
        self.tick_at(now_epoch_ms_u64())
    }

    /// Deterministic testable variant of [`HlcClock::tick`].
    pub fn tick_at(&mut self, now_ms: u64) -> String {
        if now_ms > self.wall_ms {
            self.wall_ms = now_ms;
            self.logical = 0;
        } else if self.logical == u16::MAX {
            if let Some(next_wall) = self.wall_ms.checked_add(1) {
                self.wall_ms = next_wall;
                self.logical = 0;
            }
            // Else already saturated at (u64::MAX, u16::MAX); stay non-decreasing.
        } else {
            self.logical += 1;
        }
        self.current_hlc()
    }

    /// Go on from `other`, if it is later.
    fn pass(&mut self, other: &HlcTimestamp) {
        if (other.wall_ms, other.logical) > (self.wall_ms, self.logical) {
            (self.wall_ms, self.logical) = (other.wall_ms, other.logical);
        }
    }

    /// Advance local high-water mark upon observing a remote HLC timestamp.
    pub fn observe(&mut self, remote_hlc: &str) -> Result<()> {
        self.observe_at(remote_hlc, now_epoch_ms_u64())
    }

    /// Deterministic testable variant of [`HlcClock::observe`].
    pub fn observe_at(&mut self, remote_hlc: &str, now_ms: u64) -> Result<()> {
        let remote = HlcTimestamp::parse(remote_hlc)?;
        let max_wall = self.wall_ms.max(remote.wall_ms).max(now_ms);
        if max_wall > self.wall_ms && max_wall > remote.wall_ms {
            self.wall_ms = max_wall;
            self.logical = 0;
        } else if max_wall == self.wall_ms && max_wall == remote.wall_ms {
            self.logical = self.logical.max(remote.logical);
        } else if max_wall == remote.wall_ms {
            self.wall_ms = remote.wall_ms;
            self.logical = remote.logical;
        }
        Ok(())
    }
}

impl Store {
    /// Export sync operations ordered by `(hlc_ts ASC, op_id ASC)`.
    ///
    /// When `since_hlc` is `Some(cursor)`, returns only operations with `hlc_ts > cursor`.
    pub fn export_sync_ops(&self, since_hlc: Option<&str>) -> Result<Vec<SyncOp>> {
        let mut ops = Vec::new();
        match since_hlc {
            Some(cursor) => {
                let mut stmt = self.conn.prepare_cached(
                    "SELECT op_id, hlc_ts, device_id, entity_type, entity_id,
                            book_id, op_kind, payload, created_at
                     FROM sync_ops
                     WHERE hlc_ts > ?1
                     ORDER BY hlc_ts ASC, op_id ASC",
                )?;
                let rows = stmt.query_map(params![cursor], row_to_sync_op)?;
                for row in rows {
                    ops.push(row?);
                }
            }
            None => {
                let mut stmt = self.conn.prepare_cached(
                    "SELECT op_id, hlc_ts, device_id, entity_type, entity_id,
                            book_id, op_kind, payload, created_at
                     FROM sync_ops
                     ORDER BY hlc_ts ASC, op_id ASC",
                )?;
                let rows = stmt.query_map([], row_to_sync_op)?;
                for row in rows {
                    ops.push(row?);
                }
            }
        }
        Ok(ops)
    }

    /// Merge remote sync operations idempotently with deterministic LWW and Delete-Wins tombstones.
    ///
    /// Operations targeting a `book_id` not yet present in `books` are persisted durably in
    /// `sync_ops` and counted in `MergeReport::deferred_missing_book` without FK errors, then
    /// automatically replayed once that book arrives.
    pub fn merge_sync_ops(&mut self, ops: &[SyncOp]) -> Result<MergeReport> {
        let mut report = MergeReport {
            total_received: u32::try_from(ops.len()).unwrap_or(u32::MAX),
            ..MergeReport::default()
        };
        if ops.is_empty() {
            return Ok(report);
        }

        let mut next_clock = self.clock.clone();
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;

        // Group newly inserted op_ids by (entity_type, entity_id) -> (book_id, set of new op_ids).
        let mut affected_books: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        let mut affected_children: BTreeMap<(EntityType, String), (String, BTreeSet<String>)> =
            BTreeMap::new();

        {
            let mut insert_stmt = tx.prepare_cached(
                "INSERT OR IGNORE INTO sync_ops (
                    op_id, hlc_ts, device_id, entity_type, entity_id,
                    book_id, op_kind, payload, created_at
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            )?;

            for op in ops {
                validate_sync_op(op)?;
                next_clock.observe(&op.hlc_ts)?;

                let changed = insert_stmt.execute(params![
                    op.op_id,
                    op.hlc_ts,
                    op.device_id,
                    op.entity_type.as_str(),
                    op.entity_id,
                    op.book_id,
                    op.op_kind.as_str(),
                    op.payload,
                    op.created_at,
                ])?;

                if changed == 0 {
                    report.duplicate_ops = report.duplicate_ops.saturating_add(1);
                } else {
                    report.inserted_ops = report.inserted_ops.saturating_add(1);
                    if op.entity_type == EntityType::Book {
                        affected_books
                            .entry(op.entity_id.clone())
                            .or_default()
                            .insert(op.op_id.clone());
                    } else {
                        let entry = affected_children
                            .entry((op.entity_type, op.entity_id.clone()))
                            .or_insert_with(|| (op.book_id.clone(), BTreeSet::new()));
                        entry.1.insert(op.op_id.clone());
                    }
                }
            }
        }

        // 1. Materialize books first so child ops in the same batch see their parent book.
        let mut newly_materialized_book_ids: BTreeSet<String> = BTreeSet::new();
        for (book_id, inserted_ids) in &affected_books {
            let existed_before = book_exists_tx(&tx, book_id)?;
            match materialize_entity_tx(&tx, EntityType::Book, book_id, Some(inserted_ids))? {
                MaterializeOutcome::Applied => {
                    report.applied_entities = report.applied_entities.saturating_add(1);
                }
                MaterializeOutcome::Superseded => {
                    report.superseded_ops = report.superseded_ops.saturating_add(1);
                }
            }
            if !existed_before && book_exists_tx(&tx, book_id)? {
                newly_materialized_book_ids.insert(book_id.clone());
            }
        }

        // 2. Materialize non-book child entities (or defer if parent book is still missing).
        let mut current_batch_child_keys: BTreeSet<(EntityType, String)> = BTreeSet::new();
        for ((entity_type, entity_id), (book_id, inserted_ids)) in &affected_children {
            current_batch_child_keys.insert((*entity_type, entity_id.clone()));
            if !book_exists_tx(&tx, book_id)? {
                report.deferred_missing_book = report.deferred_missing_book.saturating_add(1);
                continue;
            }
            match materialize_entity_tx(&tx, *entity_type, entity_id, Some(inserted_ids))? {
                MaterializeOutcome::Applied => {
                    report.applied_entities = report.applied_entities.saturating_add(1);
                }
                MaterializeOutcome::Superseded => {
                    report.superseded_ops = report.superseded_ops.saturating_add(1);
                }
            }
        }

        // 3. Replay any previously deferred ops for books that transitioned from missing -> existing.
        for book_id in &newly_materialized_book_ids {
            let replayed =
                replay_ops_for_book_tx(&tx, book_id, Some(&current_batch_child_keys))?;
            report.replayed_deferred = report.replayed_deferred.saturating_add(replayed);
        }

        persist_last_hlc_tx(&tx, &next_clock.current_hlc())?;
        tx.commit()?;

        self.clock = next_clock;
        Ok(report)
    }

    /// Replay all stored sync operations for `book_id` (reading progress, highlights, notes).
    ///
    /// Safe and idempotent; returns `Ok(0)` if `book_id` is not present in `books`.
    pub fn replay_ops_for_book(&mut self, book_id: &str) -> Result<u32> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let replayed = replay_ops_for_book_tx(&tx, book_id, None)?;
        tx.commit()?;
        Ok(replayed)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MaterializeOutcome {
    Applied,
    Superseded,
}

#[derive(Debug, Clone)]
struct StoredOpRow {
    op_id: String,
    book_id: String,
    hlc_ts: String,
    payload: String,
    created_at: i64,
}

impl StoredOpRow {
    /// Position in the total order that all devices agree on.
    fn order(&self) -> (&str, &str) {
        (&self.hlc_ts, &self.op_id)
    }
}

pub(crate) fn now_epoch_ms_u64() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

pub(crate) fn now_epoch_ms() -> i64 {
    i64::try_from(now_epoch_ms_u64()).unwrap_or(i64::MAX)
}

pub(crate) fn load_or_init_clock(
    conn: &mut Connection,
    requested_device_id: Option<String>,
) -> Result<HlcClock> {
    if let Some(ref dev) = requested_device_id {
        validate_device_id(dev)?;
    }

    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;

    let device_id = match requested_device_id {
        Some(explicit) => {
            tx.execute(
                "INSERT OR REPLACE INTO store_meta (key, value) VALUES (?1, ?2)",
                params![META_DEVICE_ID, explicit],
            )?;
            explicit
        }
        None => {
            let existing: Option<String> = tx
                .query_row(
                    "SELECT value FROM store_meta WHERE key = ?1",
                    params![META_DEVICE_ID],
                    |row| row.get(0),
                )
                .optional()?;
            match existing {
                Some(id) if !id.trim().is_empty() => id,
                _ => {
                    let generated = Uuid::now_v7().to_string();
                    tx.execute(
                        "INSERT OR REPLACE INTO store_meta (key, value) VALUES (?1, ?2)",
                        params![META_DEVICE_ID, generated],
                    )?;
                    generated
                }
            }
        }
    };

    let meta_hlc: Option<String> = tx
        .query_row(
            "SELECT value FROM store_meta WHERE key = ?1",
            params![META_LAST_HLC],
            |row| row.get(0),
        )
        .optional()?;
    let max_op_hlc: Option<String> = tx
        .query_row("SELECT MAX(hlc_ts) FROM sync_ops", [], |row| row.get(0))
        .optional()?
        .flatten();

    tx.commit()?;

    let mut max_wall: u64 = 0;
    let mut max_logical: u16 = 0;

    for candidate in [meta_hlc, max_op_hlc].into_iter().flatten() {
        if let Ok(parsed) = HlcTimestamp::parse(&candidate) {
            if (parsed.wall_ms, parsed.logical) > (max_wall, max_logical) {
                max_wall = parsed.wall_ms;
                max_logical = parsed.logical;
            }
        }
    }

    Ok(HlcClock::with_state(max_wall, max_logical, device_id))
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn record_local_op_tx(
    tx: &Transaction<'_>,
    clock: &mut HlcClock,
    entity_type: EntityType,
    entity_id: &str,
    book_id: &str,
    op_kind: OpKind,
    payload: &str,
    created_at: i64,
) -> Result<SyncOp> {
    // Another copy of the app may have written since, with a clock that was ahead.
    let last: Option<String> = tx
        .prepare_cached("SELECT value FROM store_meta WHERE key = ?1")?
        .query_row([META_LAST_HLC], |row| row.get(0))
        .optional()?;
    if let Some(Ok(last)) = last.as_deref().map(HlcTimestamp::parse) {
        clock.pass(&last);
    }
    let op_id = Uuid::now_v7().to_string();
    let hlc_ts = clock.tick();
    let device_id = clock.device_id().to_string();

    {
        let mut stmt = tx.prepare_cached(
            "INSERT INTO sync_ops (
                op_id, hlc_ts, device_id, entity_type, entity_id,
                book_id, op_kind, payload, created_at
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        )?;
        stmt.execute(params![
            op_id,
            hlc_ts,
            device_id,
            entity_type.as_str(),
            entity_id,
            book_id,
            op_kind.as_str(),
            payload,
            created_at,
        ])?;
    }

    persist_last_hlc_tx(tx, &hlc_ts)?;

    Ok(SyncOp {
        op_id,
        hlc_ts,
        device_id,
        entity_type,
        entity_id: entity_id.to_string(),
        book_id: book_id.to_string(),
        op_kind,
        payload: payload.to_string(),
        created_at,
    })
}

pub(crate) fn persist_last_hlc_tx(tx: &Transaction<'_>, hlc: &str) -> Result<()> {
    let mut stmt = tx.prepare_cached(
        "INSERT OR REPLACE INTO store_meta (key, value) VALUES (?1, ?2)",
    )?;
    stmt.execute(params![META_LAST_HLC, hlc])?;
    Ok(())
}

/// Check if an `OpKind::Delete` tombstone op already exists in `sync_ops` for `(entity_type, entity_id)`.
pub(crate) fn has_delete_op_tx(
    tx: &Transaction<'_>,
    entity_type: EntityType,
    entity_id: &str,
) -> Result<bool> {
    let mut stmt = tx.prepare_cached(
        "SELECT 1 FROM sync_ops
         WHERE entity_type = ?1 AND entity_id = ?2 AND op_kind = 'delete'
         LIMIT 1",
    )?;
    let found: Option<i32> = stmt
        .query_row(params![entity_type.as_str(), entity_id], |row| row.get(0))
        .optional()?;
    Ok(found.is_some())
}

pub(crate) fn replay_ops_for_book_tx(
    tx: &Transaction<'_>,
    book_id: &str,
    skip_entities: Option<&BTreeSet<(EntityType, String)>>,
) -> Result<u32> {
    if !book_exists_tx(tx, book_id)? {
        return Ok(0);
    }

    let entities: Vec<(EntityType, String)> = {
        let mut stmt = tx.prepare_cached(
            "SELECT DISTINCT entity_type, entity_id
             FROM sync_ops
             WHERE book_id = ?1 AND entity_type != 'book'
             ORDER BY entity_type ASC, entity_id ASC",
        )?;
        let rows = stmt.query_map(params![book_id], |row| {
            let entity_type_str: String = row.get(0)?;
            let entity_id: String = row.get(1)?;
            Ok((entity_type_str, entity_id))
        })?;
        let mut list = Vec::new();
        for row in rows {
            let (et_str, entity_id) = row?;
            let et = EntityType::parse_str(&et_str)?;
            list.push((et, entity_id));
        }
        list
    };

    let mut count: u32 = 0;
    for (entity_type, entity_id) in entities {
        if let Some(skip) = skip_entities {
            if skip.contains(&(entity_type, entity_id.clone())) {
                continue;
            }
        }
        materialize_entity_tx(tx, entity_type, &entity_id, None)?;
        count = count.saturating_add(1);
    }
    Ok(count)
}

fn materialize_entity_tx(
    tx: &Transaction<'_>,
    entity_type: EntityType,
    entity_id: &str,
    inserted_op_ids: Option<&BTreeSet<String>>,
) -> Result<MaterializeOutcome> {
    if entity_type == EntityType::ReadingProgress {
        let latest = query_latest_op(tx, entity_type, entity_id, OpKind::Upsert)?;
        let Some(op) = latest else {
            return Ok(MaterializeOutcome::Superseded);
        };
        let progress: ReadingProgress = serde_json::from_str(&op.payload)?;
        validate_reading_progress(&progress)?;
        upsert_reading_progress_row(tx, &progress)?;
        return Ok(outcome_for_winner(&op.op_id, inserted_op_ids));
    }

    if entity_type == EntityType::Book {
        return materialize_book_tx(tx, entity_id, inserted_op_ids);
    }

    let latest_delete = query_latest_op(tx, entity_type, entity_id, OpKind::Delete)?;
    let latest_upsert = query_latest_op(tx, entity_type, entity_id, OpKind::Upsert)?;
    if let Some(upsert) = &latest_upsert {
        // A wrong entry can name another book, which this device may not have. That must not
        // stop the one that is being opened.
        if !book_exists_tx(tx, &upsert.book_id)? {
            return Ok(MaterializeOutcome::Superseded);
        }
    }

    match (latest_delete, latest_upsert) {
        (None, Some(u)) => {
            apply_upsert_payload_tx(tx, entity_type, &u.payload, None)?;
            Ok(outcome_for_winner(&u.op_id, inserted_op_ids))
        }
        (Some(d), Some(u)) => {
            let deleted_at = extract_deleted_at(&d)?;
            apply_upsert_payload_tx(tx, entity_type, &u.payload, Some(deleted_at))?;
            Ok(outcome_for_winner(&d.op_id, inserted_op_ids))
        }
        (Some(d), None) => {
            let deleted_at = extract_deleted_at(&d)?;
            apply_tombstone_only_tx(tx, entity_type, entity_id, deleted_at)?;
            Ok(outcome_for_winner(&d.op_id, inserted_op_ids))
        }
        (None, None) => Ok(MaterializeOutcome::Superseded),
    }
}

/// Books differ from other entities in that a deletion can be undone.
///
/// The latest of all deletions and restores decides whether the book is active, and
/// the latest upsert or restore supplies its details. Both depend only on the set of
/// known operations, so devices agree whatever order the operations arrive in.
fn materialize_book_tx(
    tx: &Transaction<'_>,
    book_id: &str,
    inserted_op_ids: Option<&BTreeSet<String>>,
) -> Result<MaterializeOutcome> {
    let latest = |kind| query_latest_op(tx, EntityType::Book, book_id, kind);
    let delete = latest(OpKind::Delete)?;
    let restore = latest(OpKind::Restore)?;
    let details = newer(latest(OpKind::Upsert)?, restore.clone());
    let deleted = delete
        .clone()
        .filter(|d| restore.as_ref().is_none_or(|r| r.order() < d.order()));

    let Some(details) = details else {
        let Some(deleted) = deleted else {
            return Ok(MaterializeOutcome::Superseded);
        };
        let deleted_at = extract_deleted_at(&deleted)?;
        apply_tombstone_only_tx(tx, EntityType::Book, book_id, deleted_at)?;
        return Ok(outcome_for_winner(&deleted.op_id, inserted_op_ids));
    };
    let deleted_at = deleted.as_ref().map(extract_deleted_at).transpose()?;
    let was_deleted = tx
        .prepare_cached("SELECT deleted_at IS NOT NULL FROM books WHERE id = ?1")?
        .query_row([book_id], |row| row.get(0))
        .optional()?
        .unwrap_or(false);
    apply_upsert_payload_tx(tx, EntityType::Book, &details.payload, deleted_at)?;
    if deleted.is_some() {
        clear_book_chunks_tx(tx, book_id)?;
    }
    if deleted.is_none() && was_deleted {
        // A restore that just arrived counts even if a later update has the details.
        if let (Some(restore), Some(inserted)) = (&restore, inserted_op_ids) {
            if inserted.contains(&restore.op_id) {
                return Ok(MaterializeOutcome::Applied);
            }
        }
    }
    let winner = deleted.unwrap_or(details);
    Ok(outcome_for_winner(&winner.op_id, inserted_op_ids))
}

fn newer(a: Option<StoredOpRow>, b: Option<StoredOpRow>) -> Option<StoredOpRow> {
    match (a, b) {
        (Some(a), Some(b)) => Some(if a.order() > b.order() { a } else { b }),
        (a, b) => a.or(b),
    }
}

/// Whether the known operations or the stored row say that a book is deleted.
pub(crate) fn book_is_deleted(conn: &Connection, book_id: &str) -> Result<bool> {
    if let Some(delete) = query_latest_op(conn, EntityType::Book, book_id, OpKind::Delete)? {
        let restore = query_latest_op(conn, EntityType::Book, book_id, OpKind::Restore)?;
        return Ok(restore.is_none_or(|r| r.order() < delete.order()));
    }
    let row_is_deleted = conn
        .prepare_cached("SELECT deleted_at IS NOT NULL FROM books WHERE id = ?1")?
        .query_row(params![book_id], |row| row.get(0))
        .optional()?;
    Ok(row_is_deleted.unwrap_or(false))
}

fn outcome_for_winner(
    winning_op_id: &str,
    inserted_op_ids: Option<&BTreeSet<String>>,
) -> MaterializeOutcome {
    match inserted_op_ids {
        Some(set) if !set.contains(winning_op_id) => MaterializeOutcome::Superseded,
        _ => MaterializeOutcome::Applied,
    }
}

fn query_latest_op(
    conn: &Connection,
    entity_type: EntityType,
    entity_id: &str,
    op_kind: OpKind,
) -> Result<Option<StoredOpRow>> {
    let mut stmt = conn.prepare_cached(
        "SELECT op_id, payload, created_at, hlc_ts, book_id
         FROM sync_ops
         WHERE entity_type = ?1 AND entity_id = ?2 AND op_kind = ?3
         ORDER BY hlc_ts DESC, op_id DESC
         LIMIT 1",
    )?;
    stmt.query_row(
        params![entity_type.as_str(), entity_id, op_kind.as_str()],
        |row| {
            Ok(StoredOpRow {
                op_id: row.get(0)?,
                payload: row.get(1)?,
                created_at: row.get(2)?,
                hlc_ts: row.get(3)?,
                book_id: row.get(4)?,
            })
        },
    )
    .optional()
    .map_err(StoreError::from)
}

fn apply_upsert_payload_tx(
    tx: &Transaction<'_>,
    entity_type: EntityType,
    payload: &str,
    forced_deleted_at: Option<i64>,
) -> Result<()> {
    match entity_type {
        EntityType::Book => {
            let mut book: BookRecord = serde_json::from_str(payload)?;
            if let Some(ts) = forced_deleted_at {
                book.deleted_at = Some(ts);
                book.updated_at = book.updated_at.max(ts);
            } else {
                book.deleted_at = None;
            }
            // Paths belong to one device, so keep whatever this one has.
            book.file_path = tx
                .prepare_cached("SELECT file_path FROM books WHERE id = ?1")?
                .query_row(params![book.id], |row| row.get(0))
                .optional()?
                .flatten();
            upsert_book_row(tx, &book)?;
        }
        EntityType::Highlight => {
            let mut highlight: HighlightRecord = serde_json::from_str(payload)?;
            if let Some(ts) = forced_deleted_at {
                highlight.deleted_at = Some(ts);
                highlight.updated_at = highlight.updated_at.max(ts);
            } else {
                highlight.deleted_at = None;
            }
            upsert_highlight_row(tx, &highlight)?;
        }
        EntityType::Note => {
            let mut note: NoteRecord = serde_json::from_str(payload)?;
            if let Some(ts) = forced_deleted_at {
                note.deleted_at = Some(ts);
                note.updated_at = note.updated_at.max(ts);
            } else {
                note.deleted_at = None;
            }
            upsert_note_row(tx, &note)?;
        }
        EntityType::ReadingProgress => {
            let progress: ReadingProgress = serde_json::from_str(payload)?;
            upsert_reading_progress_row(tx, &progress)?;
        }
    }
    Ok(())
}

fn apply_tombstone_only_tx(
    tx: &Transaction<'_>,
    entity_type: EntityType,
    entity_id: &str,
    deleted_at: i64,
) -> Result<()> {
    match entity_type {
        EntityType::Book => {
            tx.execute(
                "UPDATE books SET deleted_at = ?1, updated_at = MAX(updated_at, ?1) WHERE id = ?2",
                params![deleted_at, entity_id],
            )?;
            clear_book_chunks_tx(tx, entity_id)?;
        }
        EntityType::Highlight => {
            tx.execute(
                "UPDATE highlights SET deleted_at = ?1, updated_at = MAX(updated_at, ?1) WHERE id = ?2",
                params![deleted_at, entity_id],
            )?;
        }
        EntityType::Note => {
            tx.execute(
                "UPDATE notes SET deleted_at = ?1, updated_at = MAX(updated_at, ?1) WHERE id = ?2",
                params![deleted_at, entity_id],
            )?;
        }
        EntityType::ReadingProgress => {}
    }
    Ok(())
}

fn extract_deleted_at(op: &StoredOpRow) -> Result<i64> {
    let val: serde_json::Value = serde_json::from_str(&op.payload)?;
    if let Some(ts) = val.get("deleted_at").and_then(serde_json::Value::as_i64) {
        return Ok(ts);
    }
    Ok(op.created_at)
}

fn validate_sync_op(op: &SyncOp) -> Result<()> {
    if op.op_id.trim().is_empty() {
        return Err(StoreError::InvalidSyncOp("op_id cannot be empty".into()));
    }
    validate_device_id(&op.device_id)?;
    let parsed_hlc = HlcTimestamp::parse(&op.hlc_ts)?;
    if parsed_hlc.device_id != op.device_id {
        return Err(StoreError::InvalidSyncOp(format!(
            "hlc_ts device_id '{}' does not match op.device_id '{}'",
            parsed_hlc.device_id, op.device_id
        )));
    }
    if op.entity_id.trim().is_empty() {
        return Err(StoreError::InvalidSyncOp(
            "entity_id cannot be empty".into(),
        ));
    }
    if op.book_id.trim().is_empty() {
        return Err(StoreError::InvalidSyncOp("book_id cannot be empty".into()));
    }

    match (op.entity_type, op.op_kind) {
        (EntityType::Book, OpKind::Upsert | OpKind::Restore) => {
            let book: BookRecord = serde_json::from_str(&op.payload)?;
            validate_book_record(&book)?;
            if book.id != op.entity_id || book.id != op.book_id {
                return Err(StoreError::InvalidSyncOp(format!(
                    "book payload id '{}' does not match envelope (entity_id='{}', book_id='{}')",
                    book.id, op.entity_id, op.book_id
                )));
            }
        }
        (EntityType::Book, OpKind::Delete) => {
            if op.entity_id != op.book_id {
                return Err(StoreError::InvalidSyncOp(format!(
                    "book delete entity_id '{}' does not match book_id '{}'",
                    op.entity_id, op.book_id
                )));
            }
            let _: serde_json::Value = serde_json::from_str(&op.payload)?;
        }
        (EntityType::ReadingProgress, OpKind::Upsert) => {
            let progress: ReadingProgress = serde_json::from_str(&op.payload)?;
            validate_reading_progress(&progress)?;
            if progress.book_id != op.entity_id || progress.book_id != op.book_id {
                return Err(StoreError::InvalidSyncOp(format!(
                    "reading_progress payload book_id '{}' does not match envelope (entity_id='{}', book_id='{}')",
                    progress.book_id, op.entity_id, op.book_id
                )));
            }
        }
        (EntityType::ReadingProgress, OpKind::Delete) => {
            return Err(StoreError::InvalidSyncOp(
                "reading_progress does not support delete ops".into(),
            ));
        }
        (EntityType::Highlight, OpKind::Upsert) => {
            let highlight: HighlightRecord = serde_json::from_str(&op.payload)?;
            validate_highlight_record(&highlight)?;
            if highlight.id != op.entity_id || highlight.book_id != op.book_id {
                return Err(StoreError::InvalidSyncOp(format!(
                    "highlight payload (id='{}', book_id='{}') does not match envelope (entity_id='{}', book_id='{}')",
                    highlight.id, highlight.book_id, op.entity_id, op.book_id
                )));
            }
        }
        (EntityType::Note, OpKind::Upsert) => {
            let note: NoteRecord = serde_json::from_str(&op.payload)?;
            validate_note_record(&note)?;
            if note.id != op.entity_id || note.book_id != op.book_id {
                return Err(StoreError::InvalidSyncOp(format!(
                    "note payload (id='{}', book_id='{}') does not match envelope (entity_id='{}', book_id='{}')",
                    note.id, note.book_id, op.entity_id, op.book_id
                )));
            }
        }
        (_, OpKind::Restore) => {
            return Err(StoreError::InvalidSyncOp(format!(
                "{} does not support restore ops",
                op.entity_type.as_str()
            )));
        }
        (_, OpKind::Delete) => {
            let _: serde_json::Value = serde_json::from_str(&op.payload)?;
        }
    }

    Ok(())
}

fn validate_device_id(device_id: &str) -> Result<()> {
    if device_id.is_empty()
        || !device_id
            .bytes()
            .all(|b| b.is_ascii_graphic())
    {
        return Err(StoreError::InvalidSyncOp(format!(
            "invalid device_id '{device_id}'"
        )));
    }
    Ok(())
}

#[inline]
fn is_lower_hex(b: u8) -> bool {
    matches!(b, b'0'..=b'9' | b'a'..=b'f')
}

fn row_to_sync_op(row: &Row<'_>) -> rusqlite::Result<SyncOp> {
    let entity_type_str: String = row.get(3)?;
    let op_kind_str: String = row.get(6)?;
    let entity_type = EntityType::parse_str(&entity_type_str).map_err(|err| {
        rusqlite::Error::FromSqlConversionFailure(3, rusqlite::types::Type::Text, Box::new(err))
    })?;
    let op_kind = OpKind::parse_str(&op_kind_str).map_err(|err| {
        rusqlite::Error::FromSqlConversionFailure(6, rusqlite::types::Type::Text, Box::new(err))
    })?;

    Ok(SyncOp {
        op_id: row.get(0)?,
        hlc_ts: row.get(1)?,
        device_id: row.get(2)?,
        entity_type,
        entity_id: row.get(4)?,
        book_id: row.get(5)?,
        op_kind,
        payload: row.get(7)?,
        created_at: row.get(8)?,
    })
}
