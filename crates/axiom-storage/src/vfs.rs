//! Virtual Filesystem (`Vfs`) abstraction isolating disk I/O for deterministic crash simulation.

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use crate::error::StorageError;

/// Minimal filesystem interface used by `.axwal`, `.axseg`, and `.axman`.
///
/// All paths are relative filenames inside the database root directory.
pub trait Vfs: Clone {
    fn read_all(&self, path: &str) -> Result<Vec<u8>, StorageError>;
    fn file_len(&self, path: &str) -> Result<u64, StorageError> {
        self.read_all(path).map(|b| b.len() as u64)
    }
    fn write_all(&self, path: &str, data: &[u8]) -> Result<(), StorageError>;
    fn append(&self, path: &str, data: &[u8]) -> Result<(), StorageError>;
    fn truncate(&self, path: &str, len: u64) -> Result<(), StorageError>;
    fn sync_file(&self, path: &str) -> Result<(), StorageError>;
    fn rename(&self, from: &str, to: &str) -> Result<(), StorageError>;
    fn remove(&self, path: &str) -> Result<(), StorageError>;
    fn exists(&self, path: &str) -> bool;
    fn list_dir(&self) -> Result<Vec<String>, StorageError>;
    fn sync_dir(&self) -> Result<(), StorageError>;
}

/// Real OS directory-backed filesystem implementation.
#[derive(Debug, Clone)]
pub struct OsVfs {
    root: PathBuf,
}

impl OsVfs {
    /// Opens or creates the database directory at `root`.
    pub fn open(root: impl AsRef<Path>) -> Result<Self, StorageError> {
        let root = root.as_ref().to_path_buf();
        fs::create_dir_all(&root)?;
        Ok(Self { root })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    fn resolve(&self, name: &str) -> PathBuf {
        self.root.join(name)
    }
}

impl Vfs for OsVfs {
    fn read_all(&self, path: &str) -> Result<Vec<u8>, StorageError> {
        let mut file = File::open(self.resolve(path))?;
        let mut buf = Vec::new();
        file.read_to_end(&mut buf)?;
        Ok(buf)
    }

    fn file_len(&self, path: &str) -> Result<u64, StorageError> {
        Ok(fs::metadata(self.resolve(path))?.len())
    }

    fn write_all(&self, path: &str, data: &[u8]) -> Result<(), StorageError> {
        let mut file = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(self.resolve(path))?;
        file.write_all(data)?;
        Ok(())
    }

    fn append(&self, path: &str, data: &[u8]) -> Result<(), StorageError> {
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.resolve(path))?;
        file.write_all(data)?;
        Ok(())
    }

    fn truncate(&self, path: &str, len: u64) -> Result<(), StorageError> {
        let file = OpenOptions::new().write(true).open(self.resolve(path))?;
        file.set_len(len)?;
        Ok(())
    }

    fn sync_file(&self, path: &str) -> Result<(), StorageError> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(self.resolve(path))?;
        file.sync_data()?;
        Ok(())
    }

    fn rename(&self, from: &str, to: &str) -> Result<(), StorageError> {
        fs::rename(self.resolve(from), self.resolve(to))?;
        Ok(())
    }

    fn remove(&self, path: &str) -> Result<(), StorageError> {
        match fs::remove_file(self.resolve(path)) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(StorageError::Io(err)),
        }
    }

    fn exists(&self, path: &str) -> bool {
        self.resolve(path).exists()
    }

    fn list_dir(&self) -> Result<Vec<String>, StorageError> {
        let mut names = Vec::new();
        for entry in fs::read_dir(&self.root)? {
            let entry = entry?;
            if entry.file_type()?.is_file()
                && let Some(name) = entry.file_name().to_str()
            {
                names.push(name.to_owned());
            }
        }
        names.sort();
        Ok(names)
    }

    fn sync_dir(&self) -> Result<(), StorageError> {
        #[cfg(unix)]
        {
            let dir = File::open(&self.root)?;
            dir.sync_all()?;
        }
        Ok(())
    }
}

