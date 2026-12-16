//! BLAKE3 + Zstd content-addressed workspace snapshot store and Copy-on-Write restoration.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use serde::{Deserialize, Serialize};

/// Immutable metadata for one file captured in a [`WorkspaceManifest`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileEntry {
    pub rel_path: String,
    pub size: u64,
    pub mtime_ns: u128,
    pub mode: u32,
    pub hash: String,
}

/// Complete filesystem snapshot for a single step/world.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceManifest {
    pub root_hash: String,
    pub entries: BTreeMap<String, FileEntry>,
}

/// Difference category between two [`WorkspaceManifest`]s.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiffKind {
    Added,
    Modified,
    Removed,
}

/// One workspace file difference computed between parent and child worlds.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorldDiffEntry {
    pub rel_path: String,
    pub kind: DiffKind,
    pub old_hash: Option<String>,
    pub new_hash: Option<String>,
}

/// Content-addressed compressed blob store rooted under `.opencode/worlds/objects/`.
#[derive(Clone, Debug)]
pub struct CasStore {
    objects_dir: PathBuf,
}

impl CasStore {
    pub fn new(objects_dir: PathBuf) -> io::Result<Self> {
        fs::create_dir_all(&objects_dir)?;
        Ok(Self { objects_dir })
    }

    fn object_path(&self, hash: &str) -> PathBuf {
        let prefix = if hash.len() >= 2 { &hash[..2] } else { "00" };
        self.objects_dir.join(prefix).join(format!("{hash}.zst"))
    }

    /// Stores arbitrary bytes idempotently, returning their BLAKE3 hex digest.
    pub fn put_bytes(&self, bytes: &[u8]) -> io::Result<String> {
        let hash = blake3::hash(bytes).to_hex().to_string();
        let dest = self.object_path(&hash);
        if dest.is_file() {
            return Ok(hash);
        }
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent)?;
        }
        let compressed = zstd::bulk::compress(bytes, 3)?;
        let tmp = dest.with_extension("tmp");
        fs::write(&tmp, compressed)?;
        fs::rename(tmp, dest)?;
        Ok(hash)
    }

    /// Stores a file on disk if not yet present, streaming through Zstd when needed.
    pub fn put_file(&self, path: &Path) -> io::Result<String> {
        let mut file = fs::File::open(path)?;
        let mut buf = Vec::new();
        file.read_to_end(&mut buf)?;
        self.put_bytes(&buf)
    }

    /// Reads and decompresses a stored blob by its BLAKE3 hex digest.
    pub fn get_bytes(&self, hash: &str) -> io::Result<Vec<u8>> {
        let compressed = fs::read(self.object_path(hash))?;
        let mut decoder = zstd::stream::read::Decoder::new(compressed.as_slice())?;
        let mut out = Vec::new();
        decoder.read_to_end(&mut out)?;
        Ok(out)
    }

    /// Captures `workspace_root` using `prior` for instant stat-cached reuse of unchanged files.
    pub fn snapshot_dir(
        &self,
        workspace_root: &Path,
        prior: Option<&WorkspaceManifest>,
    ) -> io::Result<WorkspaceManifest> {
        let mut entries = BTreeMap::new();
        if workspace_root.exists() {
            self.walk_dir(workspace_root, workspace_root, prior, &mut entries)?;
        }
        let root_hash = compute_manifest_hash(&entries);
        Ok(WorkspaceManifest { root_hash, entries })
    }

    fn walk_dir(
        &self,
        root: &Path,
        dir: &Path,
        prior: Option<&WorkspaceManifest>,
        entries: &mut BTreeMap<String, FileEntry>,
    ) -> io::Result<()> {
        let mut children: Vec<PathBuf> = fs::read_dir(dir)?
            .filter_map(|e| e.ok().map(|x| x.path()))
            .collect();
        children.sort();
        for path in children {
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if should_ignore_name(name) {
                continue;
            }
            let meta = fs::symlink_metadata(&path)?;
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                self.walk_dir(root, &path, prior, entries)?;
                continue;
            }
            if !meta.is_file() {
                continue;
            }
            let rel = path
                .strip_prefix(root)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            let size = meta.len();
            let mtime_ns = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_nanos());
            let mode = file_mode(&meta);
            let cached = prior.and_then(|p| p.entries.get(&rel)).filter(|e| {
                e.size == size && e.mtime_ns == mtime_ns && self.object_path(&e.hash).is_file()
            });
            let hash = match cached {
                Some(prev) => prev.hash.clone(),
                None => self.put_file(&path)?,
            };
            entries.insert(
                rel.clone(),
                FileEntry { rel_path: rel, size, mtime_ns, mode, hash },
            );
        }
        Ok(())
    }

    /// Materializes `manifest` into `target_dir`, removing extra tracked files and restoring
    /// modified or missing files cleanly with zero residue.
    pub fn restore_manifest(&self, target_dir: &Path, manifest: &WorkspaceManifest) -> io::Result<()> {
        fs::create_dir_all(target_dir)?;
        let current = self.snapshot_dir(target_dir, None)?;
        for rel in current.entries.keys() {
            if !manifest.entries.contains_key(rel) {
                let p = target_dir.join(rel);
                if p.exists() {
                    fs::remove_file(&p)?;
                }
            }
        }
        prune_empty_dirs(target_dir, target_dir)?;

        for (rel, entry) in &manifest.entries {
            let dest = target_dir.join(rel);
            let unchanged = current
                .entries
                .get(rel)
                .is_some_and(|cur| cur.hash == entry.hash && dest.is_file());
            if unchanged {
                apply_mode(&dest, entry.mode)?;
                continue;
            }
            if let Some(parent) = dest.parent() {
                fs::create_dir_all(parent)?;
            }
            let bytes = self.get_bytes(&entry.hash)?;
            let mut file = fs::File::create(&dest)?;
            file.write_all(&bytes)?;
            file.flush()?;
            apply_mode(&dest, entry.mode)?;
        }
        Ok(())
    }
}

