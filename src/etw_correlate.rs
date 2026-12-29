//! FileObject/FileKey handle correlation, pending write attribution buffer,
//! non-disk path filtering, and robust NVMe volume-to-drive mapping.

use std::collections::{HashMap, HashSet, VecDeque};

use chrono::NaiveDate;

use crate::etw::normalize_device_path;
#[cfg(windows)]
use crate::logger;
use crate::smart::DriveInfo;

/// Hard upper bound on entries retained in each handle lookup table (`file_objects` and `file_keys`).
pub const MAX_HANDLE_CACHE_ENTRIES: usize = 200_000;

/// Maximum age (seconds) for which an unresolved write can be retroactively attributed
/// once its handle path becomes known.
pub const UNRESOLVED_ATTRIBUTION_TTL_SECS: i64 = 30;

/// Hard upper bound on buffered unresolved writes awaiting handle resolution.
pub const MAX_PENDING_UNRESOLVED: usize = 50_000;

const NONE_IDX: usize = usize::MAX;

/// Correlated metadata for a kernel `FileObject` or `FileKey` handle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HandleEntry {
    pub volume_prefix: String,
    pub folder_path: String,
    pub drive_id: Option<String>,
    pub is_system_file: bool,
}

struct LruNode<V> {
    key: u64,
    value: Option<V>,
    prev: usize,
    next: usize,
}

/// Compact O(1) bounded LRU map backed by an intrusive doubly-linked list in a `Vec`.
struct LruTable<V> {
    map: HashMap<u64, usize>,
    nodes: Vec<LruNode<V>>,
    free: Vec<usize>,
    head: usize,
    tail: usize,
    max_entries: usize,
}

impl<V> LruTable<V> {
    fn with_capacity(max_entries: usize) -> Self {
        Self {
            map: HashMap::new(),
            nodes: Vec::new(),
            free: Vec::new(),
            head: NONE_IDX,
            tail: NONE_IDX,
            max_entries,
        }
    }

    fn len(&self) -> usize {
        self.map.len()
    }

    fn insert(&mut self, key: u64, value: V) {
        if self.max_entries == 0 {
            return;
        }

        if let Some(&idx) = self.map.get(&key) {
            self.nodes[idx].value = Some(value);
            self.move_to_head(idx);
            return;
        }

        if self.map.len() >= self.max_entries {
            self.evict_tail();
        }

        let idx = if let Some(slot) = self.free.pop() {
            self.nodes[slot] = LruNode {
                key,
                value: Some(value),
                prev: NONE_IDX,
                next: NONE_IDX,
            };
            slot
        } else {
            let idx = self.nodes.len();
            self.nodes.push(LruNode {
                key,
                value: Some(value),
                prev: NONE_IDX,
                next: NONE_IDX,
            });
            idx
        };

        self.map.insert(key, idx);
        self.link_head(idx);
    }

    fn get_touch(&mut self, key: u64) -> Option<&V> {
        let &idx = self.map.get(&key)?;
        self.move_to_head(idx);
        self.nodes[idx].value.as_ref()
    }

    fn touch(&mut self, key: u64) {
        if let Some(&idx) = self.map.get(&key) {
            self.move_to_head(idx);
        }
    }

    fn remove(&mut self, key: u64) -> Option<V> {
        let idx = self.map.remove(&key)?;
        self.unlink(idx);
        let value = self.nodes[idx].value.take();
        self.free.push(idx);
        value
    }

    fn for_each_value_mut<F>(&mut self, mut f: F)
    where
        F: FnMut(&mut V),
    {
        for node in &mut self.nodes {
            if let Some(ref mut v) = node.value {
                f(v);
            }
        }
    }

    fn evict_tail(&mut self) {
        let idx = self.tail;
        if idx == NONE_IDX {
            return;
        }
        let key = self.nodes[idx].key;
        self.map.remove(&key);
        self.unlink(idx);
        self.nodes[idx].value = None;
        self.free.push(idx);
    }

    fn move_to_head(&mut self, idx: usize) {
        if self.head == idx {
            return;
        }
        self.unlink(idx);
        self.link_head(idx);
    }

    fn unlink(&mut self, idx: usize) {
        let prev = self.nodes[idx].prev;
        let next = self.nodes[idx].next;

        if prev != NONE_IDX {
            self.nodes[prev].next = next;
        } else if self.head == idx {
            self.head = next;
        }

        if next != NONE_IDX {
            self.nodes[next].prev = prev;
        } else if self.tail == idx {
            self.tail = prev;
        }

        self.nodes[idx].prev = NONE_IDX;
        self.nodes[idx].next = NONE_IDX;
    }

    fn link_head(&mut self, idx: usize) {
        let old_head = self.head;
        self.nodes[idx].prev = NONE_IDX;
        self.nodes[idx].next = old_head;

        if old_head != NONE_IDX {
            self.nodes[old_head].prev = idx;
        } else {
            self.tail = idx;
        }

        self.head = idx;
    }
}

/// Bounded LRU handle table tracking both kernel `FileObject` and `FileKey` pointers.
pub struct FileHandleMap {
    file_objects: LruTable<HandleEntry>,
    file_keys: LruTable<HandleEntry>,
}

impl Default for FileHandleMap {
    fn default() -> Self {
        Self::new()
    }
}

impl FileHandleMap {
    /// Creates a new handle map with [`MAX_HANDLE_CACHE_ENTRIES`] capacity per table.
    pub fn new() -> Self {
        Self::with_capacity(MAX_HANDLE_CACHE_ENTRIES)
    }

    /// Creates a new handle map with the given per-table maximum entry count.
    pub fn with_capacity(max_entries: usize) -> Self {
        Self {
            file_objects: LruTable::with_capacity(max_entries),
            file_keys: LruTable::with_capacity(max_entries),
        }
    }

    /// Total number of live entries across `file_objects` and `file_keys`.
    pub fn len(&self) -> usize {
        self.file_objects.len() + self.file_keys.len()
    }

    /// Returns `true` when both lookup tables are empty.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Inserts or refreshes a handle entry for non-zero `file_object` and `file_key` pointers.
    pub fn insert(&mut self, file_object: u64, file_key: u64, entry: HandleEntry) {
        if file_object != 0 && file_key != 0 {
            self.file_objects.insert(file_object, entry.clone());
            self.file_keys.insert(file_key, entry);
        } else if file_object != 0 {
            self.file_objects.insert(file_object, entry);
        } else if file_key != 0 {
            self.file_keys.insert(file_key, entry);
        }
    }

