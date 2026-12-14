use serde::Serialize;
use std::{
    cmp::{Ordering, Reverse},
    collections::{BTreeSet, BinaryHeap, HashMap, HashSet},
    hash::{DefaultHasher, Hash, Hasher},
    io::{BufRead, Read},
    time::{Duration, Instant},
};

pub const SCRIPT: &str = include_str!("disk_usage.sh");
const MAX_RECORD_BYTES: u64 = 32 * 1024;
const MAX_ENTRIES: usize = 512;
const MAX_FOLDERS: usize = 4096;
const INDEX_BYTES: usize = 8 * 1024 * 1024;
const MAX_SHARED_INODES: usize = 256 * 1024;

#[derive(Clone, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    name: String,
    bytes: u64,
    directory: bool,
    navigable: bool,
}

impl Ord for Entry {
    fn cmp(&self, other: &Self) -> Ordering {
        self.bytes
            .cmp(&other.bytes)
            .then_with(|| other.name.cmp(&self.name))
            .then_with(|| self.directory.cmp(&other.directory))
            .then_with(|| self.navigable.cmp(&other.navigable))
    }
}

impl PartialOrd for Entry {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Usage {
    pub bytes: u64,
    pub entries: Vec<Entry>,
    pub entry_count: usize,
    pub partial: bool,
    pub vhd_allocated_bytes: Option<u64>,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct Fingerprint {
    count: usize,
    sum: u64,
    xor: u64,
}

impl Fingerprint {
    fn add(&mut self, record: &Record<'_>, name: &[u8]) {
        let mut hash = DefaultHasher::new();
        name.hash(&mut hash);
        record.kind.hash(&mut hash);
        record.bytes.hash(&mut hash);
        record.inode.hash(&mut hash);
        record.links.hash(&mut hash);
        record.changed.hash(&mut hash);
        let value = hash.finish();
        self.count += 1;
        self.sum = self.sum.wrapping_add(value);
        self.xor ^= value;
    }
}

pub struct Folder {
    pub usage: Usage,
    pub stamp: Fingerprint,
    pub checked_at: Instant,
}

impl Folder {
    fn memory(&self, path: &str) -> usize {
        // Include the path / map overhead and each owned allocation.
        path.len() * 2
            + 256
            + self.usage.entries.capacity() * std::mem::size_of::<Entry>()
            + self
                .usage
                .entries
                .iter()
                .map(|entry| entry.name.capacity())
                .sum::<usize>()
    }
}

#[derive(Default)]
pub struct Index {
    folders: HashMap<String, Folder>,
    priority: BTreeSet<(bool, Reverse<u64>, usize, String)>,
    memory: usize,
}

fn priority(path: &str, bytes: u64) -> (bool, Reverse<u64>, usize, String) {
    let depth = path.bytes().filter(|byte| *byte == b'/').count();
    // Keep the first levels, then favor the largest branches people inspect.
    (depth > 2, Reverse(bytes), depth, path.to_owned())
}

impl Index {
    pub fn get(&self, path: &str) -> Option<&Folder> {
        self.folders.get(path)
    }

    pub fn get_mut(&mut self, path: &str) -> Option<&mut Folder> {
        self.folders.get_mut(path)
    }

    fn insert(&mut self, path: String, folder: Folder) {
        let key = priority(&path, folder.usage.bytes);
        let cost = folder.memory(&path);
        while self.folders.len() >= MAX_FOLDERS || self.memory + cost > INDEX_BYTES {
            let Some(last) = self.priority.last() else {
                return;
            };
            if *last < key {
                return;
            }
            if let Some((_, _, _, removed_path)) = self.priority.pop_last() {
                if let Some(removed) = self.folders.remove(&removed_path) {
                    self.memory -= removed.memory(&removed_path);
                }
            }
        }
        self.memory += cost;
        self.priority.insert(key);
        self.folders.insert(path, folder);
    }

    pub fn discard_subtree(&mut self, path: &str) {
        self.folders.retain(|candidate, folder| {
            let remove = candidate == path
                || candidate
                    .strip_prefix(path)
                    .is_some_and(|suffix| suffix.starts_with('/'));
            if remove {
                self.memory -= folder.memory(candidate);
                self.priority
                    .remove(&priority(candidate, folder.usage.bytes));
            }
            !remove
        });
    }

