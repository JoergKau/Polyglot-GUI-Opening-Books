// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026 Polyglot Studio contributors

//! Safe output files: atomic replacement and file-identity checks.
//!
//! Every engine operation writes through [`OutputFile`]. The data goes to a
//! temporary sibling first and only replaces the destination once
//! [`OutputFile::commit`] is called, so a cancelled, failed or panicking job
//! leaves an existing file exactly as it was.

use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{bail, Context, Result};

/// Prefix of the temporary files created next to an output.
const TEMP_PREFIX: &str = ".polyglot-studio-";

/// A buffered writer that replaces its destination only when committed.
///
/// Dropping the value without calling [`OutputFile::commit`] removes the
/// temporary file and leaves the destination untouched.
#[derive(Debug)]
pub(crate) struct OutputFile {
    /// `None` only after the temporary file has been closed.
    writer: Option<BufWriter<File>>,
    temp: PathBuf,
    target: PathBuf,
}

impl OutputFile {
    /// Opens a temporary file next to `path`.
    ///
    /// An existing symbolic link is followed, so committing replaces the file
    /// it points to rather than the link itself.
    pub(crate) fn create(path: &Path) -> Result<Self> {
        let target = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        if let Ok(metadata) = fs::metadata(&target) {
            if metadata.is_dir() {
                bail!("{} is a folder, not a file", path.display());
            }
            if metadata.permissions().readonly() {
                bail!("{} is write-protected", path.display());
            }
        }
        let (temp, file) = create_temp(folder_of(&target))
            .with_context(|| format!("creating {}", path.display()))?;
        Ok(Self {
            writer: Some(BufWriter::new(file)),
            temp,
            target,
        })
    }

    /// Finishes the file, moves it into place and returns its size in bytes.
    pub(crate) fn commit(mut self) -> Result<u64> {
        self.finish()
            .with_context(|| format!("writing {}", self.target.display()))
    }

    fn finish(&mut self) -> io::Result<u64> {
        let writer = self.writer()?;
        writer.flush()?;
        writer.get_ref().sync_all()?;
        let size = writer.get_ref().metadata()?.len();
        // Close the handle before renaming; Windows is strict about open files.
        self.writer = None;
        if let Ok(existing) = fs::metadata(&self.target) {
            // Best effort: some file systems do not support permissions.
            let _ = fs::set_permissions(&self.temp, existing.permissions());
        }
        fs::rename(&self.temp, &self.target)?;
        Ok(size)
    }

    fn writer(&mut self) -> io::Result<&mut BufWriter<File>> {
        self.writer
            .as_mut()
            .ok_or_else(|| io::Error::other("output file is already closed"))
    }
}

impl Write for OutputFile {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        self.writer()?.write(buffer)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.writer()?.flush()
    }
}

impl Drop for OutputFile {
    fn drop(&mut self) {
        self.writer = None;
        // After a successful commit the temporary name no longer exists.
        let _ = fs::remove_file(&self.temp);
    }
}

fn folder_of(path: &Path) -> &Path {
    match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    }
}

fn create_temp(folder: &Path) -> io::Result<(PathBuf, File)> {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    loop {
        let number = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = folder.join(format!("{TEMP_PREFIX}{}-{number}.tmp", std::process::id()));
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(file) => return Ok((path, file)),
            // Left behind by a killed process that had the same id.
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
}

/// Returns `true` if both paths name the same file.
///
/// Comparing the path text is not enough: symbolic links, hard links, `..`
/// segments and case-insensitive file systems all give one file several names.
/// Paths that do not exist yet are compared by folder and file name.
pub(crate) fn same_file(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if let (Ok(a), Ok(b)) = (fs::metadata(a), fs::metadata(b)) {
            return a.dev() == b.dev() && a.ino() == b.ino();
        }
    }
    match (resolve(a), resolve(b)) {
        (Some(a), Some(b)) => a == b,
        _ => false,
    }
}