    /// Looks up a handle entry by `file_object` (preferred) or `file_key`, marking matched
    /// entries as most recently used.
    pub fn lookup(&mut self, file_object: u64, file_key: u64) -> Option<HandleEntry> {
        if file_object != 0
            && let Some(entry) = self.file_objects.get_touch(file_object)
        {
            if file_key != 0 {
                self.file_keys.touch(file_key);
            }
            return Some(entry.clone());
        }

        if file_key != 0 {
            return self.file_keys.get_touch(file_key).cloned();
        }

        None
    }

    /// Removes entries associated with non-zero `file_object` and `file_key` pointers.
    pub fn remove(&mut self, file_object: u64, file_key: u64) {
        if file_object != 0 {
            self.file_objects.remove(file_object);
        }
        if file_key != 0 {
            self.file_keys.remove(file_key);
        }
    }

    /// Re-resolves `drive_id` for every cached handle using `resolver(&entry.volume_prefix)`.
    pub fn remap_drives<F>(&mut self, mut resolver: F)
    where
        F: FnMut(&str) -> Option<String>,
    {
        self.file_objects.for_each_value_mut(|entry| {
            entry.drive_id = resolver(&entry.volume_prefix);
        });
        self.file_keys.for_each_value_mut(|entry| {
            entry.drive_id = resolver(&entry.volume_prefix);
        });
    }
}

fn strip_prefix_ascii_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    if s.len() < prefix.len() {
        return None;
    }
    let head = s.get(..prefix.len())?;
    if head.eq_ignore_ascii_case(prefix) {
        Some(&s[prefix.len()..])
    } else {
        None
    }
}

fn matches_prefix_boundary_ci(path: &str, prefix: &str) -> bool {
    let p = prefix.trim_end_matches('\\');
    if p.is_empty() {
        return false;
    }
    strip_prefix_ascii_ci(path, p).is_some_and(|after| after.is_empty() || after.starts_with('\\'))
}

/// Returns `true` ONLY when `raw` is positively known to be a non-disk path:
/// `\Device\NamedPipe`, `\Device\Mailslot`, `\Device\Mup`, `\Device\LanmanRedirector`,
/// or a volume prefix present in `removable_volumes` (case-insensitive, boundary-safe).
///
/// Empty/unresolved paths and local/unknown `\Device\HarddiskVolumeN` paths return `false`.
pub fn is_definitely_non_disk_path(raw: &str, removable_volumes: &HashSet<String>) -> bool {
    let trimmed = raw.trim().replace('/', "\\");
    if trimmed.is_empty() {
        return false;
    }

    for excluded in [
        "\\Device\\NamedPipe",
        "\\Device\\Mailslot",
        "\\Device\\Mup",
        "\\Device\\LanmanRedirector",
    ] {
        if matches_prefix_boundary_ci(&trimmed, excluded) {
            return true;
        }
    }

    removable_volumes
        .iter()
        .any(|vol| matches_prefix_boundary_ci(&trimmed, vol))
}

/// Builds the set of NT volume device prefixes backing removable, network, or optical drives
/// (`DRIVE_REMOVABLE = 2`, `DRIVE_REMOTE = 4`, `DRIVE_CDROM = 5`).
#[cfg(windows)]
pub fn build_removable_volume_set() -> HashSet<String> {
    const DRIVE_REMOVABLE: u32 = 2;
    const DRIVE_REMOTE: u32 = 4;
    const DRIVE_CDROM: u32 = 5;

    let mut set = HashSet::new();
    let mut buf = vec![0u16; 1024];

    for letter in b'A'..=b'Z' {
        let drive_type = query_drive_type(letter);
        if matches!(drive_type, DRIVE_REMOVABLE | DRIVE_REMOTE | DRIVE_CDROM) {
            let label = format!("{}:", letter as char);
            if let Some(target) = query_dos_device_path(&label, &mut buf) {
                set.insert(target);
            }
        }
    }

    set
}

#[cfg(not(windows))]
pub fn build_removable_volume_set() -> HashSet<String> {
    HashSet::new()
}

/// Normalizes a raw kernel device path to a folder path with filename stripped and depth
/// capped to 3 folders after the root. Full file names are never returned.
pub fn normalize_folder_path(raw: &str, volume_map: &HashMap<String, String>) -> String {
    normalize_device_path(raw, volume_map)
}

/// A write event buffered temporarily while its `FileObject`/`FileKey` path is unresolved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingWrite {
    pub pid: u32,
    pub start_time: u64,
    pub process_name: String,
    pub file_object: u64,
    pub file_key: u64,
    pub bytes: u64,
    pub ts_secs: i64,
    pub hour_ts: i64,
    pub local_day: NaiveDate,
}

/// A buffered write paired with the handle metadata that later resolved it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedAttribution {
    pub write: PendingWrite,
    pub entry: HandleEntry,
}

/// Bounded 30-second buffer for writes whose handle path has not yet been observed.
pub struct PendingUnresolvedBuffer {
    next_seq: u64,
    max_entries: usize,
    entries: HashMap<u64, PendingWrite>,
    order: VecDeque<u64>,
    by_object: HashMap<u64, Vec<u64>>,
    by_key: HashMap<u64, Vec<u64>>,
}

impl Default for PendingUnresolvedBuffer {
    fn default() -> Self {
        Self::new()
    }
}

impl PendingUnresolvedBuffer {
    /// Creates a new buffer with capacity [`MAX_PENDING_UNRESOLVED`].
    pub fn new() -> Self {
        Self::with_capacity(MAX_PENDING_UNRESOLVED)
    }

    /// Creates a new buffer with the specified maximum entry count.
    pub fn with_capacity(max_entries: usize) -> Self {
        Self {
            next_seq: 0,
            max_entries,
            entries: HashMap::new(),
            order: VecDeque::new(),
            by_object: HashMap::new(),
            by_key: HashMap::new(),
        }
    }

    /// Number of currently buffered unresolved writes.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns `true` when no unresolved writes are buffered.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Buffers a pending write, evicting the oldest entry if the buffer is at capacity.
    pub fn push(&mut self, write: PendingWrite) {
        if self.max_entries == 0 {
            return;
        }

        while self.entries.len() >= self.max_entries {
            let Some(oldest_seq) = self.order.pop_front() else {
                break;
            };
            if let Some(evicted) = self.entries.remove(&oldest_seq) {
                self.remove_from_indexes(&evicted, oldest_seq);
            }
        }

        let seq = self.next_seq;
        self.next_seq = self.next_seq.wrapping_add(1);

        if write.file_object != 0 {
            self.by_object
                .entry(write.file_object)
                .or_default()
                .push(seq);
        }
        if write.file_key != 0 {
            self.by_key.entry(write.file_key).or_default().push(seq);
        }

        self.order.push_back(seq);
        self.entries.insert(seq, write);
    }