    pub fn finish(&mut self, partial: bool, vhd_allocated_bytes: Option<u64>) {
        let checked_at = Instant::now();
        for folder in self.folders.values_mut() {
            folder.usage.partial = partial;
            folder.usage.vhd_allocated_bytes = vhd_allocated_bytes;
            folder.checked_at = checked_at;
        }
    }
}

pub fn valid_directory(path: &str) -> bool {
    path == "/"
        || (path.len() <= 4096
            && !path.contains('\0')
            && path.strip_prefix('/').is_some_and(|relative| {
                relative
                    .split('/')
                    .all(|part| !matches!(part, "" | "." | ".."))
            }))
}

struct Record<'a> {
    device: u64,
    kind: &'a [u8],
    bytes: u64,
    links: u64,
    inode: u64,
    changed: &'a [u8],
    path: &'a [u8],
}

fn number(value: Option<&[u8]>) -> Result<u64, String> {
    value
        .and_then(|bytes| std::str::from_utf8(bytes).ok())
        .and_then(|text| text.parse().ok())
        .ok_or_else(|| "Invalid disk scan number".into())
}

impl<'a> Record<'a> {
    fn parse(line: &'a [u8]) -> Result<Self, String> {
        let mut fields = line.splitn(7, |byte| *byte == b'\t');
        Ok(Self {
            device: number(fields.next())?,
            kind: fields.next().ok_or("Missing disk entry type")?,
            bytes: number(fields.next())?.saturating_mul(512),
            links: number(fields.next())?,
            inode: number(fields.next())?,
            changed: fields.next().ok_or("Missing disk entry timestamp")?,
            path: fields.next().ok_or("Missing disk entry path")?,
        })
    }

    fn directory(&self) -> bool {
        self.kind == b"d"
    }
}

fn read_record(reader: &mut impl BufRead, buffer: &mut Vec<u8>) -> Result<bool, String> {
    buffer.clear();
    let bytes = reader
        .take(MAX_RECORD_BYTES)
        .read_until(0, buffer)
        .map_err(|error| error.to_string())?;
    if bytes == 0 {
        return Ok(false);
    }
    if buffer.pop() != Some(0) {
        return Err("Incomplete or oversized disk scan record".into());
    }
    Ok(true)
}

fn device(reader: &mut impl BufRead, buffer: &mut Vec<u8>) -> Result<u64, String> {
    if !read_record(reader, buffer)? {
        return Err("Disk scan did not start".into());
    }
    number(Some(buffer))
}

pub fn probe(mut reader: impl BufRead) -> Result<Fingerprint, String> {
    let mut buffer = Vec::new();
    let device = device(&mut reader, &mut buffer)?;
    let mut stamp = Fingerprint::default();
    let mut has_root = false;
    while read_record(&mut reader, &mut buffer)? {
        let record = Record::parse(&buffer)?;
        if record.device == device {
            has_root |= record.path.is_empty() && record.directory();
            stamp.add(&record, record.path);
        }
    }
    if !has_root {
        return Err("Folder metadata unavailable".into());
    }
    Ok(stamp)
}

#[derive(Default)]
struct Pending {
    bytes: u64,
    stamp: Fingerprint,
    entries: BinaryHeap<Reverse<Entry>>,
}

impl Pending {
    fn add(&mut self, name: &[u8], record: &Record<'_>, bytes: u64) {
        self.bytes = self.bytes.saturating_add(bytes);
        self.stamp.add(record, name);
        // Keep only the largest entries in wide folders, without losing their total.
        if self
            .entries
            .peek()
            .is_some_and(|smallest| self.entries.len() == MAX_ENTRIES && smallest.0.bytes > bytes)
        {
            return;
        }
        let directory = record.directory();
        let entry = Entry {
            name: String::from_utf8_lossy(name).into_owned(),
            bytes,
            directory,
            navigable: directory && std::str::from_utf8(record.path).is_ok(),
        };
        if self.entries.len() < MAX_ENTRIES {
            self.entries.push(Reverse(entry));
        } else if let Some(mut smallest) = self.entries.peek_mut() {
            if entry > smallest.0 {
                *smallest = Reverse(entry);
            }
        }
    }

