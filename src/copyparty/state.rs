//! Persistent file index, search, up2k resumable upload registry, SHA-512 dedup, shares, and transfer tracking.

use super::config::{normalize_vpath, Perms};
use super::vfs::{meta_mtime_unix, now_unix, relative_to_root, sanitize_filename, set_file_mtime, vjoin, Vfs};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha512};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, RwLock};

const MAX_CHUNK_HASHES: usize = 512 * 1024;
const B64_URL: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

/// URL-safe Base64 encoding (RFC 4648 §5, no padding for 33-byte SHA-512 prefixes = 44 chars).
pub fn ub64_encode(input: &[u8]) -> String {
    let mut out = String::with_capacity((input.len() + 2) / 3 * 4);
    let mut i = 0;
    while i + 3 <= input.len() {
        let n = ((input[i] as u32) << 16) | ((input[i + 1] as u32) << 8) | (input[i + 2] as u32);
        out.push(B64_URL[((n >> 18) & 63) as usize] as char);
        out.push(B64_URL[((n >> 12) & 63) as usize] as char);
        out.push(B64_URL[((n >> 6) & 63) as usize] as char);
        out.push(B64_URL[(n & 63) as usize] as char);
        i += 3;
    }
    let rem = input.len() - i;
    if rem == 1 {
        let n = (input[i] as u32) << 16;
        out.push(B64_URL[((n >> 18) & 63) as usize] as char);
        out.push(B64_URL[((n >> 12) & 63) as usize] as char);
        out.push_str("==");
    } else if rem == 2 {
        let n = ((input[i] as u32) << 16) | ((input[i + 1] as u32) << 8);
        out.push(B64_URL[((n >> 18) & 63) as usize] as char);
        out.push(B64_URL[((n >> 12) & 63) as usize] as char);
        out.push(B64_URL[((n >> 6) & 63) as usize] as char);
        out.push('=');
    }
    out
}

/// Exact port of `copyparty.up2k.up2k_chunksize`.
pub fn up2k_chunksize(filesize: u64) -> u64 {
    let mut chunksize: u64 = 1024 * 1024;
    let mut stepsize: u64 = 512 * 1024;
    loop {
        for mul in [1u64, 2u64] {
            let nchunks = filesize.div_ceil(chunksize);
            if nchunks <= 256 || (chunksize >= 32 * 1024 * 1024 && nchunks <= 4096) {
                return chunksize;
            }
            chunksize += stepsize;
            stepsize *= mul;
        }
    }
}

pub fn up2k_chunk_hash(data: &[u8]) -> String {
    let digest = Sha512::digest(data);
    ub64_encode(&digest[..33])
}

pub fn up2k_wark_from_hashlist(salt: &str, filesize: u64, hashes: &[String]) -> String {
    let mut h = Sha512::new();
    h.update(salt.as_bytes());
    h.update(b"\n");
    h.update(filesize.to_string().as_bytes());
    for ch in hashes {
        h.update(b"\n");
        h.update(ch.as_bytes());
    }
    ub64_encode(&h.finalize()[..33])
}

pub fn up2k_wark_from_metadata(salt: &str, size: u64, lmod: u64, prel: &str, name: &str) -> String {
    let mut h = Sha512::new();
    h.update(format!("{salt}\n{lmod}\n{size}\n{prel}\n{name}").as_bytes());
    let encoded = ub64_encode(&h.finalize());
    format!("#{}", &encoded[..43.min(encoded.len())])
}

