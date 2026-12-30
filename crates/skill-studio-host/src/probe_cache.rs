//! Successful version probes, invalidated by executable identity.
use serde::{Deserialize, Serialize};
use skill_studio_core::ports::ProcessOutput;
use std::ffi::OsString;
use std::io::{Read, Write};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

const MAX_BYTES: u64 = 1024 * 1024;
const MAX_ENTRIES: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ProbeKey {
    path: PathBuf,
    target: PathBuf,
    size: u64,
    device: u64,
    inode: u64,
    changed_secs: i64,
    changed_nanos: i64,
    effective_path: OsString,
    modified_secs: u64,
    modified_nanos: u32,
}
impl ProbeKey {
    pub(crate) fn is_current(&self) -> bool {
        Self::read_with_path(&self.path, self.effective_path.clone()).as_ref() == Some(self)
    }
    #[cfg(test)]
    pub(crate) fn read(path: &Path) -> Option<Self> {
        Self::read_with_path(path, OsString::new())
    }
    pub(crate) fn read_with_path(path: &Path, effective_path: OsString) -> Option<Self> {
        let path = std::path::absolute(path).ok()?;
        let target = std::fs::canonicalize(&path).ok()?;
        let facts = std::fs::metadata(&target).ok()?;
        if !facts.is_file() || !is_native_executable(&target)? {
            return None;
        }
        let modified = facts.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
        Some(Self {
            path,
            target,
            size: facts.len(),
            device: facts.dev(),
            inode: facts.ino(),
            changed_secs: facts.ctime(),
            changed_nanos: facts.ctime_nsec(),
            effective_path,
            modified_secs: modified.as_secs(),
            modified_nanos: modified.subsec_nanos(),
        })
    }
}
fn is_native_executable(path: &Path) -> Option<bool> {
    let mut magic = [0; 4];
    let mut file = std::fs::File::open(path).ok()?;
    if file.read_exact(&mut magic).is_err() {
        return Some(false);
    }
    Some(matches!(
        magic,
        [0x7f, b'E', b'L', b'F']
            | [0xfe, 0xed, 0xfa, 0xce | 0xcf]
            | [0xce | 0xcf, 0xfa, 0xed, 0xfe]
            | [0xca, 0xfe, 0xba, 0xbe | 0xbf]
            | [0xbe | 0xbf, 0xba, 0xfe, 0xca]
    ))
}