    fn finish(mut self, record: &Record<'_>) -> Folder {
        let entry_count = self.stamp.count;
        self.stamp.add(record, b"");
        let entries = self
            .entries
            .into_sorted_vec()
            .into_iter()
            .map(|entry| entry.0)
            .collect();
        Folder {
            stamp: self.stamp,
            checked_at: Instant::now(),
            usage: Usage {
                bytes: self.bytes.saturating_add(record.bytes),
                entries,
                entry_count,
                partial: false,
                vhd_allocated_bytes: None,
            },
        }
    }
}

pub struct Scan {
    pub index: Index,
    pub incomplete: bool,
}

pub fn scan(
    mut reader: impl BufRead,
    root_path: &str,
    mut progress: impl FnMut(u64),
) -> Result<Scan, String> {
    let mut buffer = Vec::new();
    let device = device(&mut reader, &mut buffer)?;
    let mut pending = HashMap::<Vec<u8>, Pending>::new();
    let mut linked = HashSet::new();
    let mut index = Index::default();
    let mut incomplete = false;
    let mut examined = 0;
    let mut last_update = Instant::now();

    while read_record(&mut reader, &mut buffer)? {
        let record = Record::parse(&buffer)?;
        if record.device != device {
            continue;
        }
        examined += 1;
        if examined % 256 == 0 && last_update.elapsed() >= Duration::from_millis(150) {
            progress(examined);
            last_update = Instant::now();
        }

        let bytes = if record.directory() {
            let folder = pending
                .remove(record.path)
                .unwrap_or_default()
                .finish(&record);
            let bytes = folder.usage.bytes;
            if let Ok(relative) = std::str::from_utf8(record.path) {
                let path = if relative.is_empty() {
                    root_path.to_owned()
                } else {
                    format!("{}/{}", root_path.trim_end_matches('/'), relative)
                };
                if valid_directory(&path) {
                    index.insert(path, folder);
                }
            }
            bytes
        } else if record.links <= 1 {
            record.bytes
        } else if linked.contains(&record.inode) {
            0
        } else {
            if linked.len() < MAX_SHARED_INODES {
                linked.insert(record.inode);
            } else {
                incomplete = true;
            }
            record.bytes
        };

        if !record.path.is_empty() {
            let split = record.path.iter().rposition(|byte| *byte == b'/');
            let (parent, name) = split.map_or((&b""[..], record.path), |at| {
                (&record.path[..at], &record.path[at + 1..])
            });
            if let Some(folder) = pending.get_mut(parent) {
                folder.add(name, &record, bytes);
            } else {
                let mut folder = Pending::default();
                folder.add(name, &record, bytes);
                pending.insert(parent.to_vec(), folder);
            }
        }
    }

    if index.get(root_path).is_none() {
        return Err("Disk scan could not read this folder".into());
    }
    progress(examined);
    Ok(Scan {
        index,
        incomplete: incomplete || !pending.is_empty(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn caches_children_in_one_pass_and_matches_unordered_shallow_checks() {
        let bytes = b"4\0\x34\tf\t8\t2\t10\t123.0\tdev/tab\tfile\n\0\x34\tf\t8\t2\t10\t123.0\tdev/hardlink\0\x34\td\t8\t2\t3\t123.0\tdev\0\x39\td\t8\t2\t2\t123.0\tmounted\0\x34\td\t8\t3\t2\t123.0\t\0";
        let result = scan(Cursor::new(bytes), "/", |_| {}).unwrap();
        let child = result.index.get("/dev").unwrap();
        let root = result.index.get("/").unwrap();
        assert_eq!(root.usage.bytes, 12_288);
        assert_eq!(root.usage.entry_count, 1);
        assert_eq!(child.usage.bytes, 8192);
        assert_eq!(child.usage.entries[0].name, "tab\tfile\n");
        assert_eq!(child.usage.entries[1].bytes, 0);
        let metadata = b"4\0\x34\td\t8\t2\t3\t123.0\t\0\x34\tf\t8\t2\t10\t123.0\thardlink\0\x34\tf\t8\t2\t10\t123.0\ttab\tfile\n\0";
        assert!(child.stamp == probe(Cursor::new(metadata)).unwrap());
        let changed = metadata
            .iter()
            .map(|byte| if *byte == b'3' { b'5' } else { *byte })
            .collect::<Vec<_>>();
        assert!(child.stamp != probe(Cursor::new(changed)).unwrap());
        assert!(scan(Cursor::new(&bytes[..bytes.len() - 3]), "/", |_| {}).is_err());
    }

    #[test]
    fn paths_are_absolute_and_do_not_contain_traversal_components() {
        for path in ["/", "/srv/my files", "/tmp/with\nnewline"] {
            assert!(valid_directory(path));
        }
        for path in ["", "relative", "/.", "/a/..", "//etc", "/a/", "/a\0"] {
            assert!(!valid_directory(path));
        }
    }

    #[test]
    fn wide_folders_keep_the_largest_entries_without_losing_disk_usage() {
        let count = MAX_ENTRIES + 12;
        let mut output = b"4\0".to_vec();
        for i in 1..=count {
            output.extend(format!("4\tf\t{i}\t1\t{}\t0.0\tfile-{i}\0", i + 1).bytes());
        }
        output.extend(b"4\td\t8\t2\t1\t0.0\t\0");
        let result = scan(Cursor::new(output), "/", |_| {}).unwrap();
        let root = &result.index.get("/").unwrap().usage;
        assert_eq!(root.entry_count, count);
        assert_eq!(root.entries.len(), MAX_ENTRIES);
        assert_eq!(root.entries.first().unwrap().bytes, count as u64 * 512);
        assert_eq!(root.entries.last().unwrap().bytes, 13 * 512);
        assert_eq!(root.bytes, (count * (count + 1) / 2 + 8) as u64 * 512);
    }
}