pub fn is_valid_chunk_hash(s: &str) -> bool {
    s.len() == 44 && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct IndexEntry {
    pub wark: String,
    pub dwrk: String,
    pub vtop: String,
    pub prel: String,
    pub name: String,
    pub size: u64,
    pub lmod: u64,
    pub ip: String,
    pub at: u64,
    pub user: String,
}

impl IndexEntry {
    pub fn vpath(&self) -> String {
        vjoin(&vjoin(&self.vtop, &self.prel), &self.name)
    }

    pub fn key(&self) -> String {
        format!("{}\n{}\n{}", self.vtop, self.prel, self.name)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ShareRecord {
    pub key: String,
    pub pw_hash: String,
    pub vpath: String,
    pub perms: String,
    /// Empty means full directory share; non-empty restricts to listed filenames inside `vpath`.
    pub files: Vec<String>,
    pub owner: String,
    pub created_at: u64,
    /// 0 means never expires.
    pub expires_at: u64,
}

impl ShareRecord {
    pub fn is_expired(&self, now: u64) -> bool {
        self.expires_at != 0 && self.expires_at <= now
    }

    pub fn parsed_perms(&self) -> Perms {
        Perms::parse(&self.perms).unwrap_or(Perms::NONE)
    }
}

#[derive(Clone, Debug)]
pub struct ActiveTransfer {
    pub id: u64,
    pub is_upload: bool,
    pub vdir: String,
    pub filename: String,
    pub total: u64,
    pub done: u64,
    pub started_at: u64,
    pub updated_at: u64,
}

#[derive(Clone, Debug)]
pub struct Up2kJob {
    pub wark: String,
    pub dwrk: String,
    pub vtop: String,
    pub ptop: PathBuf,
    pub prel: String,
    pub name: String,
    pub tnam: String,
    pub size: u64,
    pub lmod: u64,
    pub chunk_size: u64,
    pub hashes: Vec<String>,
    pub need: Vec<String>,
    pub busy: HashSet<String>,
    pub ip: String,
    pub user: String,
    pub at: u64,
    pub subc_offsets: HashMap<String, u64>,
}

pub struct Up2kChunkPlan {
    pub chashes: Vec<String>,
    pub chunk_size: u64,
    pub offsets: Vec<Vec<u64>>,
    pub partial_path: PathBuf,
    pub final_path: PathBuf,
    pub file_size: u64,
    pub lmod: u64,
}

#[derive(Default)]
struct IndexData {
    by_key: HashMap<String, IndexEntry>,
    by_wark: HashMap<String, Vec<String>>,
    /// Maps chunk hash -> `(vtop, prel, name)` are handled at file wark level; keep hash lookup quick.
    dirty: bool,
}

impl IndexData {
    fn insert(&mut self, entry: IndexEntry) {
        let key = entry.key();
        let wark = entry.dwrk.clone();
        if let Some(old) = self.by_key.insert(key.clone(), entry) {
            if old.dwrk != wark {
                if let Some(list) = self.by_wark.get_mut(&old.dwrk) {
                    list.retain(|k| k != &key);
                    if list.is_empty() {
                        self.by_wark.remove(&old.dwrk);
                    }
                }
            }
        }
        let bucket = self.by_wark.entry(wark).or_default();
        if !bucket.contains(&key) {
            bucket.push(key);
        }
        self.dirty = true;
    }

    fn remove_key(&mut self, key: &str) {
        if let Some(old) = self.by_key.remove(key) {
            if let Some(list) = self.by_wark.get_mut(&old.dwrk) {
                list.retain(|k| k != key);
                if list.is_empty() {
                    self.by_wark.remove(&old.dwrk);
                }
            }
            self.dirty = true;
        }
    }

    fn remove_prefix(&mut self, vtop: &str, rel_prefix: &str) {
        let prefix = if rel_prefix.is_empty() {
            format!("{}\n", vtop)
        } else {
            format!("{}\n{}/", vtop, rel_prefix)
        };
        let exact_dir = format!("{}\n{}\n", vtop, rel_prefix);
        let keys: Vec<String> = self
            .by_key
            .keys()
            .filter(|k| k.starts_with(&prefix) || k.starts_with(&exact_dir))
            .cloned()
            .collect();
        for k in keys {
            self.remove_key(&k);
        }
    }
}

pub struct StateStore {
    pub state_dir: PathBuf,
    pub salt: String,
    index: RwLock<IndexData>,
    shares: RwLock<BTreeMap<String, ShareRecord>>,
    up2k_jobs: Mutex<HashMap<String, Up2kJob>>,
    transfers: Mutex<HashMap<u64, ActiveTransfer>>,
    next_transfer_id: AtomicU64,
    pub started_at: u64,
    pub scanning: std::sync::atomic::AtomicBool,
    pub enable_index: bool,
    pub enable_dedup: bool,
    pub dotpart: bool,
}

impl StateStore {
    pub fn open(
        state_dir: PathBuf,
        enable_index: bool,
        enable_dedup: bool,
        dotpart: bool,
    ) -> Result<Self, String> {
        fs::create_dir_all(&state_dir)
            .map_err(|e| format!("failed to create copyparty state dir '{}': {}", state_dir.display(), e))?;
        let salt_path = state_dir.join("salt.txt");
        let salt = match fs::read_to_string(&salt_path) {
            Ok(s) if s.trim().len() >= 16 => s.trim().to_string(),
            _ => {
                let mut raw = [0u8; 24];
                rand::thread_rng().fill_bytes(&mut raw);
                let s = hex::encode(raw);
                write_atomic(&salt_path, s.as_bytes())?;
                s
            }
        };

        let mut idx_data = IndexData::default();
        if enable_index {
            let idx_path = state_dir.join("index.json");
            if let Ok(text) = fs::read_to_string(&idx_path) {
                if let Ok(entries) = serde_json::from_str::<Vec<IndexEntry>>(&text) {
                    for e in entries {
                        idx_data.insert(e);
                    }
                    idx_data.dirty = false;
                }
            }
        }

        let mut share_map = BTreeMap::new();
        let shr_path = state_dir.join("shares.json");
        if let Ok(text) = fs::read_to_string(&shr_path) {
            if let Ok(list) = serde_json::from_str::<Vec<ShareRecord>>(&text) {
                for s in list {
                    share_map.insert(s.key.clone(), s);
                }
            }
        }

        Ok(Self {
            state_dir,
            salt,
            index: RwLock::new(idx_data),
            shares: RwLock::new(share_map),
            up2k_jobs: Mutex::new(HashMap::new()),
            transfers: Mutex::new(HashMap::new()),
            next_transfer_id: AtomicU64::new(1),
            started_at: now_unix(),
            scanning: std::sync::atomic::AtomicBool::new(false),
            enable_index,
            enable_dedup,
            dotpart,
        })
    }

    pub fn hash_share_password(&self, pw: &str) -> String {
        super::auth::hash_password_salted(&self.salt, pw)
    }

    pub fn persist_index(&self) {
        if !self.enable_index {
            return;
        }
        let snapshot: Vec<IndexEntry> = {
            let Ok(mut guard) = self.index.write() else {
                return;
            };
            if !guard.dirty {
                return;
            }
            guard.dirty = false;
            guard.by_key.values().cloned().collect()
        };
        if let Ok(bytes) = serde_json::to_vec(&snapshot) {
            let _ = write_atomic(&self.state_dir.join("index.json"), &bytes);
        }
    }

    pub fn persist_shares(&self) -> Result<(), String> {
        let list: Vec<ShareRecord> = self
            .shares
            .read()
            .map_err(|_| "share lock poisoned")?
            .values()
            .cloned()
            .collect();
        let bytes = serde_json::to_vec_pretty(&list).map_err(|e| e.to_string())?;
        write_atomic(&self.state_dir.join("shares.json"), &bytes)
    }

    pub fn record_file(
        &self,
        vtop: &str,
        prel: &str,
        name: &str,
        size: u64,
        lmod: u64,
        wark: String,
        dwrk: String,
        ip: &str,
        user: &str,
        at: u64,
    ) {
        if !self.enable_index {
            return;
        }
        let entry = IndexEntry {
            wark,
            dwrk,
            vtop: vtop.to_string(),
            prel: prel.to_string(),
            name: name.to_string(),
            size,
            lmod,
            ip: ip.to_string(),
            at,
            user: user.to_string(),
        };
        if let Ok(mut guard) = self.index.write() {
            guard.insert(entry);
        }
    }

    pub fn remove_indexed_path(&self, vtop: &str, rel: &str, is_dir: bool) {
        if !self.enable_index {
            return;
        }
        if let Ok(mut guard) = self.index.write() {
            if is_dir {
                guard.remove_prefix(vtop, rel);
            } else {
                let (prel, name) = super::vfs::vsplit(rel);
                guard.remove_key(&format!("{}\n{}\n{}", vtop, prel, name));
            }
        }
        self.persist_index();
    }

    pub fn move_indexed_path(&self, old_vtop: &str, old_rel: &str, new_vtop: &str, new_rel: &str) {
        if !self.enable_index {
            return;
        }
        if let Ok(mut guard) = self.index.write() {
            let (op, on) = super::vfs::vsplit(old_rel);
            let old_key = format!("{}\n{}\n{}", old_vtop, op, on);
            if let Some(mut entry) = guard.by_key.get(&old_key).cloned() {
                guard.remove_key(&old_key);
                let (np, nn) = super::vfs::vsplit(new_rel);
                entry.vtop = new_vtop.to_string();
                entry.prel = np;
                entry.name = nn;
                guard.insert(entry);
            } else {
                // Directory rename: move matching descendants.
                let prefix = if old_rel.is_empty() {
                    format!("{}\n", old_vtop)
                } else {
                    format!("{}\n{}/", old_vtop, old_rel)
                };
                let exact_dir = format!("{}\n{}\n", old_vtop, old_rel);
                let moved: Vec<(String, IndexEntry)> = guard
                    .by_key
                    .iter()
                    .filter(|(k, _)| k.starts_with(&prefix) || k.starts_with(&exact_dir))
                    .map(|(k, e)| (k.clone(), e.clone()))
                    .collect();
                for (k, mut e) in moved {
                    guard.remove_key(&k);
                    let suffix = if e.prel == old_rel {
                        String::new()
                    } else if let Some(s) = e.prel.strip_prefix(&format!("{}/", old_rel)) {
                        s.to_string()
                    } else {
                        continue;
                    };
                    e.vtop = new_vtop.to_string();
                    e.prel = vjoin(new_rel, &suffix);
                    guard.insert(e);
                }
            }
        }
        self.persist_index();
    }

    pub fn scan_volume(&self, vtop: &str, root: &Path) -> usize {
        if !self.enable_index {
            return 0;
        }
        self.scanning.store(true, Ordering::Relaxed);
        let mut stack = vec![root.to_path_buf()];
        let mut count = 0usize;
        let mut seen_keys = HashSet::new();
        while let Some(dir) = stack.pop() {
            let Ok(rd) = fs::read_dir(&dir) else {
                continue;
            };
            for item in rd.flatten() {
                let path = item.path();
                let Ok(ft) = item.file_type() else {
                    continue;
                };
                if ft.is_symlink() {
                    continue;
                }
                let name = item.file_name().to_string_lossy().into_owned();
                if name == ".hist" || name.ends_with(".PARTIAL") || name.contains(".PARTIAL-") {
                    continue;
                }
                if ft.is_dir() {
                    stack.push(path);
                } else if ft.is_file() {
                    let Ok(meta) = item.metadata() else {
                        continue;
                    };
                    let Some(rel) = relative_to_root(root, &path) else {
                        continue;
                    };
                    let (prel, fname) = super::vfs::vsplit(&rel);
                    let size = meta.len();
                    let lmod = meta_mtime_unix(&meta);
                    let key = format!("{}\n{}\n{}", vtop, prel, fname);
                    seen_keys.insert(key.clone());

                    let unchanged = self
                        .index
                        .read()
                        .ok()
                        .and_then(|g| g.by_key.get(&key).map(|e| e.size == size && e.lmod == lmod))
                        .unwrap_or(false);
                    if unchanged {
                        count += 1;
                        continue;
                    }
                    let wark = if size <= 64 * 1024 * 1024 {
                        compute_file_wark(&self.salt, &path, size).unwrap_or_else(|_| {
                            up2k_wark_from_metadata(&self.salt, size, lmod, &prel, &fname)
                        })
                    } else {
                        up2k_wark_from_metadata(&self.salt, size, lmod, &prel, &fname)
                    };
                    self.record_file(vtop, &prel, &fname, size, lmod, wark.clone(), wark, "", "*", 0);
                    count += 1;
                }
            }
        }
        // Drop entries for files deleted on disk.
        if let Ok(mut guard) = self.index.write() {
            let stale: Vec<String> = guard
                .by_key
                .iter()
                .filter(|(k, e)| e.vtop == vtop && !seen_keys.contains(*k))
                .map(|(k, _)| k.clone())
                .collect();
            for k in stale {
                guard.remove_key(&k);
            }
        }
        self.persist_index();
        self.scanning.store(false, Ordering::Relaxed);
        count
    }

    pub fn recent_uploads(&self, allowed_vtops: &HashSet<String>, filter: &str, limit: usize) -> Vec<IndexEntry> {
        let Ok(guard) = self.index.read() else {
            return Vec::new();
        };
        let flt = filter.trim().to_ascii_lowercase();
        let mut items: Vec<IndexEntry> = guard
            .by_key
            .values()
            .filter(|e| e.at > 0 && allowed_vtops.contains(&e.vtop))
            .filter(|e| {
                if flt.is_empty() {
                    true
                } else {
                    format!("/{}", e.vpath()).to_ascii_lowercase().contains(&flt)
                }
            })
            .cloned()
            .collect();
        items.sort_by(|a, b| b.at.cmp(&a.at));
        items.truncate(limit);
        items
    }

    pub fn search(&self, allowed_vtops: &HashSet<String>, query: &str, limit: usize) -> (Vec<Value>, bool) {
        let Ok(guard) = self.index.read() else {
            return (Vec::new(), false);
        };
        let terms = parse_search_terms(query);
        let mut hits = Vec::new();
        let mut trunc = false;
        let max_hits = limit.clamp(1, 1000);
        for e in guard.by_key.values() {
            if !allowed_vtops.contains(&e.vtop) {
                continue;
            }
            if !matches_search_terms(e, &terms) {
                continue;
            }
            if hits.len() >= max_hits {
                trunc = true;
                break;
            }
            let vp = format!("/{}", e.vpath());
            let ext = e
                .name
                .rsplit_once('.')
                .map(|(_, x)| x.to_string())
                .unwrap_or_default();
            hits.push(json!({
                "rp": vp,
                "sz": e.size,
                "ts": e.lmod,
                "ext": ext,
                "tags": {},
                "w": &e.dwrk[..e.dwrk.len().min(16)],
            }));
        }
        (hits, trunc)
    }

    pub fn search_by_hashes(&self, allowed_vtops: &HashSet<String>, size: u64, hashes: &[String]) -> Vec<Value> {
        let wark = if hashes.is_empty() {
            return Vec::new();
        } else {
            up2k_wark_from_hashlist(&self.salt, size, hashes)
        };
        let Ok(guard) = self.index.read() else {
            return Vec::new();
        };
        let mut hits = Vec::new();
        if let Some(keys) = guard.by_wark.get(&wark) {
            for k in keys {
                if let Some(e) = guard.by_key.get(k) {
                    if allowed_vtops.contains(&e.vtop) {
                        hits.push(json!({
                            "rp": format!("/{}", e.vpath()),
                            "sz": e.size,
                            "ts": e.lmod,
                            "tags": {},
                        }));
                    }
                }
            }
        }
        hits
    }

    pub fn get_index_stats(&self) -> (usize, usize, usize) {
        let idx_len = self.index.read().map(|g| g.by_key.len()).unwrap_or(0);
        let up2k_len = self.up2k_jobs.lock().map(|g| g.len()).unwrap_or(0);
        let shr_len = self.shares.read().map(|g| g.len()).unwrap_or(0);
        (idx_len, up2k_len, shr_len)
    }

    pub fn dir_summary(&self, vtop: &str, rel_dir: &str) -> (u64, u64) {
        let Ok(guard) = self.index.read() else {
            return (0, 0);
        };
        let prefix = if rel_dir.is_empty() {
            String::new()
        } else {
            format!("{}/", rel_dir)
        };
        let mut sz = 0u64;
        let mut nf = 0u64;
        for e in guard.by_key.values() {
            if e.vtop != vtop {
                continue;
            }
            if prefix.is_empty() || e.prel == rel_dir || e.prel.starts_with(&prefix) {
                sz = sz.saturating_add(e.size);
                nf += 1;
            }
        }
        (sz, nf)
    }

    // ---------- Shares ----------

    pub fn create_share(&self, rec: ShareRecord) -> Result<(), String> {
        {
            let mut guard = self.shares.write().map_err(|_| "share lock poisoned")?;
            if guard.contains_key(&rec.key) {
                return Err(format!("sharekey '{}' is already in use", rec.key));
            }
            guard.insert(rec.key.clone(), rec);
        }
        self.persist_shares()
    }

    pub fn get_share(&self, key: &str) -> Option<ShareRecord> {
        let now = now_unix();
        let rec = self.shares.read().ok()?.get(key).cloned()?;
        if rec.is_expired(now) {
            return None;
        }
        Some(rec)
    }

    pub fn list_shares(&self, owner: Option<&str>) -> Vec<ShareRecord> {
        let Ok(guard) = self.shares.read() else {
            return Vec::new();
        };
        guard
            .values()
            .filter(|s| owner.is_none_or(|u| s.owner == u))
            .cloned()
            .collect()
    }

    pub fn delete_share(&self, key: &str, requester: &str, is_admin: bool) -> Result<(), String> {
        {
            let mut guard = self.shares.write().map_err(|_| "share lock poisoned")?;
            let Some(rec) = guard.get(key) else {
                return Err("that sharekey didn't match anything".to_string());
            };
            if rec.owner != requester && !is_admin {
                return Err("you do not own this share".to_string());
            }
            guard.remove(key);
        }
        self.persist_shares()
    }

    pub fn extend_share(&self, key: &str, mins_from_now: i64, requester: &str, is_admin: bool) -> Result<(), String> {
        {
            let mut guard = self.shares.write().map_err(|_| "share lock poisoned")?;
            let Some(rec) = guard.get_mut(key) else {
                return Err("that sharekey didn't match anything".to_string());
            };
            if rec.owner != requester && !is_admin {
                return Err("you do not own this share".to_string());
            }
            let now = now_unix();
            let base = rec.expires_at.max(now);
            rec.expires_at = if mins_from_now <= 0 {
                now
            } else {
                base.saturating_add((mins_from_now as u64).saturating_mul(60))
            };
        }
        self.persist_shares()
    }

    // ---------- Active transfer tracking ----------

    pub fn begin_transfer(&self, is_upload: bool, vdir: &str, filename: &str, total: u64) -> u64 {
        let id = self.next_transfer_id.fetch_add(1, Ordering::Relaxed);
        let now = now_unix();
        if let Ok(mut g) = self.transfers.lock() {
            g.insert(
                id,
                ActiveTransfer {
                    id,
                    is_upload,
                    vdir: vdir.to_string(),
                    filename: filename.to_string(),
                    total,
                    done: 0,
                    started_at: now,
                    updated_at: now,
                },
            );
        }
        id
    }

    pub fn update_transfer(&self, id: u64, done: u64) {
        if let Ok(mut g) = self.transfers.lock() {
            if let Some(t) = g.get_mut(&id) {
                t.done = done;
                t.updated_at = now_unix();
            }
        }
    }

    pub fn end_transfer(&self, id: u64) {
        if let Ok(mut g) = self.transfers.lock() {
            g.remove(&id);
        }
    }

    pub fn snapshot_transfers(&self) -> (Vec<ActiveTransfer>, Vec<ActiveTransfer>) {
        let Ok(g) = self.transfers.lock() else {
            return (Vec::new(), Vec::new());
        };
        let mut ups = Vec::new();
        let mut dls = Vec::new();
        for t in g.values() {
            if t.is_upload {
                ups.push(t.clone());
            } else {
                dls.push(t.clone());
            }
        }
        (ups, dls)
    }

    // ---------- up2k resumable / deduplicated upload protocol ----------

    #[allow(clippy::too_many_arguments)]
    pub fn up2k_handshake(
        &self,
        vfs: &Vfs,
        vtop: &str,
        ptop: &Path,
        prel: &str,
        raw_name: &str,
        size: u64,
        lmod_raw: u64,
        hashes: Vec<String>,
        ip: &str,
        user: &str,
        allow_overwrite: bool,
        replace_mode: Option<&str>,
        allow_dedup: bool,
    ) -> Result<(u16, Value), (u16, String)> {
        if hashes.len() > MAX_CHUNK_HASHES {
            return Err((400, "too many chunk hashes".to_string()));
        }
        for h in &hashes {
            if !is_valid_chunk_hash(h) {
                return Err((400, format!("invalid chunk hash: {}", h)));
            }
        }
        let name = sanitize_filename(raw_name).map_err(|e| (400, e))?;
        let now = now_unix();
        let lmod = if lmod_raw == 0 || lmod_raw > (2u64 << 36) {
            now
        } else {
            lmod_raw
        };
        let dwark = if hashes.is_empty() {
            up2k_wark_from_metadata(&self.salt, size, lmod, prel, &name)
        } else {
            up2k_wark_from_hashlist(&self.salt, size, &hashes)
        };
        let wark = if allow_dedup && self.enable_dedup {
            dwark.clone()
        } else {
            up2k_wark_from_metadata(&self.salt, size, lmod, prel, &name)
        };

        let target_dir = if prel.is_empty() {
            ptop.to_path_buf()
        } else {
            ptop.join(prel.replace('/', std::path::MAIN_SEPARATOR_STR))
        };
        fs::create_dir_all(&target_dir).map_err(|e| (500, format!("mkdir failed: {}", e)))?;
        let final_path = target_dir.join(&name);

        let purl = {
            let p = vjoin(vtop, prel);
            if p.is_empty() {
                "/".to_string()
            } else {
                format!("/{}/", p)
            }
        };

        // Zero-byte file: create immediately.
        if size == 0 {
            if final_path.exists() {
                if matches!(replace_mode, Some("skip")) {
                    return Err((409, "file already exists".to_string()));
                }
                if !allow_overwrite && replace_mode.is_none() {
                    let existing = final_path.metadata().ok();
                    if existing.is_some_and(|m| m.len() == 0) {
                        return Ok((
                            200,
                            json!({
                                "name": name, "purl": purl, "size": 0, "lmod": lmod,
                                "sprs": true, "hash": [], "dwrk": dwark, "wark": wark
                            }),
                        ));
                    }
                }
            }
            File::create(&final_path).map_err(|e| (500, format!("create failed: {}", e)))?;
            set_file_mtime(&final_path, lmod);
            self.record_file(vtop, prel, &name, 0, lmod, wark.clone(), dwark.clone(), ip, user, now);
            self.persist_index();
            return Ok((
                200,
                json!({
                    "name": name, "purl": purl, "size": 0, "lmod": lmod,
                    "sprs": true, "hash": [], "dwrk": dwark, "wark": wark
                }),
            ));
        }

        // Deduplication against existing verified index entries.
        if allow_dedup && self.enable_dedup && !hashes.is_empty() {
            let candidate = self.find_dedup_source(vfs, &dwark, size);
            if let Some((src_entry, src_path)) = candidate {
                if src_entry.vtop == vtop && src_entry.prel == prel && src_entry.name == name {
                    return Ok((
                        200,
                        json!({
                            "name": name, "purl": purl, "size": size, "lmod": src_entry.lmod,
                            "sprs": true, "hash": [], "dwrk": dwark, "wark": wark
                        }),
                    ));
                }
                let final_name = resolve_untaken_name(&target_dir, &name, replace_mode, allow_overwrite)
                    .map_err(|e| (409, e))?;
                let dst = target_dir.join(&final_name);
                if fs::hard_link(&src_path, &dst).is_err() {
                    fs::copy(&src_path, &dst).map_err(|e| (500, format!("dedup copy failed: {}", e)))?;
                }
                set_file_mtime(&dst, lmod);
                self.record_file(vtop, prel, &final_name, size, lmod, wark.clone(), dwark.clone(), ip, user, now);
                self.persist_index();
                return Ok((
                    200,
                    json!({
                        "name": final_name, "purl": purl, "size": size, "lmod": lmod,
                        "sprs": true, "hash": [], "dwrk": dwark, "wark": wark
                    }),
                ));
            }
        }

        // Resume existing in-flight job if matching wark exists.
        let mut jobs = self.up2k_jobs.lock().map_err(|_| (500, "up2k lock poisoned".into()))?;
        let job_key = format!("{}\n{}", ptop.display(), wark);
        if let Some(existing) = jobs.get_mut(&job_key) {
            existing.ip = ip.to_string();
            return Ok((
                200,
                json!({
                    "name": existing.name,
                    "purl": format!("/{}/", vjoin(&existing.vtop, &existing.prel)).replace("//", "/"),
                    "size": existing.size,
                    "lmod": existing.lmod,
                    "sprs": true,
                    "hash": existing.need,
                    "dwrk": existing.dwrk,
                    "wark": existing.wark,
                }),
            ));
        }

        let final_name = resolve_untaken_name(&target_dir, &name, replace_mode, allow_overwrite)
            .map_err(|e| (409, e))?;
        let prefix = if self.dotpart { "." } else { "" };
        let tnam = format!("{}{}.PARTIAL-{}", prefix, final_name, &wark[..8.min(wark.len())]);
        let partial_path = target_dir.join(&tnam);

        let f = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(true)
            .open(&partial_path)
            .map_err(|e| (500, format!("failed to create partial file: {}", e)))?;
        f.set_len(size)
            .map_err(|e| (500, format!("failed to allocate partial file: {}", e)))?;
        drop(f);

        let mut seen = HashSet::new();
        let mut need = Vec::new();
        for ch in &hashes {
            if seen.insert(ch.clone()) {
                need.push(ch.clone());
            }
        }

        let chunk_size = up2k_chunksize(size);
        let job = Up2kJob {
            wark: wark.clone(),
            dwrk: dwark.clone(),
            vtop: vtop.to_string(),
            ptop: ptop.to_path_buf(),
            prel: prel.to_string(),
            name: final_name.clone(),
            tnam,
            size,
            lmod,
            chunk_size,
            hashes,
            need: need.clone(),
            busy: HashSet::new(),
            ip: ip.to_string(),
            user: user.to_string(),
            at: now,
            subc_offsets: HashMap::new(),
        };
        jobs.insert(job_key, job);

        Ok((
            200,
            json!({
                "name": final_name,
                "purl": purl,
                "size": size,
                "lmod": lmod,
                "sprs": true,
                "hash": need,
                "dwrk": dwark,
                "wark": wark,
            }),
        ))
    }

    fn find_dedup_source(&self, vfs: &Vfs, dwark: &str, expected_size: u64) -> Option<(IndexEntry, PathBuf)> {
        let guard = self.index.read().ok()?;
        let keys = guard.by_wark.get(dwark)?;
        for k in keys {
            let Some(e) = guard.by_key.get(k) else {
                continue;
            };
            if e.size != expected_size {
                continue;
            }
            let Some(vol) = vfs.volumes.iter().find(|v| v.vpath == e.vtop) else {
                continue;
            };
            let p = vol.real_root.join(vjoin(&e.prel, &e.name).replace('/', std::path::MAIN_SEPARATOR_STR));
            if let Ok(meta) = fs::metadata(&p) {
                if meta.is_file() && meta.len() == expected_size {
                    return Some((e.clone(), p));
                }
            }
        }
        None
    }

    pub fn up2k_lock_chunks(
        &self,
        ptop: &Path,
        wark: &str,
        raw_chashes: &[String],
    ) -> Result<Up2kChunkPlan, (u16, String)> {
        let mut jobs = self.up2k_jobs.lock().map_err(|_| (500, "up2k lock poisoned".into()))?;
        let job_key = format!("{}\n{}", ptop.display(), wark);
        let job = jobs
            .get_mut(&job_key)
            .ok_or_else(|| (400, "unknown wark".to_string()))?;

        let chashes = expand_stitched_hashes(&job.hashes, raw_chashes)?;
        let mut offsets = Vec::with_capacity(chashes.len());
        for ch in &chashes {
            if !job.need.contains(ch) {
                return Err((400, format!("chunk already received or unknown: {}", ch)));
            }
            if job.busy.contains(ch) {
                return Err((400, format!("chunk is busy: {}", ch)));
            }
            let ofs: Vec<u64> = job
                .hashes
                .iter()
                .enumerate()
                .filter(|(_, h)| *h == ch)
                .map(|(i, _)| (i as u64) * job.chunk_size)
                .collect();
            if ofs.is_empty() {
                return Err((400, format!("unknown chunk: {}", ch)));
            }
            offsets.push(ofs);
        }
        // Only consecutive sibling chunks may be stitched in one POST.
        for pair in offsets.windows(2) {
            if pair[1][0] != pair[0][0] + job.chunk_size {
                return Err((400, "only consecutive sibling chunks can be stitched".to_string()));
            }
        }
        for ch in &chashes {
            job.busy.insert(ch.clone());
        }
        let dir = if job.prel.is_empty() {
            job.ptop.clone()
        } else {
            job.ptop.join(job.prel.replace('/', std::path::MAIN_SEPARATOR_STR))
        };
        Ok(Up2kChunkPlan {
            chashes,
            chunk_size: job.chunk_size,
            offsets,
            partial_path: dir.join(&job.tnam),
            final_path: dir.join(&job.name),
            file_size: job.size,
            lmod: job.lmod,
        })
    }

    pub fn up2k_release_chunks(
        &self,
        ptop: &Path,
        wark: &str,
        written: &[String],
        locked: &[String],
    ) -> Result<Option<IndexEntry>, (u16, String)> {
        let mut jobs = self.up2k_jobs.lock().map_err(|_| (500, "up2k lock poisoned".into()))?;
        let job_key = format!("{}\n{}", ptop.display(), wark);
        let Some(job) = jobs.get_mut(&job_key) else {
            return Err((500, "job disappeared during release".to_string()));
        };
        for ch in locked {
            job.busy.remove(ch);
        }
        for ch in written {
            job.need.retain(|h| h != ch);
            job.subc_offsets.remove(ch);
        }
        if !job.need.is_empty() {
            return Ok(None);
        }
        let job = jobs.remove(&job_key).unwrap();
        drop(jobs);

        let dir = if job.prel.is_empty() {
            job.ptop.clone()
        } else {
            job.ptop.join(job.prel.replace('/', std::path::MAIN_SEPARATOR_STR))
        };
        let src = dir.join(&job.tnam);
        let dst = dir.join(&job.name);
        if fs::rename(&src, &dst).is_err() {
            let _ = fs::remove_file(&dst);
            fs::rename(&src, &dst)
                .map_err(|e| (500, format!("failed to finalize upload '{}': {}", job.name, e)))?;
        }
        set_file_mtime(&dst, job.lmod);
        let entry = IndexEntry {
            wark: job.wark,
            dwrk: job.dwrk,
            vtop: job.vtop,
            prel: job.prel,
            name: job.name,
            size: job.size,
            lmod: job.lmod,
            ip: job.ip,
            at: job.at,
            user: job.user,
        };
        self.record_file(
            &entry.vtop,
            &entry.prel,
            &entry.name,
            entry.size,
            entry.lmod,
            entry.wark.clone(),
            entry.dwrk.clone(),
            &entry.ip,
            &entry.user,
            entry.at,
        );
        self.persist_index();
        Ok(Some(entry))
    }

    pub fn up2k_check_subchunk(&self, ptop: &Path, wark: &str, chash: &str, offset: u64, post_len: u64, chunk_len: u64) -> Result<bool, (u16, String)> {
        let mut jobs = self.up2k_jobs.lock().map_err(|_| (500, "up2k lock poisoned".into()))?;
        let job_key = format!("{}\n{}", ptop.display(), wark);
        let job = jobs.get_mut(&job_key).ok_or_else(|| (400, "unknown wark".into()))?;
        let prev = if offset == 0 {
            0
        } else {
            *job.subc_offsets.get(chash).unwrap_or(&0)
        };
        if prev != offset {
            job.subc_offsets.remove(chash);
            return Err((400, format!("subchunk resume offset mismatch: expected {}, got {}", prev, offset)));
        }
        let next = offset.saturating_add(post_len);
        if next > chunk_len {
            job.subc_offsets.remove(chash);
            return Err((400, "subchunk exceeds chunk size".into()));
        }
        if next == chunk_len {
            job.subc_offsets.remove(chash);
            Ok(true)
        } else {
            job.subc_offsets.insert(chash.to_string(), next);
            Ok(false)
        }
    }
}

fn expand_stitched_hashes(all_hashes: &[String], raw: &[String]) -> Result<Vec<String>, (u16, String)> {
    let mut parts: Vec<String> = raw.iter().map(|s| s.trim().to_string()).collect();
    if parts.len() == 3 && parts[1].len() == 1 {
        let clen: usize = parts[1].parse().map_err(|_| (400, "invalid stitched hash length".into()))?;
        if clen == 0 {
            return Err((400, "invalid stitched hash length 0".into()));
        }
        let sibs = parts[2].clone();
        let first = parts[0].clone();
        parts = vec![first];
        let mut i = 0;
        while i + clen <= sibs.len() {
            parts.push(sibs[i..i + clen].to_string());
            i += clen;
        }
    }
    if parts.len() > 1 && parts[1].len() < 44 {
        let mut uniq = Vec::new();
        let mut seen = HashSet::new();
        for h in all_hashes {
            if seen.insert(h.clone()) {
                uniq.push(h.clone());
            }
        }
        let mut idx = uniq
            .iter()
            .position(|h| h == &parts[0])
            .ok_or_else(|| (400, format!("unknown chunk0 [{}]", parts[0])))?;
        let mut out = vec![parts[0].clone()];
        for prefix in &parts[1..] {
            idx += 1;
            let full = uniq
                .get(idx)
                .ok_or_else(|| (400, "stitched chunk index out of range".into()))?;
            if !full.starts_with(prefix) {
                return Err((400, format!("sibling prefix mismatch: {}", prefix)));
            }
            out.push(full.clone());
        }
        return Ok(out);
    }
    Ok(parts)
}

fn resolve_untaken_name(
    dir: &Path,
    name: &str,
    replace_mode: Option<&str>,
    allow_overwrite: bool,
) -> Result<String, String> {
    let target = dir.join(name);
    if !target.exists() {
        return Ok(name.to_string());
    }
    if allow_overwrite {
        return Ok(name.to_string());
    }
    if let Some(mode) = replace_mode {
        if mode.contains("skip") {
            return Err("upload rejected, a file with that name already exists".to_string());
        }
        if mode.contains("ow") || mode.contains("replace") {
            return Ok(name.to_string());
        }
    }
    // Auto-rename with numeric suffix like copyparty default.
    let (stem, ext) = match name.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() => (s, format!(".{e}")),
        _ => (name, String::new()),
    };
    for n in 1..10_000u32 {
        let cand = format!("{stem}-{n}{ext}");
        if !dir.join(&cand).exists() {
            return Ok(cand);
        }
    }
    Err("could not pick an unused filename".to_string())
}

pub fn compute_file_wark(salt: &str, path: &Path, size: u64) -> Result<String, String> {
    if size == 0 {
        return Ok(up2k_wark_from_metadata(salt, 0, 0, "", ""));
    }
    let chunk_size = up2k_chunksize(size);
    let mut file = File::open(path).map_err(|e| e.to_string())?;
    let mut hashes = Vec::new();
    let mut buf = vec![0u8; 64 * 1024];
    let mut remaining = size;
    while remaining > 0 {
        let mut to_read = remaining.min(chunk_size);
        let mut hasher = Sha512::new();
        while to_read > 0 {
            let max_n = (to_read as usize).min(buf.len());
            let n = file
                .read(&mut buf[..max_n])
                .map_err(|e| e.to_string())?;
            if n == 0 {
                return Err("unexpected EOF while hashing".to_string());
            }
            hasher.update(&buf[..n]);
            to_read -= n as u64;
        }
        hashes.push(ub64_encode(&hasher.finalize()[..33]));
        remaining = remaining.saturating_sub(chunk_size);
    }
    Ok(up2k_wark_from_hashlist(salt, size, &hashes))
}

pub fn clone_chunk_offsets(path: &Path, offsets: &[u64], chunk_len: u64) -> Result<(), String> {
    if offsets.len() <= 1 {
        return Ok(());
    }
    let mut file = OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
        .map_err(|e| e.to_string())?;
    let src = offsets[0];
    let mut buf = vec![0u8; 256 * 1024];
    let mut done = 0u64;
    while done < chunk_len {
        let want = (chunk_len - done).min(buf.len() as u64) as usize;
        file.seek(SeekFrom::Start(src + done)).map_err(|e| e.to_string())?;
        file.read_exact(&mut buf[..want]).map_err(|e| e.to_string())?;
        for &dst in &offsets[1..] {
            file.seek(SeekFrom::Start(dst + done)).map_err(|e| e.to_string())?;
            file.write_all(&buf[..want]).map_err(|e| e.to_string())?;
        }
        done += want as u64;
    }
    Ok(())
}

pub fn write_atomic(path: &Path, data: &[u8]) -> Result<(), String> {
    let tmp = path.with_extension(format!("tmp.{}.{:08x}", std::process::id(), rand::random::<u32>()));
    fs::write(&tmp, data).map_err(|e| format!("write '{}' failed: {}", tmp.display(), e))?;
    if fs::rename(&tmp, path).is_err() {
        let _ = fs::remove_file(path);
        fs::rename(&tmp, path).map_err(|e| {
            let _ = fs::remove_file(&tmp);
            format!("rename '{}' -> '{}' failed: {}", tmp.display(), path.display(), e)
        })?;
    }
    Ok(())
}

enum SearchTerm {
    Text(String),
    Ext(String),
    MinSize(u64),
    MaxSize(u64),
}

fn parse_search_terms(q: &str) -> Vec<SearchTerm> {
    let mut out = Vec::new();
    for raw in q.split_whitespace() {
        let t = raw.trim().trim_matches('"').trim_matches('\'');
        if t.is_empty() || t.eq_ignore_ascii_case("and") {
            continue;
        }
        let tl = t.to_ascii_lowercase();
        if let Some(ext) = tl.strip_prefix("ext:") {
            out.push(SearchTerm::Ext(ext.trim_start_matches('.').to_string()));
        } else if let Some(sz) = tl.strip_prefix("sz>").or_else(|| tl.strip_prefix("size>")) {
            if let Some(n) = parse_size(sz) {
                out.push(SearchTerm::MinSize(n));
            }
        } else if let Some(sz) = tl.strip_prefix("sz<").or_else(|| tl.strip_prefix("size<")) {
            if let Some(n) = parse_size(sz) {
                out.push(SearchTerm::MaxSize(n));
            }
        } else if tl.starts_with("name=") || tl.starts_with("name:") {
            let v = &tl[5..];
            out.push(SearchTerm::Text(v.trim_matches('*').to_string()));
        } else if !matches!(tl.as_str(), "like" | "or" | "name") {
            out.push(SearchTerm::Text(tl.trim_matches('*').to_string()));
        }
    }
    out
}

fn matches_search_terms(e: &IndexEntry, terms: &[SearchTerm]) -> bool {
    let path_lower = format!("/{}", e.vpath()).to_ascii_lowercase();
    let ext_lower = e
        .name
        .rsplit_once('.')
        .map(|(_, x)| x.to_ascii_lowercase())
        .unwrap_or_default();
    for t in terms {
        match t {
            SearchTerm::Text(s) => {
                if !path_lower.contains(s.as_str()) {
                    return false;
                }
            }
            SearchTerm::Ext(s) => {
                if ext_lower != *s {
                    return false;
                }
            }
            SearchTerm::MinSize(n) => {
                if e.size < *n {
                    return false;
                }
            }
            SearchTerm::MaxSize(n) => {
                if e.size > *n {
                    return false;
                }
            }
        }
    }
    true
}

fn parse_size(s: &str) -> Option<u64> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    let last = s.chars().last()?;
    let (num, mult) = match last.to_ascii_lowercase() {
        'k' => (&s[..s.len() - 1], 1024u64),
        'm' => (&s[..s.len() - 1], 1024u64 * 1024),
        'g' => (&s[..s.len() - 1], 1024u64 * 1024 * 1024),
        _ => (s, 1u64),
    };
    let v: f64 = num.parse().ok()?;
    if v < 0.0 || !v.is_finite() {
        return None;
    }
    Some((v * mult as f64) as u64)
}

pub fn normalize_share_key(raw: &str) -> Result<String, String> {
    let k = raw.trim();
    if k.is_empty() || k.len() > 64 {
        return Err("sharekey must be 1..64 characters".to_string());
    }
    if !k.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_') {
        return Err("sharekey may only contain letters, digits, '-' and '_'".to_string());
    }
    Ok(k.to_string())
}