    /// Returns and removes all buffered writes matching `file_object` or `file_key` whose
    /// age at `now_secs` is `<= UNRESOLVED_ATTRIBUTION_TTL_SECS` (30s).
    ///
    /// Matching writes older than 30s remain in the buffer so [`Self::expire_older_than`]
    /// can emit them with `drive_id = None` ("Unknown drive") without losing bytes.
    pub fn resolve_for_handle(
        &mut self,
        file_object: u64,
        file_key: u64,
        _entry: &HandleEntry,
        now_secs: i64,
    ) -> Vec<PendingWrite> {
        let mut candidates: Vec<u64> = Vec::new();
        if file_object != 0
            && let Some(seqs) = self.by_object.get(&file_object)
        {
            candidates.extend_from_slice(seqs);
        }
        if file_key != 0
            && let Some(seqs) = self.by_key.get(&file_key)
        {
            candidates.extend_from_slice(seqs);
        }
        if candidates.is_empty() {
            return Vec::new();
        }

        candidates.sort_unstable();
        candidates.dedup();

        let mut resolved = Vec::new();
        for seq in candidates {
            let within_ttl = self
                .entries
                .get(&seq)
                .is_some_and(|w| now_secs.saturating_sub(w.ts_secs) <= UNRESOLVED_ATTRIBUTION_TTL_SECS);
            if within_ttl && let Some(write) = self.entries.remove(&seq) {
                self.remove_from_indexes(&write, seq);
                resolved.push(write);
            }
        }

        self.prune_order_front();
        resolved
    }

    /// Removes and returns all buffered writes strictly older than
    /// [`UNRESOLVED_ATTRIBUTION_TTL_SECS`] (30s) at `now_secs`.
    pub fn expire_older_than(&mut self, now_secs: i64) -> Vec<PendingWrite> {
        let mut expired = Vec::new();
        let mut remaining_order = VecDeque::with_capacity(self.order.len());

        while let Some(seq) = self.order.pop_front() {
            let Some(write) = self.entries.get(&seq) else {
                continue;
            };
            if now_secs.saturating_sub(write.ts_secs) > UNRESOLVED_ATTRIBUTION_TTL_SECS {
                if let Some(removed) = self.entries.remove(&seq) {
                    self.remove_from_indexes(&removed, seq);
                    expired.push(removed);
                }
            } else {
                remaining_order.push_back(seq);
            }
        }

        self.order = remaining_order;
        expired
    }

    fn remove_from_indexes(&mut self, write: &PendingWrite, seq: u64) {
        if write.file_object != 0 {
            remove_seq_from_map(&mut self.by_object, write.file_object, seq);
        }
        if write.file_key != 0 {
            remove_seq_from_map(&mut self.by_key, write.file_key, seq);
        }
    }

    fn prune_order_front(&mut self) {
        while let Some(&front) = self.order.front() {
            if self.entries.contains_key(&front) {
                break;
            }
            self.order.pop_front();
        }
    }
}

fn remove_seq_from_map(map: &mut HashMap<u64, Vec<u64>>, key: u64, seq: u64) {
    let should_remove = if let Some(list) = map.get_mut(&key) {
        if let Some(pos) = list.iter().position(|&s| s == seq) {
            list.swap_remove(pos);
        }
        list.is_empty()
    } else {
        false
    };
    if should_remove {
        map.remove(&key);
    }
}

/// Physical disk metadata collected from Windows storage IOCTLs for matching against `smartctl`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DiskDeviceInfo {
    pub disk_number: u32,
    pub device_serial: Option<String>,
    pub nvme_ascii_serial: Option<String>,
    pub vendor: Option<String>,
    pub model: Option<String>,
}

/// Normalizes identifiers by trimming, stripping whitespace/hyphens/dots/underscores, and lowercasing.
fn normalize_identifier(s: &str) -> String {
    s.trim()
        .chars()
        .filter(|c| !c.is_whitespace() && !matches!(c, '-' | '.' | '_'))
        .flat_map(|c| c.to_lowercase())
        .collect()
}

fn as_hex_identifier(s: &str) -> Option<String> {
    let norm = normalize_identifier(s);
    if norm.len() >= 8 && norm.bytes().all(|b| b.is_ascii_hexdigit()) {
        Some(norm)
    } else {
        None
    }
}

fn shares_nonzero_hex_substring(a: &str, b: &str, min_len: usize) -> bool {
    if a.len() < min_len || b.len() < min_len {
        return false;
    }
    let b_bytes = b.as_bytes();
    for window in b_bytes.windows(min_len) {
        if window.iter().all(|&ch| ch == b'0') {
            continue;
        }
        if let Ok(sub) = std::str::from_utf8(window)
            && a.contains(sub)
        {
            return true;
        }
    }
    false
}

fn match_disk_to_drive_id_with_method(
    info: &DiskDeviceInfo,
    drives: &[DriveInfo],
) -> Option<(String, &'static str)> {
    if drives.is_empty() {
        return None;
    }

    // 1. NVMe Identify Controller ASCII serial (exact normalized match against drive.serial).
    if let Some(ref nvme_serial) = info.nvme_ascii_serial {
        let norm_nvme = normalize_identifier(nvme_serial);
        if !norm_nvme.is_empty() {
            for drive in drives {
                let norm_drive = normalize_identifier(&drive.serial);
                if !norm_drive.is_empty() && norm_drive == norm_nvme {
                    return Some((drive.id.clone(), "nvme_identify_serial"));
                }
            }
        }
    }

    // 2. StorageDeviceProperty serial against drive.serial and drive.id prefix.
    if let Some(ref dev_serial) = info.device_serial {
        let norm_dev = normalize_identifier(dev_serial);
        if !norm_dev.is_empty() {
            for drive in drives {
                let norm_drive = normalize_identifier(&drive.serial);
                if !norm_drive.is_empty() && norm_drive == norm_dev {
                    return Some((drive.id.clone(), "device_serial"));
                }
            }
            if norm_dev.len() >= 4 {
                for drive in drives {
                    let norm_id = normalize_identifier(&drive.id);
                    if norm_id.starts_with(&norm_dev) {
                        return Some((drive.id.clone(), "device_id_prefix"));
                    }
                }
            }
        }
    }

    // 3. EUI-64/NGUID hex substring match (>= 8 non-zero hex chars) ONLY if uniquely matching 1 drive.
    if let Some(dev_hex) = info.device_serial.as_deref().and_then(as_hex_identifier) {
        let mut hex_matches = Vec::new();
        for drive in drives {
            if let Some(drive_hex) = as_hex_identifier(&drive.serial)
                && shares_nonzero_hex_substring(&dev_hex, &drive_hex, 8)
            {
                hex_matches.push(&drive.id);
            }
        }
        if hex_matches.len() == 1 {
            return Some((hex_matches[0].clone(), "eui_hex_substring"));
        }
    }

    // 4. Unique normalized model match (never guess when multiple drives share the same model).
    if let Some(ref model) = info.model {
        let norm_model = normalize_identifier(model);
        let norm_vendor_model = info
            .vendor
            .as_deref()
            .map(|v| {
                let nv = normalize_identifier(v);
                if nv.is_empty() || nv == "nvme" || norm_model.starts_with(&nv) {
                    String::new()
                } else {
                    format!("{nv}{norm_model}")
                }
            })
            .unwrap_or_default();

        if !norm_model.is_empty() {
            let mut model_matches = Vec::new();
            for drive in drives {
                let norm_drive_model = normalize_identifier(&drive.model);
                if norm_drive_model.is_empty() {
                    continue;
                }
                if norm_drive_model == norm_model
                    || (!norm_vendor_model.is_empty() && norm_drive_model == norm_vendor_model)
                {
                    model_matches.push(&drive.id);
                }
            }
            if model_matches.len() == 1 {
                return Some((model_matches[0].clone(), "unique_model"));
            }
        }
    }

    None
}