#[derive(Debug, Default)]
struct MemVfsState {
    next_inode: u64,
    /// Live directory mapping: filename -> inode id.
    live_dir: BTreeMap<String, u64>,
    /// Durable directory mapping snapshot updated only on `sync_dir()`.
    durable_dir: BTreeMap<String, u64>,
    /// Live file bytes: inode id -> bytes.
    live_inodes: BTreeMap<u64, Vec<u8>>,
    /// Durable file bytes snapshot updated on `sync_file()`.
    durable_inodes: BTreeMap<u64, Vec<u8>>,
    /// Fault flag: fail the next `sync_file` or `sync_dir` call.
    fail_next_sync: bool,
    /// Fault flag: fail the next `sync_dir` call (leaves `sync_file` untouched).
    fail_next_sync_dir: bool,
}

/// Deterministic in-memory virtual filesystem with separate live vs. durable state
/// for torn-write, bit-flip, sync-failure, and power-loss simulation.
#[derive(Debug, Clone, Default)]
pub struct MemVfs {
    state: Arc<Mutex<MemVfsState>>,
}

impl MemVfs {
    pub fn new() -> Self {
        Self::default()
    }

    /// Simulates immediate power loss: drops all unsynced file writes and unsynced renames/creates.
    pub fn simulate_crash(&self) {
        let mut st = self.state.lock().expect("memvfs lock");
        st.live_dir = st.durable_dir.clone();
        st.live_inodes.clear();
        let live_inodes_needed: Vec<u64> = st.live_dir.values().copied().collect();
        for ino in live_inodes_needed {
            let durable_bytes = st.durable_inodes.get(&ino).cloned().unwrap_or_default();
            st.live_inodes.insert(ino, durable_bytes);
        }
        st.durable_inodes = st.live_inodes.clone();
        st.fail_next_sync = false;
        st.fail_next_sync_dir = false;
    }

    /// Forces the next `sync_file` or `sync_dir` call to return `StorageError::InjectedFault`.
    pub fn fail_next_sync(&self) {
        let mut st = self.state.lock().expect("memvfs lock");
        st.fail_next_sync = true;
    }

    /// Forces the next `sync_dir` call (without affecting `sync_file`) to return `StorageError::InjectedFault`.
    pub fn fail_next_sync_dir(&self) {
        let mut st = self.state.lock().expect("memvfs lock");
        st.fail_next_sync_dir = true;
    }

    /// Simulates a torn write on `path` by truncating both live and durable bytes to `keep_bytes`.
    pub fn inject_torn_write(&self, path: &str, keep_bytes: usize) -> Result<(), StorageError> {
        let mut st = self.state.lock().expect("memvfs lock");
        let &ino = st
            .live_dir
            .get(path)
            .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
        if let Some(bytes) = st.live_inodes.get_mut(&ino) {
            bytes.truncate(keep_bytes);
        }
        if let Some(bytes) = st.durable_inodes.get_mut(&ino) {
            bytes.truncate(keep_bytes);
        }
        Ok(())
    }

    /// Flips a single bit in both live and durable copies of `path`.
    pub fn inject_bit_flip(
        &self,
        path: &str,
        byte_offset: usize,
        bit: u8,
    ) -> Result<(), StorageError> {
        let mut st = self.state.lock().expect("memvfs lock");
        let &ino = st
            .live_dir
            .get(path)
            .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
        let mask = 1u8 << (bit & 7);
        if let Some(bytes) = st.live_inodes.get_mut(&ino)
            && let Some(b) = bytes.get_mut(byte_offset)
        {
            *b ^= mask;
        }
        if let Some(bytes) = st.durable_inodes.get_mut(&ino)
            && let Some(b) = bytes.get_mut(byte_offset)
        {
            *b ^= mask;
        }
        Ok(())
    }
}