pub fn random_share_key() -> String {
    const ALPH: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789";
    let mut raw = [0u8; 8];
    rand::thread_rng().fill_bytes(&mut raw);
    raw.iter().map(|b| ALPH[(*b as usize) % ALPH.len()] as char).collect()
}

pub fn sanitize_share_vpath(raw: &str) -> String {
    normalize_vpath(raw)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_up2k_chunksize_matches_copyparty() {
        assert_eq!(up2k_chunksize(0), 1024 * 1024);
        assert_eq!(up2k_chunksize(200 * 1024 * 1024), 1024 * 1024);
        assert_eq!(up2k_chunksize(300 * 1024 * 1024), 1536 * 1024);
        assert_eq!(up2k_chunksize(512 * 1024 * 1024), 2 * 1024 * 1024);
    }

    #[test]
    fn test_up2k_hash_and_wark_format() {
        let h = up2k_chunk_hash(b"hello world");
        assert_eq!(h.len(), 44);
        assert!(!h.contains('='));
        assert!(is_valid_chunk_hash(&h));
        let w = up2k_wark_from_hashlist("testsalt", 11, &[h]);
        assert_eq!(w.len(), 44);
        assert!(!w.contains('='));
    }

    #[test]
    fn test_up2k_upload_and_dedup_roundtrip() {
        let dir = std::env::temp_dir().join(format!("cp-u2k-{:016x}", rand::random::<u64>()));
        let state_dir = dir.join("state");
        let vol_dir = dir.join("vol");
        fs::create_dir_all(&vol_dir).unwrap();
        let store = StateStore::open(state_dir, true, true, true).unwrap();
        let cfg = super::super::config::CopypartyConfig::default();
        let vfs = Vfs {
            volumes: vec![super::super::vfs::MountedVolume {
                real_root: vol_dir.clone(),
                vpath: String::new(),
                access: BTreeMap::new(),
                flags: BTreeMap::new(),
            }],
        };
        let payload = b"copyparty rust up2k payload 123456";
        let h0 = up2k_chunk_hash(payload);
        let (_, resp) = store
            .up2k_handshake(&vfs, "", &vol_dir, "", "a.bin", payload.len() as u64, 1700000000, vec![h0.clone()], "127.0.0.1", "alice", false, None, true)
            .unwrap();
        let wark = resp["wark"].as_str().unwrap().to_string();
        assert_eq!(resp["hash"].as_array().unwrap().len(), 1);
        let plan = store.up2k_lock_chunks(&vol_dir, &wark, &[h0.clone()]).unwrap();
        fs::write(&plan.partial_path, payload).unwrap();
        let done = store.up2k_release_chunks(&vol_dir, &wark, &[h0.clone()], &[h0.clone()]).unwrap();
        assert!(done.is_some());
        assert_eq!(fs::read(vol_dir.join("a.bin")).unwrap(), payload);

        // Second upload with same hash deduplicates immediately (need == []).
        let (_, resp2) = store
            .up2k_handshake(&vfs, "", &vol_dir, "", "b.bin", payload.len() as u64, 1700000001, vec![h0], "127.0.0.1", "alice", false, None, true)
            .unwrap();
        assert!(resp2["hash"].as_array().unwrap().is_empty());
        assert_eq!(fs::read(vol_dir.join("b.bin")).unwrap(), payload);

        let _ = cfg;
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_share_persistence_and_search() {
        let dir = std::env::temp_dir().join(format!("cp-shr-{:016x}", rand::random::<u64>()));
        let store = StateStore::open(dir.clone(), true, true, true).unwrap();
        store
            .create_share(ShareRecord {
                key: "demo1".into(),
                pw_hash: String::new(),
                vpath: "pub".into(),
                perms: "rg".into(),
                files: vec!["report.pdf".into()],
                owner: "alice".into(),
                created_at: now_unix(),
                expires_at: 0,
            })
            .unwrap();
        store.record_file("pub", "", "report.pdf", 4096, 1700000000, "w1".into(), "w1".into(), "127.0.0.1", "alice", 1700000000);
        store.persist_index();

        let reopened = StateStore::open(dir.clone(), true, true, true).unwrap();
        assert!(reopened.get_share("demo1").is_some());
        let allowed: HashSet<String> = ["pub".to_string()].into_iter().collect();
        let (hits, trunc) = reopened.search(&allowed, "ext:pdf sz>1k report", 50);
        assert!(!trunc);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0]["rp"].as_str(), Some("/pub/report.pdf"));
        let _ = fs::remove_dir_all(&dir);
    }
}