/// Canonical folder and comparable file name; the file itself may be missing.
fn resolve(path: &Path) -> Option<(PathBuf, OsString)> {
    let path = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let folder = fs::canonicalize(folder_of(&path)).ok()?;
    let name = path.file_name()?;
    // macOS and Windows volumes ignore case by default.
    let name = if cfg!(any(target_os = "macos", windows)) {
        name.to_string_lossy().to_lowercase().into()
    } else {
        name.to_owned()
    };
    Some((folder, name))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> PathBuf {
        let folder = std::env::temp_dir().join(format!(
            "polyglot-studio-output-{}-{name}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&folder);
        fs::create_dir_all(&folder).unwrap();
        folder
    }

    fn names(folder: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(folder)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn commit_replaces_the_target_and_leaves_no_temporary_file() {
        let folder = folder("commit");
        let path = folder.join("book.bin");
        fs::write(&path, "old").unwrap();
        let mut output = OutputFile::create(&path).unwrap();
        output.write_all(b"new data").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"old");
        assert_eq!(output.commit().unwrap(), 8);
        assert_eq!(fs::read(&path).unwrap(), b"new data");
        assert_eq!(names(&folder), ["book.bin"]);
        let _ = fs::remove_dir_all(folder);
    }

    #[test]
    fn dropping_without_commit_keeps_the_target() {
        let folder = folder("drop");
        let path = folder.join("book.bin");
        fs::write(&path, "old").unwrap();
        let mut output = OutputFile::create(&path).unwrap();
        output.write_all(b"partial").unwrap();
        drop(output);
        assert_eq!(fs::read(&path).unwrap(), b"old");
        assert_eq!(names(&folder), ["book.bin"]);
        let _ = fs::remove_dir_all(folder);
    }

    #[test]
    fn folders_and_write_protected_files_are_refused() {
        let folder = folder("refuse");
        assert!(OutputFile::create(&folder).is_err());
        let path = folder.join("locked.bin");
        fs::write(&path, "old").unwrap();
        let original = fs::metadata(&path).unwrap().permissions();
        let mut locked = original.clone();
        locked.set_readonly(true);
        fs::set_permissions(&path, locked).unwrap();
        assert!(OutputFile::create(&path).is_err());
        fs::set_permissions(&path, original).unwrap();
        let _ = fs::remove_dir_all(folder);
    }

    #[test]
    fn same_file_sees_through_alternative_names() {
        let folder = folder("same");
        let path = folder.join("games.pgn");
        let other = folder.join("other.pgn");
        fs::write(&path, "a").unwrap();
        fs::write(&other, "a").unwrap();
        fs::create_dir(folder.join("sub")).unwrap();
        assert!(same_file(&path, &path));
        assert!(same_file(&path, &folder.join("sub/../games.pgn")));
        assert!(!same_file(&path, &other));
        // Files that do not exist yet.
        assert!(same_file(
            &folder.join("new.bin"),
            &folder.join("sub/../new.bin")
        ));
        assert!(!same_file(&folder.join("new.bin"), &folder.join("b.bin")));
        assert!(!same_file(&path, &folder.join("new.bin")));
        #[cfg(any(target_os = "macos", windows))]
        assert!(same_file(&folder.join("new.bin"), &folder.join("New.BIN")));
        #[cfg(unix)]
        {
            let link = folder.join("link.pgn");
            std::os::unix::fs::symlink(&path, &link).unwrap();
            assert!(same_file(&path, &link));
            let hard = folder.join("hard.pgn");
            fs::hard_link(&path, &hard).unwrap();
            assert!(same_file(&path, &hard));
        }
        let _ = fs::remove_dir_all(folder);
    }

    #[cfg(unix)]
    #[test]
    fn committing_through_a_symlink_keeps_the_link() {
        let folder = folder("symlink");
        let path = folder.join("book.bin");
        let link = folder.join("link.bin");
        fs::write(&path, "old").unwrap();
        std::os::unix::fs::symlink(&path, &link).unwrap();
        let mut output = OutputFile::create(&link).unwrap();
        output.write_all(b"new").unwrap();
        output.commit().unwrap();
        assert!(fs::symlink_metadata(&link).unwrap().is_symlink());
        assert_eq!(fs::read(&path).unwrap(), b"new");
        let _ = fs::remove_dir_all(folder);
    }
}