/// Computes deterministic Merkle-style digest over all sorted entries in a manifest.
pub fn compute_manifest_hash(entries: &BTreeMap<String, FileEntry>) -> String {
    let mut hasher = blake3::Hasher::new();
    for (rel, entry) in entries {
        hasher.update(rel.as_bytes());
        hasher.update(b"\0");
        hasher.update(entry.hash.as_bytes());
        hasher.update(&entry.mode.to_le_bytes());
    }
    hasher.finalize().to_hex().to_string()
}

/// Computes structural diffs between `from` and `to`.
pub fn diff_manifests(from: &WorkspaceManifest, to: &WorkspaceManifest) -> Vec<WorldDiffEntry> {
    let keys: BTreeSet<&str> = from
        .entries
        .keys()
        .chain(to.entries.keys())
        .map(String::as_str)
        .collect();
    let mut out = Vec::new();
    for key in keys {
        match (from.entries.get(key), to.entries.get(key)) {
            (None, Some(n)) => out.push(WorldDiffEntry {
                rel_path: key.to_owned(),
                kind: DiffKind::Added,
                old_hash: None,
                new_hash: Some(n.hash.clone()),
            }),
            (Some(o), None) => out.push(WorldDiffEntry {
                rel_path: key.to_owned(),
                kind: DiffKind::Removed,
                old_hash: Some(o.hash.clone()),
                new_hash: None,
            }),
            (Some(o), Some(n)) if o.hash != n.hash => out.push(WorldDiffEntry {
                rel_path: key.to_owned(),
                kind: DiffKind::Modified,
                old_hash: Some(o.hash.clone()),
                new_hash: Some(n.hash.clone()),
            }),
            _ => {}
        }
    }
    out
}

fn should_ignore_name(name: &str) -> bool {
    matches!(name, ".git" | ".opencode" | "target" | "node_modules" | ".DS_Store")
}

#[cfg(unix)]
fn file_mode(meta: &fs::Metadata) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    meta.permissions().mode()
}

#[cfg(not(unix))]
fn file_mode(_meta: &fs::Metadata) -> u32 {
    0o644
}

#[cfg(unix)]
fn apply_mode(path: &Path, mode: u32) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let perm = fs::Permissions::from_mode(mode);
    fs::set_permissions(path, perm)
}

#[cfg(not(unix))]
fn apply_mode(_path: &Path, _mode: u32) -> io::Result<()> {
    Ok(())
}

fn prune_empty_dirs(root: &Path, dir: &Path) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let p = entry.path();
        if !p.is_dir() {
            continue;
        }
        let Some(name) = p.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if should_ignore_name(name) {
            continue;
        }
        prune_empty_dirs(root, &p)?;
        if p != root && fs::read_dir(&p)?.next().is_none() {
            let _ = fs::remove_dir(&p);
        }
    }
    Ok(())
}