impl Vfs for MemVfs {
    fn read_all(&self, path: &str) -> Result<Vec<u8>, StorageError> {
        let st = self.state.lock().expect("memvfs lock");
        let &ino = st
            .live_dir
            .get(path)
            .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
        Ok(st.live_inodes.get(&ino).cloned().unwrap_or_default())
    }

    fn file_len(&self, path: &str) -> Result<u64, StorageError> {
        let st = self.state.lock().expect("memvfs lock");
        let &ino = st
            .live_dir
            .get(path)
            .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
        Ok(st.live_inodes.get(&ino).map_or(0, |b| b.len() as u64))
    }

    fn write_all(&self, path: &str, data: &[u8]) -> Result<(), StorageError> {
        let mut st = self.state.lock().expect("memvfs lock");
        let ino = match st.live_dir.get(path).copied() {
            Some(existing) => existing,
            None => {
                let ino = st.next_inode;
                st.next_inode += 1;
                st.live_dir.insert(path.to_owned(), ino);
                ino
            }
        };
        st.live_inodes.insert(ino, data.to_vec());
        Ok(())
    }

    fn append(&self, path: &str, data: &[u8]) -> Result<(), StorageError> {
        let mut st = self.state.lock().expect("memvfs lock");
        let ino = match st.live_dir.get(path).copied() {
            Some(existing) => existing,
            None => {
                let ino = st.next_inode;
                st.next_inode += 1;
                st.live_dir.insert(path.to_owned(), ino);
                st.live_inodes.insert(ino, Vec::new());
                ino
            }
        };
        st.live_inodes
            .entry(ino)
            .or_default()
            .extend_from_slice(data);
        Ok(())
    }

    fn truncate(&self, path: &str, len: u64) -> Result<(), StorageError> {
        let mut st = self.state.lock().expect("memvfs lock");
        let &ino = st
            .live_dir
            .get(path)
            .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
        let new_len =
            usize::try_from(len).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
        let bytes = st.live_inodes.entry(ino).or_default();
        if new_len < bytes.len() {
            bytes.truncate(new_len);
        } else {
            bytes.resize(new_len, 0);
        }
        Ok(())
    }

    fn sync_file(&self, path: &str) -> Result<(), StorageError> {
        let mut st = self.state.lock().expect("memvfs lock");
        if st.fail_next_sync {
            st.fail_next_sync = false;
            return Err(StorageError::InjectedFault(format!(
                "injected sync_file failure on {path}"
            )));
        }
        let &ino = st
            .live_dir
            .get(path)
            .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
        let snapshot = st.live_inodes.get(&ino).cloned().unwrap_or_default();
        st.durable_inodes.insert(ino, snapshot);
        Ok(())
    }

    fn rename(&self, from: &str, to: &str) -> Result<(), StorageError> {
        let mut st = self.state.lock().expect("memvfs lock");
        let ino = st
            .live_dir
            .remove(from)
            .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
        st.live_dir.insert(to.to_owned(), ino);
        Ok(())
    }

    fn remove(&self, path: &str) -> Result<(), StorageError> {
        let mut st = self.state.lock().expect("memvfs lock");
        st.live_dir.remove(path);
        Ok(())
    }

    fn exists(&self, path: &str) -> bool {
        let st = self.state.lock().expect("memvfs lock");
        st.live_dir.contains_key(path)
    }

    fn list_dir(&self) -> Result<Vec<String>, StorageError> {
        let st = self.state.lock().expect("memvfs lock");
        Ok(st.live_dir.keys().cloned().collect())
    }

    fn sync_dir(&self) -> Result<(), StorageError> {
        let mut st = self.state.lock().expect("memvfs lock");
        if st.fail_next_sync || st.fail_next_sync_dir {
            st.fail_next_sync = false;
            st.fail_next_sync_dir = false;
            return Err(StorageError::InjectedFault(
                "injected sync_dir failure".to_owned(),
            ));
        }
        st.durable_dir = st.live_dir.clone();
        Ok(())
    }
}