/// Matches physical disk metadata to a `smartctl` `DriveInfo.id` in strict priority order:
/// 1. `nvme_ascii_serial` normalized against `drive.serial`
/// 2. `device_serial` normalized against `drive.serial` and `drive.id` prefix
/// 3. Unique EUI-64/NGUID hex substring match (>= 8 non-zero hex chars)
/// 4. Unique normalized `model` match (returns `None` when ambiguous across duplicate models)
pub fn match_disk_to_drive_id(info: &DiskDeviceInfo, drives: &[DriveInfo]) -> Option<String> {
    match_disk_to_drive_id_with_method(info, drives).map(|(id, _)| id)
}

#[cfg(any(windows, test))]
fn extract_c_string(buf: &[u8], offset_pos: usize) -> Option<String> {
    if buf.len() < offset_pos + 4 {
        return None;
    }
    let offset = u32::from_ne_bytes(buf[offset_pos..offset_pos + 4].try_into().ok()?) as usize;
    if offset == 0 || offset >= buf.len() {
        return None;
    }
    let slice = &buf[offset..];
    let end = slice.iter().position(|&b| b == 0).unwrap_or(slice.len());
    let s = String::from_utf8_lossy(&slice[..end]).trim().to_string();
    if s.is_empty() { None } else { Some(s) }
}

#[cfg(any(windows, test))]
fn parse_storage_device_descriptor(disk_number: u32, buf: &[u8]) -> DiskDeviceInfo {
    // STORAGE_DEVICE_DESCRIPTOR offsets from winioctl.h:
    // Version (0), Size (4), DeviceType (8), DeviceTypeModifier (9),
    // RemovableMedia (10), CommandQueueing (11),
    // VendorIdOffset (12), ProductIdOffset (16), ProductRevisionOffset (20), SerialNumberOffset (24).
    const VENDOR_OFFSET_POS: usize = 12;
    const PRODUCT_OFFSET_POS: usize = 16;
    const SERIAL_OFFSET_POS: usize = 24;

    DiskDeviceInfo {
        disk_number,
        device_serial: extract_c_string(buf, SERIAL_OFFSET_POS),
        nvme_ascii_serial: None,
        vendor: extract_c_string(buf, VENDOR_OFFSET_POS),
        model: extract_c_string(buf, PRODUCT_OFFSET_POS),
    }
}

#[cfg(any(windows, test))]
fn parse_nvme_identify_serial_from_descriptor(buf: &[u8]) -> Option<String> {
    // STORAGE_PROTOCOL_DATA_DESCRIPTOR layout:
    //   Version: u32 (0..4)
    //   Size: u32 (4..8)
    //   ProtocolSpecificData: STORAGE_PROTOCOL_SPECIFIC_DATA (8..48, 40 bytes)
    //     ProtocolDataOffset is at byte 16 of ProtocolSpecificData (buf[24..28]),
    //     relative to the start of ProtocolSpecificData (buf[8]).
    //     ProtocolDataLength is at byte 20 of ProtocolSpecificData (buf[28..32]).
    const PROTOCOL_DATA_START: usize = 8;
    const PROTOCOL_DATA_SIZE: usize = 40;
    const OFFSET_FIELD_POS: usize = PROTOCOL_DATA_START + 16;
    const LENGTH_FIELD_POS: usize = PROTOCOL_DATA_START + 20;

    if buf.len() < PROTOCOL_DATA_START + PROTOCOL_DATA_SIZE {
        return None;
    }

    let data_offset =
        u32::from_ne_bytes(buf[OFFSET_FIELD_POS..OFFSET_FIELD_POS + 4].try_into().ok()?) as usize;
    let data_length =
        u32::from_ne_bytes(buf[LENGTH_FIELD_POS..LENGTH_FIELD_POS + 4].try_into().ok()?) as usize;

    if data_offset < PROTOCOL_DATA_SIZE || data_length < 24 {
        return None;
    }

    let payload_start = PROTOCOL_DATA_START.checked_add(data_offset)?;
    let payload_end = payload_start.checked_add(data_length)?;
    if payload_end > buf.len() {
        return None;
    }

    // NVMe Identify Controller bytes 4..24 contain the 20-byte ASCII serial number.
    let serial_bytes = &buf[payload_start + 4..payload_start + 24];
    let end = serial_bytes
        .iter()
        .position(|&b| b == 0)
        .unwrap_or(serial_bytes.len());
    let serial = String::from_utf8_lossy(&serial_bytes[..end])
        .trim()
        .to_string();
    if serial.is_empty() {
        None
    } else {
        Some(serial)
    }
}