struct CacheDirectory {
    root: std::os::fd::OwnedFd,
    directory: Option<std::os::fd::OwnedFd>,
    directory_name: OsString,
    name: OsString,
}
impl CacheDirectory {
    fn open(file: &Path) -> std::io::Result<Self> {
        use rustix::fs::{open, openat, Mode, OFlags};
        let parent = file
            .parent()
            .ok_or_else(|| std::io::Error::other("no cache parent"))?;
        let home = parent
            .parent()
            .ok_or_else(|| std::io::Error::other("no cache home"))?;
        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let root = open(home, flags, Mode::empty())?;
        let directory_name = parent
            .file_name()
            .ok_or_else(|| std::io::Error::other("no directory name"))?;
        let directory = match openat(&root, directory_name, flags, Mode::empty()) {
            Ok(directory) => Some(directory),
            Err(rustix::io::Errno::NOENT) => None,
            Err(error) => return Err(error.into()),
        };
        let name = file
            .file_name()
            .ok_or_else(|| std::io::Error::other("no cache name"))?
            .to_owned();
        Ok(Self {
            root,
            directory,
            directory_name: directory_name.to_owned(),
            name,
        })
    }
    fn read(&self) -> std::io::Result<std::fs::File> {
        use rustix::fs::{openat, Mode, OFlags};
        let directory = self.directory.as_ref().ok_or(rustix::io::Errno::NOENT)?;
        let fd = openat(
            directory,
            &self.name,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
        )?;
        let file = std::fs::File::from(fd);
        if !file.metadata()?.is_file() {
            return Err(std::io::Error::other("cache is not a regular file"));
        }
        Ok(file)
    }
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<()> {
        use rustix::fs::{
            mkdirat, openat, renameat, statat, unlinkat, AtFlags, FileType, Mode, OFlags,
        };
        if self.directory.is_none() {
            match mkdirat(&self.root, &self.directory_name, Mode::from_raw_mode(0o700)) {
                Ok(()) | Err(rustix::io::Errno::EXIST) => {}
                Err(error) => return Err(error.into()),
            }
            self.directory = Some(openat(
                &self.root,
                &self.directory_name,
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            )?);
        }
        let directory = self.directory.as_ref().ok_or(rustix::io::Errno::NOENT)?;
        if let Ok(facts) = statat(directory, &self.name, AtFlags::SYMLINK_NOFOLLOW) {
            if FileType::from_raw_mode(facts.st_mode) != FileType::RegularFile {
                return Ok(());
            }
        }
        let temp = format!(".probe-cache-{}.tmp", ulid::Ulid::generate());
        let result = (|| {
            let fd = openat(
                directory,
                temp.as_str(),
                OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::from_raw_mode(0o600),
            )?;
            std::fs::File::from(fd).write_all(bytes)?;
            renameat(directory, temp.as_str(), directory, &self.name)?;
            Ok(())
        })();
        if result.is_err() {
            let _ = unlinkat(directory, temp.as_str(), AtFlags::empty());
        }
        result
    }
}
#[derive(Serialize, Deserialize)]
struct Entry {
    key: ProbeKey,
    output: ProcessOutput,
}
#[derive(Serialize, Deserialize)]
struct Document {
    version: u32,
    entries: Vec<Entry>,
}
#[derive(Default)]
pub(crate) struct ProbeCache {
    directory: Option<CacheDirectory>,
    entries: Vec<Entry>,
}
impl ProbeCache {
    pub(crate) fn load(file: impl AsRef<Path>) -> Self {
        let directory = CacheDirectory::open(file.as_ref()).ok();
        let mut bytes = Vec::new();
        let entries = directory
            .as_ref()
            .and_then(|dir| dir.read().ok())
            .and_then(|input| {
                input.take(MAX_BYTES + 1).read_to_end(&mut bytes).ok()?;
                if bytes.len() as u64 > MAX_BYTES {
                    return None;
                }
                let document: Document = serde_json::from_slice(&bytes).ok()?;
                (document.version == 1 && document.entries.len() <= MAX_ENTRIES)
                    .then_some(document.entries)
            })
            .unwrap_or_default();
        Self { directory, entries }
    }
    pub(crate) fn get(&self, key: &ProbeKey) -> Option<ProcessOutput> {
        self.entries
            .iter()
            .find(|entry| entry.key == *key && cacheable(&entry.output))
            .map(|entry| entry.output.clone())
    }
    pub(crate) fn put(&mut self, key: ProbeKey, output: &ProcessOutput) {
        if !cacheable(output) {
            return;
        }
        self.entries.retain(|entry| entry.key.path != key.path);
        self.entries.push(Entry {
            key,
            output: output.clone(),
        });
        if self.entries.len() > MAX_ENTRIES {
            self.entries.remove(0);
        }
        let Some(directory) = &mut self.directory else {
            return;
        };
        let Ok(bytes) = serde_json::to_vec(&Document {
            version: 1,
            entries: self
                .entries
                .iter()
                .map(|entry| Entry {
                    key: entry.key.clone(),
                    output: entry.output.clone(),
                })
                .collect(),
        }) else {
            return;
        };
        let _ = directory.write(&bytes);
    }
}
fn cacheable(output: &ProcessOutput) -> bool {
    !output.timed_out
        && output.status == Some(0)
        && output.stdout.len() + output.stderr.len() <= 8192
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_directory_swap_keeps_reads_writes_and_cleanup_bound_or_escapes_home() {
        let home = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let parent = home.path().join(".skill-studio");
        let file = parent.join("version-probes.json");
        let mut directory = CacheDirectory::open(&file).unwrap();
        directory.write(b"original").unwrap();
        std::fs::rename(&parent, home.path().join("retained")).unwrap();
        std::os::unix::fs::symlink(outside.path(), &parent).unwrap();
        std::fs::write(outside.path().join("version-probes.json"), b"outside").unwrap();
        let mut bytes = String::new();
        directory
            .read()
            .unwrap()
            .read_to_string(&mut bytes)
            .unwrap();
        assert_eq!(bytes, "original");
        directory.write(b"updated").unwrap();
        assert_eq!(
            std::fs::read(home.path().join("retained/version-probes.json")).unwrap(),
            b"updated"
        );
        assert_eq!(
            std::fs::read(outside.path().join("version-probes.json")).unwrap(),
            b"outside"
        );
        assert_eq!(std::fs::read_dir(outside.path()).unwrap().count(), 1);
    }

    #[test]
    fn caching_under_symlinked_home_entries_skips_writes_or_modifies_an_outside_file() {
        for symlink_directory in [true, false] {
            let home = tempfile::tempdir().unwrap();
            let outside = tempfile::tempdir().unwrap();
            let parent = home.path().join(".skill-studio");
            let file = parent.join("version-probes.json");
            let victim = outside.path().join("version-probes.json");
            std::fs::write(&victim, b"untouched").unwrap();
            if symlink_directory {
                std::os::unix::fs::symlink(outside.path(), &parent).unwrap();
            } else {
                std::fs::create_dir(&parent).unwrap();
                std::os::unix::fs::symlink(&victim, &file).unwrap();
            }
            let program = home.path().join("program");
            std::fs::write(&program, b"\x7fELFfixture").unwrap();
            ProbeCache::load(file.clone()).put(ProbeKey::read(&program).unwrap(), &output());
            assert_eq!(std::fs::read(&victim).unwrap(), b"untouched");
            assert!(
                std::fs::symlink_metadata(if symlink_directory { &parent } else { &file })
                    .unwrap()
                    .file_type()
                    .is_symlink()
            );
            assert_eq!(std::fs::read_dir(outside.path()).unwrap().count(), 1);
        }
    }

    fn output() -> ProcessOutput {
        ProcessOutput {
            status: Some(0),
            stdout: "1.2.3".into(),
            stderr: String::new(),
            timed_out: false,
        }
    }
}