/// Queries the NVMe Identify Controller ASCII serial number (bytes 4..24) for `\\.\PhysicalDrive{N}`
/// via `IOCTL_STORAGE_QUERY_PROPERTY` (`StorageAdapterProtocolSpecificProperty`).
#[cfg(windows)]
pub fn query_nvme_identify_serial(disk_number: u32) -> Option<String> {
    const IOCTL_STORAGE_QUERY_PROPERTY: u32 = 0x002D_1400;
    const STORAGE_ADAPTER_PROTOCOL_SPECIFIC_PROPERTY: u32 = 49;
    const PROPERTY_STANDARD_QUERY: u32 = 0;
    const PROTOCOL_TYPE_NVME: u32 = 3;
    const NVME_DATA_TYPE_IDENTIFY: u32 = 1;
    const NVME_IDENTIFY_CNS_CONTROLLER: u32 = 1;
    const NVME_IDENTIFY_DATA_LEN: usize = 4096;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct StorageProtocolSpecificData {
        protocol_type: u32,
        data_type: u32,
        protocol_data_request_value: u32,
        protocol_data_request_sub_value: u32,
        protocol_data_offset: u32,
        protocol_data_length: u32,
        fixed_protocol_return_data: u32,
        protocol_data_request_sub_value2: u32,
        protocol_data_request_sub_value3: u32,
        protocol_data_request_sub_value4: u32,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct StoragePropertyQueryHeader {
        property_id: u32,
        query_type: u32,
        protocol_specific_data: StorageProtocolSpecificData,
    }

    const _: () = assert!(std::mem::size_of::<StorageProtocolSpecificData>() == 40);
    const _: () = assert!(std::mem::size_of::<StoragePropertyQueryHeader>() == 48);

    let path = format!("\\\\.\\PhysicalDrive{disk_number}");
    let handle = open_physical_drive_query_handle(&path)?;

    let header = StoragePropertyQueryHeader {
        property_id: STORAGE_ADAPTER_PROTOCOL_SPECIFIC_PROPERTY,
        query_type: PROPERTY_STANDARD_QUERY,
        protocol_specific_data: StorageProtocolSpecificData {
            protocol_type: PROTOCOL_TYPE_NVME,
            data_type: NVME_DATA_TYPE_IDENTIFY,
            protocol_data_request_value: NVME_IDENTIFY_CNS_CONTROLLER,
            protocol_data_request_sub_value: 0,
            protocol_data_offset: std::mem::size_of::<StorageProtocolSpecificData>() as u32,
            protocol_data_length: NVME_IDENTIFY_DATA_LEN as u32,
            fixed_protocol_return_data: 0,
            protocol_data_request_sub_value2: 0,
            protocol_data_request_sub_value3: 0,
            protocol_data_request_sub_value4: 0,
        },
    };

    let total_len = std::mem::size_of::<StoragePropertyQueryHeader>() + NVME_IDENTIFY_DATA_LEN;
    let mut buf = vec![0u8; total_len];
    // SAFETY: `header` is a POD `#[repr(C)]` struct and `buf.len() >= size_of::<StoragePropertyQueryHeader>()`.
    unsafe {
        std::ptr::copy_nonoverlapping(
            (&header as *const StoragePropertyQueryHeader) as *const u8,
            buf.as_mut_ptr(),
            std::mem::size_of::<StoragePropertyQueryHeader>(),
        );
    }

    let mut bytes_returned: u32 = 0;
    // SAFETY: `handle` is valid; `buf` is initialized and writable for `total_len` bytes.
    let ok = unsafe {
        DeviceIoControl(
            handle,
            IOCTL_STORAGE_QUERY_PROPERTY,
            buf.as_ptr() as *const std::ffi::c_void,
            total_len as u32,
            buf.as_mut_ptr() as *mut std::ffi::c_void,
            total_len as u32,
            &mut bytes_returned,
            std::ptr::null_mut(),
        )
    };

    // SAFETY: Always close the handle returned by `CreateFileW`.
    unsafe {
        CloseHandle(handle);
    }

    if ok == 0 {
        return None;
    }

    let returned = (bytes_returned as usize).min(buf.len());
    parse_nvme_identify_serial_from_descriptor(&buf[..returned])
}

#[cfg(not(windows))]
pub fn query_nvme_identify_serial(_disk_number: u32) -> Option<String> {
    None
}

#[cfg(windows)]
fn query_disk_device_info(disk_number: u32) -> DiskDeviceInfo {
    const IOCTL_STORAGE_QUERY_PROPERTY: u32 = 0x002D_1400;
    const STORAGE_DEVICE_PROPERTY: u32 = 0;
    const PROPERTY_STANDARD_QUERY: u32 = 0;

    #[repr(C)]
    struct StoragePropertyQuery {
        property_id: u32,
        query_type: u32,
        additional_parameters: [u8; 4],
    }

    let mut info = DiskDeviceInfo {
        disk_number,
        ..DiskDeviceInfo::default()
    };

    let path = format!("\\\\.\\PhysicalDrive{disk_number}");
    if let Some(handle) = open_device_metadata_handle(&path) {
        let query = StoragePropertyQuery {
            property_id: STORAGE_DEVICE_PROPERTY,
            query_type: PROPERTY_STANDARD_QUERY,
            additional_parameters: [0; 4],
        };
        let mut out_buf = vec![0u8; 4096];
        let mut bytes_returned: u32 = 0;

        // SAFETY: `handle` is valid, `query` is initialized `#[repr(C)]`, `out_buf` is writable.
        let ok = unsafe {
            DeviceIoControl(
                handle,
                IOCTL_STORAGE_QUERY_PROPERTY,
                (&query as *const StoragePropertyQuery) as *const std::ffi::c_void,
                std::mem::size_of::<StoragePropertyQuery>() as u32,
                out_buf.as_mut_ptr() as *mut std::ffi::c_void,
                out_buf.len() as u32,
                &mut bytes_returned,
                std::ptr::null_mut(),
            )
        };

        // SAFETY: Always close the handle returned by `CreateFileW`.
        unsafe {
            CloseHandle(handle);
        }

        if ok != 0 {
            let returned = (bytes_returned as usize).min(out_buf.len());
            info = parse_storage_device_descriptor(disk_number, &out_buf[..returned]);
        }
    }

    info.nvme_ascii_serial = query_nvme_identify_serial(disk_number);
    info
}

/// Builds a map from Windows physical disk numbers (`PhysicalDrive{N}`) to `smartctl` `DriveInfo.id`.
#[cfg(windows)]
pub fn build_disk_number_to_drive_map(drives: &[DriveInfo]) -> HashMap<u32, String> {
    const DRIVE_FIXED: u32 = 3;
    let mut map = HashMap::new();
    if drives.is_empty() {
        return map;
    }

    let mut seen_disks = HashSet::new();
    for letter in b'A'..=b'Z' {
        if query_drive_type(letter) != DRIVE_FIXED {
            continue;
        }
        let Some(disks) = query_volume_disk_numbers(letter) else {
            continue;
        };
        for disk_num in disks {
            if !seen_disks.insert(disk_num) {
                continue;
            }
            let info = query_disk_device_info(disk_num);
            if let Some((drive_id, method)) = match_disk_to_drive_id_with_method(&info, drives) {
                logger::log_info(&format!(
                    "Mapped PhysicalDrive{disk_num} -> drive '{drive_id}' via {method}"
                ));
                map.insert(disk_num, drive_id);
            } else {
                logger::log_warn(&format!(
                    "Unmapped PhysicalDrive{disk_num} (model={:?}, has_nvme_serial={}, has_device_serial={})",
                    info.model,
                    info.nvme_ascii_serial.is_some(),
                    info.device_serial.is_some()
                ));
            }
        }
    }

    map
}

#[cfg(not(windows))]
pub fn build_disk_number_to_drive_map(_drives: &[DriveInfo]) -> HashMap<u32, String> {
    HashMap::new()
}

/// Builds a robust map from fixed-volume NT prefixes (e.g. `\Device\HarddiskVolume3`) to
/// `smartctl` `DriveInfo.id` (or `"multiple"` for spanned volumes).
#[cfg(windows)]
pub fn build_volume_to_drive_map_robust(drives: &[DriveInfo]) -> HashMap<String, String> {
    const DRIVE_FIXED: u32 = 3;
    let mut map = HashMap::new();
    if drives.is_empty() {
        return map;
    }

    let mut dos_buf = vec![0u16; 1024];
    let mut disk_cache: HashMap<u32, Option<(String, &'static str)>> = HashMap::new();

    for letter in b'A'..=b'Z' {
        if query_drive_type(letter) != DRIVE_FIXED {
            continue;
        }
        let drive_label = format!("{}:", letter as char);
        let Some(nt_volume) = query_dos_device_path(&drive_label, &mut dos_buf) else {
            continue;
        };
        let Some(disks) = query_volume_disk_numbers(letter) else {
            logger::log_warn(&format!(
                "Could not query disk extents for fixed volume {drive_label} ({nt_volume})"
            ));
            continue;
        };

        let unique_disks: HashSet<u32> = disks.into_iter().collect();
        if unique_disks.is_empty() {
            continue;
        }
        if unique_disks.len() > 1 {
            logger::log_info(&format!(
                "Mapped multi-disk volume {drive_label} ({nt_volume}) -> 'multiple' (disks: {unique_disks:?})"
            ));
            map.insert(nt_volume, String::from("multiple"));
            continue;
        }

        let Some(&disk_num) = unique_disks.iter().next() else {
            continue;
        };

        let resolved = disk_cache.entry(disk_num).or_insert_with(|| {
            let info = query_disk_device_info(disk_num);
            let m = match_disk_to_drive_id_with_method(&info, drives);
            if m.is_none() {
                logger::log_warn(&format!(
                    "Unmapped fixed volume {drive_label} ({nt_volume}) on PhysicalDrive{disk_num} (model={:?}, has_nvme_serial={}, has_device_serial={})",
                    info.model,
                    info.nvme_ascii_serial.is_some(),
                    info.device_serial.is_some()
                ));
            }
            m
        });

        if let Some((drive_id, method)) = resolved.as_ref() {
            logger::log_info(&format!(
                "Mapped fixed volume {drive_label} ({nt_volume}) -> PhysicalDrive{disk_num} -> drive '{drive_id}' via {method}"
            ));
            map.insert(nt_volume, drive_id.clone());
        }
    }

    map
}

#[cfg(not(windows))]
pub fn build_volume_to_drive_map_robust(_drives: &[DriveInfo]) -> HashMap<String, String> {
    HashMap::new()
}

#[cfg(windows)]
fn query_drive_type(letter: u8) -> u32 {
    let root = format!("{}:\\", letter as char);
    let wide_root: Vec<u16> = root.encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: `wide_root` is null-terminated UTF-16.
    unsafe { GetDriveTypeW(wide_root.as_ptr()) }
}

#[cfg(windows)]
fn query_dos_device_path(drive_label: &str, buf: &mut [u16]) -> Option<String> {
    let wide_name: Vec<u16> = drive_label.encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: `wide_name` is null-terminated UTF-16 and `buf` is writable for `buf.len()` units.
    let len = unsafe { QueryDosDeviceW(wide_name.as_ptr(), buf.as_mut_ptr(), buf.len() as u32) };
    if len == 0 {
        return None;
    }
    let slice = &buf[..(len as usize).min(buf.len())];
    let end = slice.iter().position(|&c| c == 0).unwrap_or(slice.len());
    let target = String::from_utf16_lossy(&slice[..end]);
    if target.is_empty() {
        None
    } else {
        Some(target)
    }
}

#[cfg(windows)]
fn open_device_metadata_handle(path: &str) -> Option<*mut std::ffi::c_void> {
    open_device_handle(path, 0)
}

#[cfg(windows)]
fn open_physical_drive_query_handle(path: &str) -> Option<*mut std::ffi::c_void> {
    const GENERIC_READ: u32 = 0x8000_0000;
    open_device_handle(path, GENERIC_READ).or_else(|| open_device_handle(path, 0))
}

#[cfg(windows)]
fn open_device_handle(path: &str, desired_access: u32) -> Option<*mut std::ffi::c_void> {
    const FILE_SHARE_READ: u32 = 0x0000_0001;
    const FILE_SHARE_WRITE: u32 = 0x0000_0002;
    const OPEN_EXISTING: u32 = 3;
    let invalid = -1isize as *mut std::ffi::c_void;

    let wide: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: `wide` is null-terminated UTF-16.
    let handle = unsafe {
        CreateFileW(
            wide.as_ptr(),
            desired_access,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            std::ptr::null(),
            OPEN_EXISTING,
            0,
            std::ptr::null_mut(),
        )
    };
    if handle.is_null() || handle == invalid {
        None
    } else {
        Some(handle)
    }
}

#[cfg(windows)]
fn query_volume_disk_numbers(letter: u8) -> Option<Vec<u32>> {
    const IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS: u32 = 0x0056_0000;
    const ERROR_MORE_DATA: u32 = 234;
    const HEADER_SIZE: usize = 8;
    const EXTENT_SIZE: usize = 24;

    let device_path = format!("\\\\.\\{}:", letter as char);
    let handle = open_device_metadata_handle(&device_path)?;

    let mut buf = vec![0u64; 128];
    let mut bytes_returned: u32 = 0;

    // SAFETY: `handle` is valid, `buf` is 8-byte aligned and writable for `buf.len() * 8` bytes.
    let mut ok = unsafe {
        DeviceIoControl(
            handle,
            IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS,
            std::ptr::null(),
            0,
            buf.as_mut_ptr() as *mut std::ffi::c_void,
            (buf.len() * 8) as u32,
            &mut bytes_returned,
            std::ptr::null_mut(),
        )
    };

    if ok == 0 && unsafe { GetLastError() } == ERROR_MORE_DATA {
        let first_word = (buf[0] & 0xFFFF_FFFF) as usize;
        let needed_bytes = HEADER_SIZE
            .saturating_add(first_word.saturating_mul(EXTENT_SIZE))
            .min(65_536);
        let needed_u64s = needed_bytes.div_ceil(8).max(128);
        buf.resize(needed_u64s, 0);
        bytes_returned = 0;
        // SAFETY: `buf` is resized and 8-byte aligned.
        ok = unsafe {
            DeviceIoControl(
                handle,
                IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS,
                std::ptr::null(),
                0,
                buf.as_mut_ptr() as *mut std::ffi::c_void,
                (buf.len() * 8) as u32,
                &mut bytes_returned,
                std::ptr::null_mut(),
            )
        };
    }

    // SAFETY: Always close the handle returned by `CreateFileW`.
    unsafe {
        CloseHandle(handle);
    }

    if ok == 0 {
        return None;
    }

    let returned = bytes_returned as usize;
    if returned < HEADER_SIZE {
        return None;
    }

    // SAFETY: `buf` is alive for `returned` bytes bounded by `buf.len() * 8`.
    let bytes = unsafe {
        std::slice::from_raw_parts(buf.as_ptr() as *const u8, returned.min(buf.len() * 8))
    };
    let num_extents = u32::from_ne_bytes(bytes[0..4].try_into().ok()?) as usize;
    let mut disks = Vec::new();
    for i in 0..num_extents {
        let offset = HEADER_SIZE + i * EXTENT_SIZE;
        if offset + 4 > bytes.len() {
            break;
        }
        let disk_num = u32::from_ne_bytes(bytes[offset..offset + 4].try_into().ok()?);
        disks.push(disk_num);
    }
    Some(disks)
}

#[cfg(windows)]
unsafe extern "system" {
    fn QueryDosDeviceW(lp_device_name: *const u16, lp_target_path: *mut u16, ucch_max: u32) -> u32;
    fn GetDriveTypeW(lp_root_path_name: *const u16) -> u32;
    fn CreateFileW(
        lp_file_name: *const u16,
        dw_desired_access: u32,
        dw_share_mode: u32,
        lp_security_attributes: *const std::ffi::c_void,
        dw_creation_disposition: u32,
        dw_flags_and_attributes: u32,
        h_template_file: *mut std::ffi::c_void,
    ) -> *mut std::ffi::c_void;
    fn DeviceIoControl(
        h_device: *mut std::ffi::c_void,
        dw_io_control_code: u32,
        lp_in_buffer: *const std::ffi::c_void,
        n_in_buffer_size: u32,
        lp_out_buffer: *mut std::ffi::c_void,
        n_out_buffer_size: u32,
        lp_bytes_returned: *mut u32,
        lp_overlapped: *mut std::ffi::c_void,
    ) -> i32;
    fn GetLastError() -> u32;
    fn CloseHandle(h_object: *mut std::ffi::c_void) -> i32;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_entry(folder: &str, drive_id: Option<&str>) -> HandleEntry {
        HandleEntry {
            volume_prefix: "\\Device\\HarddiskVolume1".to_string(),
            folder_path: folder.to_string(),
            drive_id: drive_id.map(str::to_string),
            is_system_file: false,
        }
    }

    fn sample_drive(id: &str, serial: &str, model: &str) -> DriveInfo {
        DriveInfo {
            id: id.to_string(),
            serial: serial.to_string(),
            model: model.to_string(),
            capacity_bytes: 1_000_000_000_000,
            protocol: "NVMe".to_string(),
            device_path: "/dev/nvme0".to_string(),
            nickname: None,
            enabled: true,
        }
    }

    #[test]
    fn lru_evicts_least_recently_used_entry() {
        let mut map = FileHandleMap::with_capacity(2);
        map.insert(1, 0, sample_entry("C:\\a", Some("d1")));
        map.insert(2, 0, sample_entry("C:\\b", Some("d1")));
        assert_eq!(map.len(), 2);

        // Touch key 1 so key 2 becomes least recently used.
        assert_eq!(
            map.lookup(1, 0).as_ref().map(|e| e.folder_path.as_str()),
            Some("C:\\a")
        );

        // Insert key 3 -> must evict key 2, keeping 1 and 3.
        map.insert(3, 0, sample_entry("C:\\c", Some("d1")));
        assert_eq!(map.len(), 2);
        assert!(map.lookup(2, 0).is_none());
        assert_eq!(
            map.lookup(1, 0).as_ref().map(|e| e.folder_path.as_str()),
            Some("C:\\a")
        );
        assert_eq!(
            map.lookup(3, 0).as_ref().map(|e| e.folder_path.as_str()),
            Some("C:\\c")
        );

        // Remap updates live entries.
        map.remap_drives(|_| Some("remapped".to_string()));
        assert_eq!(
            map.lookup(1, 0).and_then(|e| e.drive_id),
            Some("remapped".to_string())
        );
    }

    #[test]
    fn remove_clears_file_object_and_file_key() {
        let mut map = FileHandleMap::with_capacity(4);
        map.insert(10, 200, sample_entry("C:\\work", Some("d1")));
        assert_eq!(map.len(), 2);

        assert!(map.lookup(10, 0).is_some());
        assert!(map.lookup(0, 200).is_some());

        map.remove(10, 200);
        assert_eq!(map.len(), 0);
        assert!(map.is_empty());
        assert!(map.lookup(10, 0).is_none());
        assert!(map.lookup(0, 200).is_none());
        assert!(map.lookup(10, 200).is_none());
    }

    #[test]
    fn non_disk_filter_keeps_unresolved_and_excludes_known_non_disk() {
        let mut removable = HashSet::new();
        removable.insert("\\Device\\HarddiskVolume4".to_string());

        // Empty/unresolved and local/unknown HarddiskVolume paths must NOT be excluded.
        assert!(!is_definitely_non_disk_path("", &removable));
        assert!(!is_definitely_non_disk_path("   ", &removable));
        assert!(!is_definitely_non_disk_path(
            "\\Device\\HarddiskVolume3\\Users\\app\\data.bin",
            &removable
        ));
        // Boundary safety: Volume4 must not exclude Volume40.
        assert!(!is_definitely_non_disk_path(
            "\\Device\\HarddiskVolume40\\local.dat",
            &removable
        ));

        // Positively known non-disk devices and removable volumes must be excluded.
        assert!(is_definitely_non_disk_path(
            "\\Device\\NamedPipe\\mojo.123",
            &removable
        ));
        assert!(is_definitely_non_disk_path(
            "\\device\\mailslot\\probe",
            &removable
        ));
        assert!(is_definitely_non_disk_path(
            "\\Device\\Mup\\server\\share\\file.bin",
            &removable
        ));
        assert!(is_definitely_non_disk_path(
            "\\Device\\LanmanRedirector\\server\\share",
            &removable
        ));
        assert!(is_definitely_non_disk_path(
            "\\Device\\HarddiskVolume4\\usb\\photo.jpg",
            &removable
        ));
    }

    #[test]
    fn pending_buffer_reattributes_within_30s_and_expires_after() {
        let day = NaiveDate::from_ymd_opt(2026, 12, 29).unwrap();
        let mut buf = PendingUnresolvedBuffer::new();

        buf.push(PendingWrite {
            pid: 100,
            start_time: 1,
            process_name: "app.exe".to_string(),
            file_object: 11,
            file_key: 22,
            bytes: 4096,
            ts_secs: 100,
            hour_ts: 0,
            local_day: day,
        });
        buf.push(PendingWrite {
            pid: 101,
            start_time: 2,
            process_name: "old.exe".to_string(),
            file_object: 33,
            file_key: 44,
            bytes: 8192,
            ts_secs: 60,
            hour_ts: 0,
            local_day: day,
        });
        buf.push(PendingWrite {
            pid: 102,
            start_time: 3,
            process_name: "stale_match.exe".to_string(),
            file_object: 11,
            file_key: 55,
            bytes: 2048,
            ts_secs: 69,
            hour_ts: 0,
            local_day: day,
        });

        assert_eq!(buf.len(), 3);

        // At now = 130:
        // - ts=100 (age 30) matches file_object=11 and is <= 30s -> resolved & removed.
        // - ts=69  (age 61) matches file_object=11 but is > 30s -> left for expiry.
        // - ts=60  (age 70) does not match -> left for expiry.
        let entry = sample_entry("C:\\Users\\app", Some("drive_a"));
        let resolved = buf.resolve_for_handle(11, 22, &entry, 130);
        assert_eq!(resolved.len(), 1);
        assert_eq!(resolved[0].pid, 100);
        assert_eq!(resolved[0].bytes, 4096);
        assert_eq!(buf.len(), 2);

        let expired = buf.expire_older_than(130);
        assert_eq!(expired.len(), 2);
        assert_eq!(expired[0].pid, 101);
        assert_eq!(expired[1].pid, 102);
        assert!(buf.is_empty());
    }

    #[test]
    fn match_disk_to_drive_id_handles_nvme_eui_with_identify_serial_and_unique_model() {
        let drives = vec![
            sample_drive("d_samsung", "S64JNF0R123456", "Samsung SSD 980 PRO 1TB"),
            sample_drive("d_crucial", "2240E66D9999", "CT1000P3PSSD8"),
        ];

        // StorageDeviceProperty reports EUI-64 with underscores and trailing dot,
        // while NVMe Identify Controller supplies the real ASCII serial.
        let info_by_identify = DiskDeviceInfo {
            disk_number: 0,
            device_serial: Some("DEAD_BEEF_AAAA_BBBB.".to_string()),
            nvme_ascii_serial: Some("s64j-nf0r 123456".to_string()),
            vendor: Some("NVMe".to_string()),
            model: Some("Samsung SSD 980 PRO 1TB".to_string()),
        };
        assert_eq!(
            match_disk_to_drive_id(&info_by_identify, &drives),
            Some("d_samsung".to_string())
        );

        // When NVMe Identify is unavailable and device_serial is an unrelated NGUID,
        // unique model match resolves the drive.
        let info_by_model = DiskDeviceInfo {
            disk_number: 1,
            device_serial: Some("0000_0000_0000_0001_00A0_CCCC_DDDD_EEEE.".to_string()),
            nvme_ascii_serial: None,
            vendor: None,
            model: Some("CT1000P3PSSD8".to_string()),
        };
        assert_eq!(
            match_disk_to_drive_id(&info_by_model, &drives),
            Some("d_crucial".to_string())
        );

        // Verify descriptor parser reads VendorIdOffset (12), ProductIdOffset (16), SerialNumberOffset (24).
        let mut desc = vec![0u8; 128];
        desc[12..16].copy_from_slice(&40u32.to_ne_bytes());
        desc[16..20].copy_from_slice(&50u32.to_ne_bytes());
        desc[24..28].copy_from_slice(&80u32.to_ne_bytes());
        desc[40..44].copy_from_slice(b"NVMe");
        desc[50..63].copy_from_slice(b"CT1000P3PSSD8");
        desc[80..100].copy_from_slice(b"DEAD_BEEF_AAAA_BBBB.");
        let parsed = parse_storage_device_descriptor(2, &desc);
        assert_eq!(parsed.vendor.as_deref(), Some("NVMe"));
        assert_eq!(parsed.model.as_deref(), Some("CT1000P3PSSD8"));
        assert_eq!(
            parsed.device_serial.as_deref(),
            Some("DEAD_BEEF_AAAA_BBBB.")
        );

        // Verify NVMe Identify Controller serial extraction from STORAGE_PROTOCOL_DATA_DESCRIPTOR.
        let mut id_buf = vec![0u8; 48 + 4096];
        id_buf[24..28].copy_from_slice(&40u32.to_ne_bytes());
        id_buf[28..32].copy_from_slice(&4096u32.to_ne_bytes());
        id_buf[48 + 4..48 + 24].copy_from_slice(b"S64JNF0R123456      ");
        assert_eq!(
            parse_nvme_identify_serial_from_descriptor(&id_buf).as_deref(),
            Some("S64JNF0R123456")
        );
    }

    #[test]
    fn match_disk_to_drive_id_refuses_ambiguous_duplicate_models() {
        let drives = vec![
            sample_drive("d_first", "SERIAL_ONE", "Samsung SSD 990 PRO 2TB"),
            sample_drive("d_second", "SERIAL_TWO", "Samsung SSD 990 PRO 2TB"),
        ];

        let ambiguous = DiskDeviceInfo {
            disk_number: 0,
            device_serial: Some("DEAD_BEEF_1111_2222.".to_string()),
            nvme_ascii_serial: None,
            vendor: Some("Samsung".to_string()),
            model: Some("Samsung SSD 990 PRO 2TB".to_string()),
        };

        assert_eq!(match_disk_to_drive_id(&ambiguous, &drives), None);
    }
}
