#![doc = include_str!("../README.md")]
#![warn(missing_docs, clippy::missing_errors_doc)]

use sha2::{Digest, Sha256};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

/// The largest file, in bytes, that is opened or saved unless [`Options::max_bytes`] says
/// otherwise.
pub const DEFAULT_MAX_BYTES: u64 = 16 * 1024 * 1024;

fn size(bytes: &u64) -> String {
    const MIB: u64 = 1024 * 1024;
    if *bytes >= MIB && bytes.is_multiple_of(MIB) {
        format!("{} MiB", bytes / MIB)
    } else {
        format!("{bytes} bytes")
    }
}

/// Why a file was not read or written. Unless said otherwise, the file on disk is as it was.
///
/// What the system reported is not part of the message. It is the
/// [`source`](std::error::Error::source), which programs that print a whole chain of errors add.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// The system refused. Includes a file this user may not write.
    #[error("File I/O failed{}", at(path))]
    #[non_exhaustive]
    Io {
        /// The file that was being read or written. `None` for an error made with `From`, as
        /// by `?` inside a check given to [`replace`].
        path: Option<PathBuf>,
        /// What the system reported. It may name the temporary file that was in use.
        source: std::io::Error,
    },
    /// The file is not UTF-8 text, or holds NUL, as other encodings and binary files do.
    #[error("Only UTF-8 text is supported; the file was not changed")]
    Encoding,
    /// Larger than the limit, which is given in bytes.
    #[error("Files larger than {} are not supported", size(.0))]
    TooLarge(u64),
    /// The file on disk is no longer what was expected.
    #[error("The file changed on disk. Reload, save a copy, or explicitly overwrite it")]
    Changed,
    /// The file has been deleted or moved.
    #[error("The file no longer exists. Save As or explicitly recreate it")]
    Missing,
    /// The endings of a [`Text`] do not match its lines. [`Text::set_text`] keeps them matched.
    #[error("Invalid newline metadata")]
    Newlines,
    /// The [`Text`] to write holds NUL, so the file could not be opened again.
    #[error("The text contains a NUL character, which is not supported")]
    Nul,
    /// The path is a folder or something else that is not a regular file.
    #[error("The target is not a regular file")]
    NotFile,
    /// Windows stopped part way through replacing a file, and the old contents could not be put
    /// back. Nothing is deleted: what there was is in the files named here.
    #[error(
        "Replacing {} stopped part way{}; the new contents are in {}",
        path.display(), original_in(original), new.display()
    )]
    #[non_exhaustive]
    Interrupted {
        /// The file that was being replaced. There may be nothing there now.
        path: PathBuf,
        /// Where the old contents are. `None` if the system did not keep them.
        original: Option<PathBuf>,
        /// Where the new contents are.
        new: PathBuf,
        /// What the system reported.
        source: std::io::Error,
    },
}

impl From<std::io::Error> for Error {
    fn from(source: std::io::Error) -> Self {
        Self::Io { path: None, source }
    }
}

fn at(path: &Option<PathBuf>) -> String {
    path.as_ref()
        .map(|path| format!(" on {}", path.display()))
        .unwrap_or_default()
}

fn original_in(path: &Option<PathBuf>) -> String {
    path.as_ref()
        .map(|path| format!("; the old contents are in {}", path.display()))
        .unwrap_or_default()
}

/// Says which file an error from the system was about.
fn io_at(path: &Path) -> impl FnOnce(std::io::Error) -> Error + '_ {
    |source| Error::Io {
        path: Some(path.to_owned()),
        source,
    }
}

/// `path` in the form that Windows accepts at any length: absolute, after `\\?\`.
// WHY: the standard library does this for long paths, but not `ReplaceFileW` or `tempfile`'s
// rename. It is done at every length, because the temporary file's name can be longer than the
// target's, and a short relative path can lead to a long one.
#[cfg(windows)]
fn long(path: &Path) -> std::io::Result<PathBuf> {
    use std::path::{Component, Prefix};
    // `absolute` tidies the path as Windows would have, which it no longer does after `\\?\`.
    let full = std::path::absolute(path)?;
    let Some(Component::Prefix(prefix)) = full.components().next() else {
        return Ok(full);
    };
    let (start, skip) = match prefix.kind() {
        Prefix::Disk(_) => (r"\\?\", 0),
        // `\\server\share` becomes `\\?\UNC\server\share`.
        Prefix::UNC(..) => (r"\\?\UNC\", 2),
        // Already in that form, or a device such as `NUL`.
        _ => return Ok(full),
    };
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    let rest: Vec<u16> = full.as_os_str().encode_wide().skip(skip).collect();
    let mut long = std::ffi::OsString::from(start);
    long.push(std::ffi::OsString::from_wide(&rest));
    Ok(long.into())
}

#[cfg(not(windows))]
fn long(path: &Path) -> std::io::Result<PathBuf> {
    Ok(path.to_owned())
}

/// What ends a line. With the `serde` feature, serialized as the characters themselves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum LineEnding {
    /// `\n`, usual on Linux and macOS.
    #[cfg_attr(feature = "serde", serde(rename = "\n"))]
    Lf,
    /// `\r\n`, usual on Windows.
    #[cfg_attr(feature = "serde", serde(rename = "\r\n"))]
    CrLf,
    /// `\r` alone.
    #[cfg_attr(feature = "serde", serde(rename = "\r"))]
    Cr,
}

impl LineEnding {
    /// The characters that end a line.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Lf => "\n",
            Self::CrLf => "\r\n",
            Self::Cr => "\r",
        }
    }
}

/// The contents of a file, as an editor works with them. The default is that of an empty file.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[cfg_attr(
    feature = "serde",
    derive(serde::Serialize, serde::Deserialize),
    serde(rename_all = "camelCase")
)]
pub struct Text {
    /// Normalized editor text; endings have one entry per '\n'.
    pub text: String,
    /// The ending of each line that has one.
    pub endings: Vec<LineEnding>,
    /// Whether the file starts with a UTF-8 byte order mark.
    pub bom: bool,
}

impl Text {
    /// Text that did not come from a file, such as an untitled document, with every line ending
    /// in `ending` and no byte order mark. `text` may use any line endings; they only mark where
    /// its lines break.
    ///
    /// Text without line breaks has nowhere to keep `ending`, so lines added to it later with
    /// [`set_text`](Self::set_text) end in `\n`. Use [`set_endings`](Self::set_endings) then.
    ///
    /// # Examples
    ///
    /// ```
    /// use safe_text_file::{LineEnding, Text};
    ///
    /// let text = Text::new("one\ntwo\n", LineEnding::CrLf);
    /// assert_eq!(text.encode()?, b"one\r\ntwo\r\n");
    /// # Ok::<(), safe_text_file::Error>(())
    /// ```
    pub fn new(text: &str, ending: LineEnding) -> Self {
        let mut new = Self {
            text: normalize(text),
            ..Self::default()
        };
        new.set_endings(ending);
        new
    }

    /// Reads the contents of a file.
    ///
    /// # Errors
    ///
    /// [`Error::Encoding`] for anything but UTF-8 text without NUL.
    ///
    /// # Examples
    ///
    /// ```
    /// use safe_text_file::{LineEnding, Text};
    ///
    /// let text = Text::decode(b"one\r\ntwo\n")?;
    /// assert_eq!(text.text, "one\ntwo\n");
    /// assert_eq!(text.endings, [LineEnding::CrLf, LineEnding::Lf]);
    /// # Ok::<(), safe_text_file::Error>(())
    /// ```
    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        let bom = bytes.starts_with(&[0xef, 0xbb, 0xbf]);
        let source = std::str::from_utf8(if bom { &bytes[3..] } else { bytes })
            .map_err(|_| Error::Encoding)?;
        if source.contains('\0') {
            return Err(Error::Encoding);
        }
        let mut text = String::with_capacity(source.len());
        let mut endings = Vec::new();
        let mut chars = source.chars().peekable();
        while let Some(ch) = chars.next() {
            if ch == '\r' {
                let ending = if chars.peek() == Some(&'\n') {
                    chars.next();
                    LineEnding::CrLf
                } else {
                    LineEnding::Cr
                };
                endings.push(ending);
                text.push('\n');
            } else {
                if ch == '\n' {
                    endings.push(LineEnding::Lf);
                }
                text.push(ch);
            }
        }
        Ok(Self { text, endings, bom })
    }

    /// The bytes to write: the text with its mark and endings put back.
    ///
    /// # Errors
    ///
    /// [`Error::Nul`] if the text holds NUL, and [`Error::Newlines`] if it holds `\r`, if `endings`
    /// does not match its lines, or if an empty line ending in `\n` follows one ending in `\r`,
    /// as the two would be read back as one `\r\n`.
    ///
    /// # Examples
    ///
    /// ```
    /// let text = safe_text_file::Text::decode(b"\xef\xbb\xbfone\r\n")?;
    /// assert_eq!(text.encode()?, b"\xef\xbb\xbfone\r\n");
    /// # Ok::<(), safe_text_file::Error>(())
    /// ```
    pub fn encode(&self) -> Result<Vec<u8>, Error> {
        if self.text.contains('\0') {
            return Err(Error::Nul);
        }
        if self.text.contains('\r') || self.text.matches('\n').count() != self.endings.len() {
            return Err(Error::Newlines);
        }
        let mut lines = self.text.split('\n').skip(1);
        let joins = |pair: &[LineEnding]| {
            let empty = lines.next() == Some("");
            empty && pair == [LineEnding::Cr, LineEnding::Lf]
        };
        if self.endings.windows(2).any(joins) {
            return Err(Error::Newlines);
        }
        let mut bytes = if self.bom {
            vec![0xef, 0xbb, 0xbf]
        } else {
            Vec::new()
        };
        let mut parts = self.text.split('\n');
        bytes.extend_from_slice(parts.next().unwrap_or_default().as_bytes());
        for (part, ending) in parts.zip(&self.endings) {
            bytes.extend_from_slice(ending.as_str().as_bytes());
            bytes.extend_from_slice(part.as_bytes());
        }
        Ok(bytes)
    }

    /// Replaces the text with an edited copy, working out the line endings so that `encode`
    /// keeps the file's own.
    ///
    /// Lines before and after the edit keep their endings. Within it, endings are reused in
    /// order, and any further line gets the one the file uses most (`\n` if it has none). The
    /// new text may use any line endings; they only mark where its lines break. One exception: an
    /// empty line after a `\r` ends in `\r` rather than `\n`, or the two would become one `\r\n`.
    ///
    /// # Examples
    ///
    /// ```
    /// let mut text = safe_text_file::Text::decode(b"one\r\ntwo\r\n")?;
    /// text.set_text("one\nand a half\ntwo\n");
    /// assert_eq!(text.encode()?, b"one\r\nand a half\r\ntwo\r\n");
    /// # Ok::<(), safe_text_file::Error>(())
    /// ```
    pub fn set_text(&mut self, text: &str) {
        let text = normalize(text);
        let old_lines: Vec<&str> = self.text.split('\n').collect();
        let new_lines: Vec<&str> = text.split('\n').collect();
        // An ending belongs to the line it ends; the last line has none.
        let old = self.endings.len().min(old_lines.len() - 1);
        let new = new_lines.len() - 1;
        let shared = old.min(new);
        let before = (0..shared)
            .take_while(|&i| old_lines[i] == new_lines[i])
            .count();
        let after = (1..=shared - before)
            .take_while(|&i| old_lines[old - i] == new_lines[new - i])
            .count();

        let usual = self.usual_ending();
        let mut endings = self.endings[..before].to_vec();
        let mut replaced = self.endings[before..old - after].iter();
        endings.extend((before..new - after).map(|_| *replaced.next().unwrap_or(&usual)));
        endings.extend_from_slice(&self.endings[old - after..old]);
        // In order, so that a run of empty lines is mended throughout.
        for i in 1..endings.len() {
            if new_lines[i].is_empty() && endings[i - 1..=i] == [LineEnding::Cr, LineEnding::Lf] {
                endings[i] = LineEnding::Cr;
            }
        }
        self.endings = endings;
        self.text = text;
    }

    /// Makes every line end in `ending`, as when a person asks to convert the file.
    ///
    /// # Examples
    ///
    /// ```
    /// use safe_text_file::{LineEnding, Text};
    ///
    /// let mut text = Text::decode(b"one\r\ntwo\n")?;
    /// text.set_endings(LineEnding::Lf);
    /// assert_eq!(text.encode()?, b"one\ntwo\n");
    /// # Ok::<(), safe_text_file::Error>(())
    /// ```
    pub fn set_endings(&mut self, ending: LineEnding) {
        self.endings = vec![ending; self.text.matches('\n').count()];
    }

    /// Whether the lines do not all end alike.
    ///
    /// # Examples
    ///
    /// ```
    /// use safe_text_file::Text;
    ///
    /// assert!(Text::decode(b"one\r\ntwo\n")?.has_mixed_endings());
    /// assert!(!Text::decode(b"one\r\ntwo\r\n")?.has_mixed_endings());
    /// # Ok::<(), safe_text_file::Error>(())
    /// ```
    pub fn has_mixed_endings(&self) -> bool {
        self.endings.windows(2).any(|pair| pair[0] != pair[1])
    }

    /// The most frequent ending, or the first of those that tie. `\n` if no line has one.
    ///
    /// # Examples
    ///
    /// ```
    /// use safe_text_file::{LineEnding, Text};
    ///
    /// let text = Text::decode(b"one\r\ntwo\nthree\r\n")?;
    /// assert_eq!(text.usual_ending(), LineEnding::CrLf);
    /// # Ok::<(), safe_text_file::Error>(())
    /// ```
    pub fn usual_ending(&self) -> LineEnding {
        // In the order they first appear, so at most three.
        let mut counts: Vec<(LineEnding, usize)> = Vec::new();
        for &ending in &self.endings {
            match counts.iter_mut().find(|(seen, _)| *seen == ending) {
                Some((_, count)) => *count += 1,
                None => counts.push((ending, 1)),
            }
        }
        // Reversed because `max_by_key` returns the last of those that tie.
        counts
            .into_iter()
            .rev()
            .max_by_key(|&(_, count)| count)
            .map_or(LineEnding::Lf, |(ending, _)| ending)
    }
}

/// `text` with every line ending made `\n`.
fn normalize(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

/// The SHA-256 of `bytes`, in hexadecimal.
pub fn fingerprint(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn identity(path: &Path) -> std::io::Result<u64> {
    use std::hash::{Hash, Hasher};
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    same_file::Handle::from_path(path)?.hash(&mut hash);
    // Do not pin a Windows file handle across replacement. Identity is a hint
    // alongside the content hash; filesystem IDs may be reused after deletion.
    Ok(hash.finish())
}

/// A text file that has been opened, and what it held then.
///
/// No handle to the file is kept open.
#[derive(Debug)]
pub struct File {
    /// Where the file is, with symlinks resolved.
    path: PathBuf,
    /// The [`fingerprint`] of the bytes last read or written, or given to [`File::resume`].
    baseline: String,
    /// The text last read or written.
    text: Text,
    /// Whether this user could not write to the file when it was opened or recreated.
    readonly: bool,
    identity: u64,
    max_bytes: u64,
}

/// The copy on disk, as [`File::external_copy`] found it.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct ExternalCopy {
    /// What the copy holds.
    pub text: Text,
    /// Identifies the copy, for [`Overwrite::Revision`].
    pub revision: String,
}

/// What [`File::save`] does about a file that changed on disk since it was last read or written.
/// For [`File::save_as`], which has not read the file, any file at the path counts as changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Overwrite<'a> {
    /// Write only if the file is as it was left.
    Never,
    /// Write whatever is there, and write the file again if it was deleted.
    Always,
    /// Write only while [`File::external_revision`] returns this value, so that a person who
    /// agreed to overwrite one copy does not overwrite another unseen.
    /// [`File::external_copy`] gives the same value, with the text.
    Revision(&'a str),
}

/// How to open a [`File`]. Start from [`File::options`].
#[derive(Clone, Debug)]
pub struct Options {
    max_bytes: u64,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            max_bytes: DEFAULT_MAX_BYTES,
        }
    }
}

impl Options {
    /// The largest file, in bytes, to open or save. [`DEFAULT_MAX_BYTES`] unless set.
    ///
    /// The whole file is held in memory, and read again each time it is checked for outside
    /// changes, so raise this with care.
    pub fn max_bytes(mut self, max_bytes: u64) -> Self {
        self.max_bytes = max_bytes;
        self
    }

    /// Opens a file, following symlinks.
    ///
    /// # Errors
    ///
    /// Those of [`read_bytes`] and [`Text::decode`].
    ///
    /// # Examples
    ///
    /// ```
    /// # let folder = tempfile::tempdir()?;
    /// # let path = folder.path().join("notes.txt");
    /// std::fs::write(&path, "hello")?;
    /// let file = safe_text_file::File::options().max_bytes(5).open(&path)?;
    /// assert_eq!(file.text().text, "hello");
    /// # Ok::<(), safe_text_file::Error>(())
    /// ```
    pub fn open(&self, path: impl AsRef<Path>) -> Result<File, Error> {
        let path = path.as_ref();
        let path = fs::canonicalize(path).map_err(io_at(path))?;
        let bytes = read_bytes(&path, self.max_bytes)?;
        let text = Text::decode(&bytes)?;
        Ok(File {
            identity: identity(&path).map_err(io_at(&path))?,
            readonly: read_only(&path, &fs::metadata(&path).map_err(io_at(&path))?),
            path,
            baseline: fingerprint(&bytes),
            text,
            max_bytes: self.max_bytes,
        })
    }

    /// Opens a file to go on with an edit begun earlier. See [`File::resume`].
    ///
    /// # Errors
    ///
    /// Those of [`open`](Self::open).
    pub fn resume(&self, path: impl AsRef<Path>, baseline: &str) -> Result<File, Error> {
        let mut file = self.open(path)?;
        file.baseline = baseline.to_owned();
        Ok(file)
    }

    /// Writes `text` to a file that need not be open, or exist, and returns it opened. See
    /// [`File::save_as`].
    ///
    /// # Errors
    ///
    /// Those of [`File::save_as`].
    ///
    /// # Examples
    ///
    /// ```
    /// # let folder = tempfile::tempdir()?;
    /// # let path = folder.path().join("notes.txt");
    /// use safe_text_file::{Error, File, Overwrite, Text};
    ///
    /// let options = File::options().max_bytes(5);
    /// let refused = options.save_as(&path, Text::decode(b"too long")?, Overwrite::Never);
    /// assert!(matches!(refused, Err(Error::TooLarge(5))));
    /// # Ok::<(), safe_text_file::Error>(())
    /// ```
    pub fn save_as(
        &self,
        path: impl AsRef<Path>,
        text: Text,
        overwrite: Overwrite<'_>,
    ) -> Result<File, Error> {
        let path = path.as_ref();
        // No bytes have this baseline, so whatever is on disk counts as changed.
        let mut file = File {
            path: resolve(path).map_err(io_at(path))?,
            baseline: String::new(),
            text: Text::default(),
            readonly: false,
            identity: 0,
            max_bytes: self.max_bytes,
        };
        match overwrite {
            Overwrite::Never => file.create(text)?,
            _ => file.save(text, overwrite)?,
        }
        Ok(file)
    }
}

/// `path` with symlinks resolved, as [`File`] keeps it, though there may be no file there yet.
fn resolve(path: &Path) -> std::io::Result<PathBuf> {
    // On Windows this also tidies the name, which is no longer done once it follows `\\?\`.
    let full = long(path)?;
    match fs::canonicalize(&full) {
        Err(error) if is_gone(&error) => {
            let name = full.file_name().ok_or(error)?;
            Ok(fs::canonicalize(folder_of(&full))?.join(name))
        }
        resolved => resolved,
    }
}

/// Reads a regular file of at most `max_bytes`, such as [`DEFAULT_MAX_BYTES`].
///
/// # Errors
///
/// [`Error::NotFile`] for a folder or anything else that is not a regular file,
/// [`Error::TooLarge`] for more than `max_bytes`, and [`Error::Io`] if it cannot be read, which
/// includes a file that does not exist.
///
/// # Examples
///
/// ```
/// # let folder = tempfile::tempdir()?;
/// # let path = folder.path().join("notes.txt");
/// use safe_text_file::{DEFAULT_MAX_BYTES, read_bytes};
///
/// std::fs::write(&path, "hello")?;
/// assert_eq!(read_bytes(&path, DEFAULT_MAX_BYTES)?, b"hello");
/// # Ok::<(), safe_text_file::Error>(())
/// ```
pub fn read_bytes(path: impl AsRef<Path>, max_bytes: u64) -> Result<Vec<u8>, Error> {
    let path = path.as_ref();
    let metadata = fs::metadata(path).map_err(io_at(path))?;
    if !metadata.is_file() {
        return Err(Error::NotFile);
    }
    if metadata.len() > max_bytes {
        return Err(Error::TooLarge(max_bytes));
    }
    // Bound the read even if another process grows the file after metadata().
    use std::io::Read;
    let mut bytes = Vec::new();
    fs::File::open(path)
        .and_then(|file| {
            file.take(max_bytes.saturating_add(1))
                .read_to_end(&mut bytes)
        })
        .map_err(io_at(path))?;
    if bytes.len() as u64 > max_bytes {
        return Err(Error::TooLarge(max_bytes));
    }
    Ok(bytes)
}

/// Whether the error says that there is no such file, not merely that it cannot be reached.
fn is_gone(error: &std::io::Error) -> bool {
    // Windows calls a server or share that cannot be found "not found" as well.
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::{ERROR_BAD_NET_NAME, ERROR_BAD_NETPATH};
        let lost = [ERROR_BAD_NETPATH, ERROR_BAD_NET_NAME];
        if (error.raw_os_error()).is_some_and(|code| lost.contains(&(code as u32))) {
            return false;
        }
    }
    error.kind() == std::io::ErrorKind::NotFound
}

/// Whether this user may not write to the file.
// WHY: replacing a file only needs permission to write to its folder, so without asking, a file
// someone else protected would be replaced, and become ours. The permission bits alone only tell
// whether anyone at all may write. Opening for writing asks the system, and changes nothing.
fn read_only(path: &Path, metadata: &fs::Metadata) -> bool {
    metadata.permissions().readonly()
        || fs::OpenOptions::new()
            .write(true)
            .open(path)
            // Other failures, such as a file in use, are left for the save itself to report.
            .is_err_and(|error| error.kind() == std::io::ErrorKind::PermissionDenied)
}

impl File {
    /// The path of the opened file, with symlinks resolved. On Windows it starts with `\\?\`,
    /// which some programs do not accept and people do not expect to see.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The [`fingerprint`] of the bytes last read or written, or what was given to
    /// [`resume`](Self::resume) until the file is saved. It depends on nothing else, so it can be
    /// stored.
    pub fn baseline(&self) -> &str {
        &self.baseline
    }

    /// Whether this user could not write to the file when it was opened. A later
    /// [`save`](Self::save) or [`recreate`](Self::recreate) that writes it brings this up to date.
    /// If `false`, saving can still fail, as it also needs permission to create files in the folder.
    pub fn is_readonly(&self) -> bool {
        self.readonly
    }

    /// The text last read or written.
    pub fn text(&self) -> &Text {
        &self.text
    }

    /// Settings for opening a file, when the defaults do not suit.
    pub fn options() -> Options {
        Options::default()
    }

    /// Opens a file of at most [`DEFAULT_MAX_BYTES`], following symlinks.
    ///
    /// # Errors
    ///
    /// Those of [`read_bytes`] and [`Text::decode`].
    ///
    /// # Examples
    ///
    /// ```
    /// # let folder = tempfile::tempdir()?;
    /// # let path = folder.path().join("notes.txt");
    /// std::fs::write(&path, "hello\r\n")?;
    /// let file = safe_text_file::File::open(&path)?;
    /// assert_eq!(file.text().text, "hello\n");
    /// # Ok::<(), safe_text_file::Error>(())
    /// ```
    pub fn open(path: impl AsRef<Path>) -> Result<Self, Error> {
        Options::default().open(path)
    }

    /// Opens a file to go on with an edit begun earlier, such as a draft kept through a crash.
    /// `baseline` is what [`baseline`](Self::baseline) returned then, stored with the draft.
    ///
    /// If the file no longer holds what it did, it counts as changed on disk, just as if it had
    /// been open all along: [`save`](Self::save) with [`Overwrite::Never`] refuses, and
    /// [`external_copy`](Self::external_copy) gives what is there. Only the contents are compared,
    /// so a file replaced by an identical one in the meantime counts as unchanged.
    ///
    /// [`text`](Self::text) is what is on disk now, not the draft nor what the draft began from.
    ///
    /// # Errors
    ///
    /// Those of [`open`](Self::open). If the file is gone, [`save_as`](Self::save_as) with
    /// [`Overwrite::Never`] can write the draft there again.
    ///
    /// # Examples
    ///
    /// ```
    /// # let folder = tempfile::tempdir()?;
    /// # let path = folder.path().join("notes.txt");
    /// use safe_text_file::{Error, File, Overwrite, Text};
    ///
    /// std::fs::write(&path, "one")?;
    /// let baseline = File::open(&path)?.baseline().to_owned();
    /// let draft = Text::decode(b"one and a half")?;
    ///
    /// // The program stops, and someone edits the file before it runs again.
    /// std::fs::write(&path, "theirs")?;
    ///
    /// let mut file = File::resume(&path, &baseline)?;
    /// assert!(matches!(file.save(draft, Overwrite::Never), Err(Error::Changed)));
    /// # Ok::<(), safe_text_file::Error>(())
    /// ```
    pub fn resume(path: impl AsRef<Path>, baseline: &str) -> Result<Self, Error> {
        Self::options().resume(path, baseline)
    }

    /// Writes `text` to `path` and returns the file opened, as for "Save As" or the first save of
    /// an untitled document. Opening the path after writing it could instead take up what another
    /// program wrote in between.
    ///
    /// `overwrite` says what to do if there is a file at `path` already:
    ///
    /// - [`Overwrite::Never`] fails and leaves it as it was.
    /// - [`Overwrite::Always`] replaces it, for when the person has agreed to that, as most file
    ///   dialogs ask. It need not be a text file. Its permissions are kept.
    /// - [`Overwrite::Revision`] replaces only that copy, and needs it to be there.
    ///
    /// Symlinks are followed, but with [`Overwrite::Always`] one that leads nowhere is itself
    /// replaced. A [`File`] that is already open is not affected, even if it is at the same path.
    ///
    /// # Errors
    ///
    /// With [`Overwrite::Never`], those of [`create_new`], which include [`Error::Io`] of the kind
    /// [`AlreadyExists`](std::io::ErrorKind::AlreadyExists). Otherwise those of
    /// [`save`](Self::save). Those of [`Text::encode`] or [`Error::TooLarge`] for text that cannot
    /// be written. An [`Error::Io`] from looking at the file just after it was written means the
    /// text is on disk, though no [`File`] is returned.
    ///
    /// # Examples
    ///
    /// ```
    /// # let folder = tempfile::tempdir()?;
    /// # let path = folder.path().join("notes.txt");
    /// use safe_text_file::{File, Overwrite, Text};
    ///
    /// let mut file = File::save_as(&path, Text::decode(b"one")?, Overwrite::Never)?;
    /// file.save(Text::decode(b"two")?, Overwrite::Never)?;
    ///
    /// // There is a file now, so it takes more to replace it.
    /// let other = Text::decode(b"three")?;
    /// assert!(File::save_as(&path, other.clone(), Overwrite::Never).is_err());
    /// File::save_as(&path, other, Overwrite::Always)?;
    /// assert_eq!(std::fs::read(&path)?, b"three");
    /// # Ok::<(), safe_text_file::Error>(())
    /// ```
    pub fn save_as(
        path: impl AsRef<Path>,
        text: Text,
        overwrite: Overwrite<'_>,
    ) -> Result<Self, Error> {
        Self::options().save_as(path, text, overwrite)
    }

    /// The bytes to write for `text`, if this file may hold that many.
    fn encode(&self, text: &Text) -> Result<Vec<u8>, Error> {
        let bytes = text.encode()?;
        if bytes.len() as u64 > self.max_bytes {
            return Err(Error::TooLarge(self.max_bytes));
        }
        Ok(bytes)
    }

    /// The bytes on disk and their revision, if they differ from those last read or written.
    fn external(&self) -> Result<Option<(Vec<u8>, String)>, Error> {
        let bytes = match read_bytes(&self.path, self.max_bytes) {
            Err(Error::Io { source, .. }) if is_gone(&source) => return Err(Error::Missing),
            read => read?,
        };
        let hash = fingerprint(&bytes);
        // If the file is replaced just before this, the revision fits neither copy, unless they
        // are equal, so it permits overwriting neither.
        let identity = identity(&self.path).map_err(io_at(&self.path))?;
        Ok((hash != self.baseline || identity != self.identity)
            .then(|| (bytes, format!("{hash}:{identity}"))))
    }

    /// Identifies the copy on disk if it differs from the one last read or written, else
    /// `None`. Pass it to [`save`](Self::save) as [`Overwrite::Revision`] once the person has seen
    /// that copy.
    ///
    /// # Errors
    ///
    /// [`Error::Missing`] if the file has been deleted or moved, and those of [`read_bytes`].
    ///
    /// # Examples
    ///
    /// ```
    /// # let folder = tempfile::tempdir()?;
    /// # let path = folder.path().join("notes.txt");
    /// std::fs::write(&path, "one")?;
    /// let file = safe_text_file::File::open(&path)?;
    /// assert_eq!(file.external_revision()?, None);
    ///
    /// std::fs::write(&path, "two")?;
    /// assert!(file.external_revision()?.is_some());
    /// # Ok::<(), safe_text_file::Error>(())
    /// ```
    pub fn external_revision(&self) -> Result<Option<String>, Error> {
        Ok(self.external()?.map(|(_, revision)| revision))
    }

    /// The copy on disk if it differs from the one last read or written, else `None`. Its text
    /// and revision come from the same read, so a person who is shown the text and agrees to
    /// overwrite it overwrites nothing else.
    ///
    /// The text can equal [`text`](Self::text), if the file was replaced by an identical one.
    ///
    /// # Errors
    ///
    /// Those of [`external_revision`](Self::external_revision), and [`Error::Encoding`] if the
    /// copy is not text. `external_revision` can still identify it then.
    ///
    /// # Examples
    ///
    /// ```
    /// # let folder = tempfile::tempdir()?;
    /// # let path = folder.path().join("notes.txt");
    /// use safe_text_file::{File, Overwrite, Text};
    ///
    /// std::fs::write(&path, "one")?;
    /// let mut file = File::open(&path)?;
    /// std::fs::write(&path, "theirs")?;
    ///
    /// if let Some(copy) = file.external_copy()? {
    ///     println!("On disk now: {}", copy.text.text);
    ///     // Once the person agrees:
    ///     file.save(Text::decode(b"mine")?, Overwrite::Revision(&copy.revision))?;
    /// }
    /// assert_eq!(std::fs::read(&path)?, b"mine");
    /// # Ok::<(), safe_text_file::Error>(())
    /// ```
    pub fn external_copy(&self) -> Result<Option<ExternalCopy>, Error> {
        let Some((bytes, revision)) = self.external()? else {
            return Ok(None);
        };
        let text = Text::decode(&bytes)?;
        Ok(Some(ExternalCopy { text, revision }))
    }

    /// Whether the file on disk differs from the one last read or written.
    ///
    /// # Errors
    ///
    /// Those of [`external_revision`](Self::external_revision).
    ///
    /// # Examples
    ///
    /// ```
    /// # let folder = tempfile::tempdir()?;
    /// # let path = folder.path().join("notes.txt");
    /// std::fs::write(&path, "one")?;
    /// let file = safe_text_file::File::open(&path)?;
    /// std::fs::write(&path, "two")?;
    /// assert!(file.changed()?);
    /// # Ok::<(), safe_text_file::Error>(())
    /// ```
    pub fn changed(&self) -> Result<bool, Error> {
        Ok(self.external_revision()?.is_some())
    }

    /// Writes `text` to the file. `overwrite` says what to do if the file changed on disk.
    ///
    /// With [`Overwrite::Never`], text equal to what was last read or written is not written again.
    ///
    /// # Errors
    ///
    /// [`Error::Changed`] or [`Error::Missing`] if the file is not as `overwrite` requires.
    /// Those of [`Text::encode`] or [`Error::TooLarge`] for text that cannot be written, and
    /// otherwise those of [`replace`]. An [`Error::Io`] from looking at the file just after it was replaced
    /// means the new text is on disk, though this [`File`] has not recorded it.
    ///
    /// # Examples
    ///
    /// ```
    /// # let folder = tempfile::tempdir()?;
    /// # let path = folder.path().join("notes.txt");
    /// use safe_text_file::{Error, File, Overwrite, Text};
    ///
    /// std::fs::write(&path, "one")?;
    /// let mut file = File::open(&path)?;
    /// std::fs::write(&path, "someone else's")?;
    ///
    /// let mine = Text::decode(b"mine")?;
    /// let refused = file.save(mine.clone(), Overwrite::Never);
    /// assert!(matches!(refused, Err(Error::Changed)));
    ///
    /// // Show the person what is on disk, then replace that copy and no other.
    /// if let Some(seen) = file.external_revision()? {
    ///     file.save(mine, Overwrite::Revision(&seen))?;
    /// }
    /// assert_eq!(std::fs::read(&path)?, b"mine");
    /// # Ok::<(), safe_text_file::Error>(())
    /// ```
    pub fn save(&mut self, text: Text, overwrite: Overwrite<'_>) -> Result<(), Error> {
        let check = || {
            let as_expected = match overwrite {
                Overwrite::Never => !self.changed()?,
                Overwrite::Always => true,
                Overwrite::Revision(seen) => self.external_revision()?.as_deref() == Some(seen),
            };
            if as_expected {
                Ok(())
            } else {
                Err(Error::Changed)
            }
        };
        check()?;
        let bytes = self.encode(&text)?;
        if overwrite == Overwrite::Never && fingerprint(&bytes) == self.baseline {
            return Ok(());
        }
        replace(&self.path, &bytes, check)?;
        // `replace` refuses a read-only file, so what it just wrote is writable.
        self.readonly = false;
        self.baseline = fingerprint(&bytes);
        self.identity = identity(&self.path).map_err(io_at(&self.path))?;
        self.text = text;
        Ok(())
    }

    /// Explicitly recreate a deleted file, without overwriting one that reappears.
    ///
    /// # Errors
    ///
    /// [`Error::Changed`] if there is a file at the path again, those of [`Text::encode`] or
    /// [`Error::TooLarge`] for text that cannot be written, and [`Error::Io`] if the system refuses,
    /// as it does when the folder is gone.
    ///
    /// # Examples
    ///
    /// ```
    /// # let folder = tempfile::tempdir()?;
    /// # let path = folder.path().join("notes.txt");
    /// use safe_text_file::{File, Text};
    ///
    /// std::fs::write(&path, "one")?;
    /// let mut file = File::open(&path)?;
    /// std::fs::remove_file(&path)?;
    /// file.recreate(Text::decode(b"again")?)?;
    /// # Ok::<(), safe_text_file::Error>(())
    /// ```
    pub fn recreate(&mut self, text: Text) -> Result<(), Error> {
        self.create(text).map_err(|error| match error {
            Error::Io { source, .. } if source.kind() == std::io::ErrorKind::AlreadyExists => {
                Error::Changed
            }
            other => other,
        })
    }

    /// Writes `text` to a new file at this path, and records it.
    fn create(&mut self, text: Text) -> Result<(), Error> {
        let bytes = self.encode(&text)?;
        create_new(&self.path, &bytes)?;
        self.baseline = fingerprint(&bytes);
        self.identity = identity(&self.path).map_err(io_at(&self.path))?;
        let metadata = fs::metadata(&self.path).map_err(io_at(&self.path))?;
        self.readonly = read_only(&self.path, &metadata);
        self.text = text;
        Ok(())
    }
}

/// Writes `bytes` to a new file at `path`, only if there is nothing there. The file appears
/// whole or not at all, with the same permissions as any other new file. On Unix, a drive that
/// cannot rename without overwriting, such as exFAT on macOS, shows it empty for a moment first.
///
/// # Errors
///
/// [`Error::Io`], of the kind [`AlreadyExists`](std::io::ErrorKind::AlreadyExists) if there is
/// a file, folder or symlink at `path`, which is left as it was. Parent folders are not created.
///
/// # Examples
///
/// ```
/// # let folder = tempfile::tempdir()?;
/// # let path = folder.path().join("notes.txt");
/// use safe_text_file::{Error, create_new};
///
/// create_new(&path, b"first")?;
/// assert!(matches!(create_new(&path, b"second"), Err(Error::Io { .. })));
/// assert_eq!(std::fs::read(&path)?, b"first");
/// # Ok::<(), safe_text_file::Error>(())
/// ```
pub fn create_new(path: impl AsRef<Path>, bytes: &[u8]) -> Result<(), Error> {
    let path = path.as_ref();
    let full = long(path).map_err(io_at(path))?;
    let mut temp = temporary(&full, false).map_err(io_at(path))?;
    temp.write_all(bytes)
        .and_then(|()| sync(temp.as_file()))
        .map_err(io_at(path))?;
    if let Err(failed) = temp.persist_noclobber(&full) {
        use std::io::ErrorKind::{PermissionDenied, Unsupported};
        // Drives that cannot rename without overwriting, nor make the hard link that is tried
        // instead, say either. If it was something else, this fails too, and says so.
        if !cfg!(unix) || !matches!(failed.error.kind(), Unsupported | PermissionDenied) {
            return Err(io_at(path)(failed.error));
        }
        persist_claimed(failed.file, &full).map_err(io_at(path))?;
    }
    sync_folder(path);
    Ok(())
}

/// Gives a temporary file its name by first taking the name with an empty file, which every drive
/// refuses to do if there is something there.
fn persist_claimed(temp: tempfile::NamedTempFile, path: &Path) -> std::io::Result<()> {
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)?;
    temp.persist(path).map_err(|failed| {
        let _ = fs::remove_file(path);
        failed.error
    })?;
    Ok(())
}

/// Writes `bytes` to `path` through a temporary file, so that `path` always holds either the
/// old contents or the new. `check` runs last, and can still call the replacement off.
///
/// An existing file keeps its permissions and, where the system allows, its owner and group;
/// Windows ReplaceFileW preserves its ACL and attributes. On Linux and macOS its ACL is kept too.
/// If the group cannot be kept, the group and everyone else are left only the access both had. A
/// new file gets the same permissions as any other new file. The final check cannot exclude writes
/// by unrelated processes after it returns.
///
/// A symlink is itself replaced by a regular file, except that on Windows replacing a link to an
/// existing file fails and changes nothing. [`File::save`] writes to the file a link points to.
///
/// # Errors
///
/// [`Error::NotFile`] if `path` is a folder or other special file, [`Error::Io`] if the file may
/// not be written or the system fails, [`Error::Interrupted`] if Windows fails part way and the
/// old contents cannot be put back, and whatever `check` returns. Parent folders are not created.
///
/// # Examples
///
/// ```
/// # let folder = tempfile::tempdir()?;
/// # let path = folder.path().join("notes.txt");
/// safe_text_file::replace(&path, b"done", || Ok(()))?;
/// assert_eq!(std::fs::read(&path)?, b"done");
/// # Ok::<(), safe_text_file::Error>(())
/// ```
pub fn replace(
    path: impl AsRef<Path>,
    bytes: &[u8],
    check: impl FnOnce() -> Result<(), Error>,
) -> Result<(), Error> {
    write_through(path.as_ref(), bytes, check, false)
}

/// [`replace`] for a file that is nobody else's business, such as settings or an unsaved draft:
/// a new one can be read and written by its owner only. An existing file keeps its permissions.
///
/// # Errors
///
/// Those of [`replace`].
///
/// # Examples
///
/// ```
/// # let folder = tempfile::tempdir()?;
/// # let path = folder.path().join("notes.txt");
/// safe_text_file::replace_private(&path, b"{}")?;
/// # Ok::<(), safe_text_file::Error>(())
/// ```
pub fn replace_private(path: impl AsRef<Path>, bytes: &[u8]) -> Result<(), Error> {
    write_through(path.as_ref(), bytes, || Ok(()), true)
}

fn write_through(
    path: &Path,
    bytes: &[u8],
    check: impl FnOnce() -> Result<(), Error>,
    private: bool,
) -> Result<(), Error> {
    // Only "not found" means there is no file. After any other failure there may be one, whose
    // permissions would be lost.
    let full = long(path).map_err(io_at(path))?;
    let existing = match fs::metadata(&full) {
        Ok(metadata) => Some(metadata),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(io_at(path)(error)),
    };
    // Checked first, because opening anything else, such as a pipe, can wait forever.
    if existing
        .as_ref()
        .is_some_and(|metadata| !metadata.is_file())
    {
        return Err(Error::NotFile);
    }
    if existing
        .as_ref()
        .is_some_and(|metadata| read_only(&full, metadata))
    {
        return Err(io_at(path)(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "The target is read-only; use Save As",
        )));
    }
    // A replacement stays owner-only until it has taken on the target's permissions.
    let mut temp = temporary(&full, private || existing.is_some()).map_err(io_at(path))?;
    if let Some(metadata) = existing {
        keep_protection(temp.as_file(), &full, &metadata).map_err(io_at(path))?;
    } else if private {
        #[cfg(target_os = "macos")]
        macos_acl::clear(temp.as_file()).map_err(io_at(path))?;
    }
    let ready = temp
        .write_all(bytes)
        .and_then(|()| sync(temp.as_file()))
        .map_err(io_at(path))
        .and_then(|()| check());
    if let Err(error) = ready {
        allow_removal(temp.as_file());
        return Err(error);
    }
    persist(temp, path)?;
    sync_folder(path);
    Ok(())
}

fn folder_of(path: &Path) -> &Path {
    path.parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
}

/// A temporary file beside `path`, named after it so that one left by a crash can be traced.
fn temporary(path: &Path, private: bool) -> std::io::Result<tempfile::NamedTempFile> {
    // Only the start of a long name, to stay within the filesystem's limit.
    let name: String = path
        .file_name()
        .map(|name| name.to_string_lossy().chars().take(48).collect())
        .unwrap_or_default();
    let prefix = format!(".{name}.");
    let mut builder = tempfile::Builder::new();
    builder.prefix(&prefix);
    #[cfg(unix)]
    if !private {
        use std::os::unix::fs::PermissionsExt;
        // What an ordinary new file asks for; the umask still applies.
        builder.permissions(fs::Permissions::from_mode(0o666));
    }
    #[cfg(not(unix))]
    let _ = private;
    builder.tempfile_in(folder_of(path))
}

/// Gives the replacement the target's group, owner and permissions, while it is still empty.
#[cfg(unix)]
fn keep_protection(file: &fs::File, path: &Path, target: &fs::Metadata) -> std::io::Result<()> {
    use std::os::unix::fs::{MetadataExt, fchown};
    // Each is allowed only to some users, so a refusal leaves the file ours, as a copy would be.
    // They come before the permissions because changing them can clear permission bits.
    let _ = fchown(file, None, Some(target.gid()));
    let _ = fchown(file, Some(target.uid()), None);
    let group_kept = file.metadata()?.gid() == target.gid();
    #[cfg(target_os = "linux")]
    let acl = acl::read(path)?;
    #[cfg(not(target_os = "linux"))]
    let acl = None;
    protect(file, target.mode(), acl, group_kept)?;
    #[cfg(target_os = "macos")]
    macos_acl::copy(path, file)?;
    let _ = path;
    Ok(())
}

/// Lets a temporary file be deleted, which the access control list it took on may forbid.
fn allow_removal(file: &fs::File) {
    #[cfg(target_os = "macos")]
    let _ = macos_acl::clear(file);
    let _ = file;
}

#[cfg(not(unix))]
fn keep_protection(file: &fs::File, _: &Path, target: &fs::Metadata) -> std::io::Result<()> {
    file.set_permissions(target.permissions())
}

/// Sets the permissions of a replacement. Access meant for a group that was not kept must not
/// pass to ours, nor may members of the old group gain what is open to everyone but them.
#[cfg(unix)]
fn protect(
    file: &fs::File,
    mode: u32,
    acl: Option<Vec<u8>>,
    group_kept: bool,
) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    #[cfg(target_os = "linux")]
    {
        if let Some(mut acl) = acl {
            if !group_kept {
                acl::narrow(&mut acl)?;
            }
            // This sets the permission bits as well. With an ACL the group bits are its mask, so
            // setting them separately would open the file to the group for a moment.
            return acl::write(file, &acl);
        }
        // One inherited from the folder would add people the target did not let in.
        acl::remove(file)?;
    }
    #[cfg(not(target_os = "linux"))]
    let _: Option<Vec<u8>> = acl;
    let mode = if group_kept { mode } else { narrow_mode(mode) };
    file.set_permissions(fs::Permissions::from_mode(mode & 0o7777))
}

/// Leaves the group and everyone else only what both were allowed.
#[cfg(unix)]
fn narrow_mode(mode: u32) -> u32 {
    let shared = (mode >> 3) & mode & 0o7;
    (mode & 0o5700) | (shared << 3) | shared
}

/// POSIX access control lists, as Linux stores them: a version of 4 bytes, then entries of 8, each
/// a tag, the permissions and a user or group, all little-endian.
#[cfg(target_os = "linux")]
mod acl {
    use rustix::{fs::XattrFlags, io::Errno};
    use std::{fs, io, path::Path};

    const NAME: &str = "system.posix_acl_access";
    const GROUP: u16 = 0x04;
    const MASK: u16 = 0x10;
    const OTHER: u16 = 0x20;

    /// `None` if the file has no list beyond its permission bits, or the filesystem has none.
    pub fn read(path: &Path) -> io::Result<Option<Vec<u8>>> {
        // The most that Linux allows in one attribute.
        let mut bytes = vec![0; 64 * 1024];
        match rustix::fs::getxattr(path, NAME, &mut bytes[..]) {
            Ok(length) => {
                bytes.truncate(length);
                Ok(Some(bytes))
            }
            Err(Errno::NODATA | Errno::OPNOTSUPP) => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    pub fn write(file: &fs::File, acl: &[u8]) -> io::Result<()> {
        Ok(rustix::fs::fsetxattr(file, NAME, acl, XattrFlags::empty())?)
    }

    pub fn remove(file: &fs::File) -> io::Result<()> {
        match rustix::fs::fremovexattr(file, NAME) {
            Ok(()) | Err(Errno::NODATA | Errno::OPNOTSUPP) => Ok(()),
            Err(error) => Err(error.into()),
        }
    }

    /// Like [`narrow_mode`](super::narrow_mode). Users and groups listed by name keep their access.
    pub fn narrow(acl: &mut [u8]) -> io::Result<()> {
        let invalid = || io::Error::new(io::ErrorKind::InvalidData, "unknown ACL format");
        let entries = acl
            .split_at_mut_checked(4)
            .filter(|(version, entries)| {
                **version == 2u32.to_le_bytes() && entries.len().is_multiple_of(8)
            })
            .map(|(_, entries)| entries)
            .ok_or_else(invalid)?;
        let tag = |entry: &[u8; 8]| u16::from_le_bytes([entry[0], entry[1]]);
        let mut shared = 0o7;
        for entry in entries.as_chunks::<8>().0 {
            if matches!(tag(entry), GROUP | MASK | OTHER) {
                shared &= entry[2];
            }
        }
        for entry in entries.as_chunks_mut::<8>().0 {
            if matches!(tag(entry), GROUP | OTHER) {
                entry[2] = shared;
            }
        }
        Ok(())
    }
}

/// Access control lists on macOS. Unlike those of Linux they are apart from the permission bits,
/// and a new file takes on what its folder hands down whatever permissions it is created with.
#[cfg(target_os = "macos")]
mod macos_acl {
    use std::{
        ffi::{CString, c_char, c_int, c_void},
        fs, io,
        os::{fd::AsRawFd, unix::ffi::OsStrExt},
        path::Path,
    };

    // From <sys/acl.h>, in the system library that every program is linked to.
    unsafe extern "C" {
        fn acl_get_file(path: *const c_char, kind: c_int) -> *mut c_void;
        fn acl_get_fd_np(fd: c_int, kind: c_int) -> *mut c_void;
        fn acl_set_fd_np(fd: c_int, acl: *mut c_void, kind: c_int) -> c_int;
        fn acl_init(count: c_int) -> *mut c_void;
        fn acl_free(acl: *mut c_void) -> c_int;
    }
    /// The only kind that macOS has.
    const ACL_TYPE_EXTENDED: c_int = 0x100;
    const ENOENT: i32 = 2;
    const ENOTSUP: i32 = 45;
    const EOPNOTSUPP: i32 = 102;

    /// A list that the system allocated, never null.
    struct List(*mut c_void);

    impl Drop for List {
        fn drop(&mut self) {
            // SAFETY: the system allocated it, and nothing else frees it.
            unsafe { acl_free(self.0) };
        }
    }

    impl List {
        /// Takes what one of the functions above has just returned.
        fn new(acl: *mut c_void) -> io::Result<Self> {
            if acl.is_null() {
                Err(io::Error::last_os_error())
            } else {
                Ok(Self(acl))
            }
        }

        /// `None` if the file has no list, which is reported as "not found", or the filesystem
        /// has none.
        fn found(acl: *mut c_void) -> io::Result<Option<Self>> {
            match Self::new(acl) {
                Ok(list) => Ok(Some(list)),
                Err(error)
                    if matches!(error.raw_os_error(), Some(ENOENT | ENOTSUP | EOPNOTSUPP)) =>
                {
                    Ok(None)
                }
                Err(error) => Err(error),
            }
        }

        fn set(&self, file: &fs::File) -> io::Result<()> {
            // SAFETY: the file is open and the list is valid. Neither is kept.
            if unsafe { acl_set_fd_np(file.as_raw_fd(), self.0, ACL_TYPE_EXTENDED) } == 0 {
                Ok(())
            } else {
                Err(io::Error::last_os_error())
            }
        }
    }

    /// Gives `file` the list of the file at `path`, or none if that has none.
    pub fn copy(path: &Path, file: &fs::File) -> io::Result<()> {
        let name = CString::new(path.as_os_str().as_bytes())?;
        // SAFETY: the name is a live NUL-terminated string.
        match List::found(unsafe { acl_get_file(name.as_ptr(), ACL_TYPE_EXTENDED) })? {
            Some(list) => list.set(file),
            None => clear(file),
        }
    }

    pub fn clear(file: &fs::File) -> io::Result<()> {
        // SAFETY: the file is open.
        let list = List::found(unsafe { acl_get_fd_np(file.as_raw_fd(), ACL_TYPE_EXTENDED) })?;
        if list.is_none() {
            return Ok(());
        }
        // SAFETY: it only allocates. The list it returns has no entries.
        List::new(unsafe { acl_init(1) })?.set(file)
    }
}

/// Waits until the contents are on the drive.
fn sync(file: &fs::File) -> std::io::Result<()> {
    let result = file.sync_all();
    // On macOS that also has the drive empty its own cache, which SMB shares cannot be asked to.
    // What can be asked of them is the ordinary `fsync`.
    #[cfg(target_os = "macos")]
    if result
        .as_ref()
        .is_err_and(|error| error.kind() == std::io::ErrorKind::Unsupported)
    {
        use std::os::fd::AsRawFd;
        unsafe extern "C" {
            fn fsync(fd: std::ffi::c_int) -> std::ffi::c_int;
        }
        // SAFETY: the file is open.
        return match unsafe { fsync(file.as_raw_fd()) } {
            0 => Ok(()),
            _ => Err(std::io::Error::last_os_error()),
        };
    }
    result
}

/// Makes the rename itself durable; without this a power cut can bring the old file back.
// NOTE: the new contents are already in place, so a failure here is not reported as a failed
// save. Some filesystems cannot sync a folder at all.
#[cfg(unix)]
fn sync_folder(path: &Path) {
    let _ = fs::File::open(folder_of(path)).and_then(|folder| folder.sync_all());
}

#[cfg(not(unix))]
fn sync_folder(_: &Path) {}

#[cfg(windows)]
fn persist(temp: tempfile::NamedTempFile, path: &Path) -> Result<(), Error> {
    // `path` is what errors name; `full` is what the system is given.
    let full = long(path).map_err(io_at(path))?;
    if !full.try_exists().map_err(io_at(path))? {
        temp.persist(&full).map_err(|e| io_at(path)(e.error))?;
        return Ok(());
    }
    // ReplaceFile preserves the existing file's ACL and relevant attributes.
    // Close our temporary handle before replacement; retain only its cleanup guard.
    let temporary = temp.into_temp_path();
    // Without a backup, a failure part way can delete the old contents or leave them under a name
    // we are not told. The temporary name is random, so this one is not taken either.
    let mut backup = temporary.as_os_str().to_owned();
    backup.push("~");
    let backup = PathBuf::from(backup);
    let (target, source, saved) = (wide(&full), wide(&temporary), wide(&backup));
    // SAFETY: the three names are live NUL-terminated UTF-16 arrays. The reserved arguments are
    // null as required by ReplaceFileW.
    let success = unsafe {
        windows_sys::Win32::Storage::FileSystem::ReplaceFileW(
            target.as_ptr(),
            source.as_ptr(),
            saved.as_ptr(),
            0,
            std::ptr::null(),
            std::ptr::null(),
        )
    };
    if success == 0 {
        let error = std::io::Error::last_os_error();
        return Err(recover(error, path, temporary, backup));
    }
    // The save is done. A backup that another program holds open is left behind.
    let _ = fs::remove_file(&backup);
    Ok(())
}

#[cfg(windows)]
fn wide(path: &Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    path.as_os_str().encode_wide().chain(Some(0)).collect()
}

/// Puts the old contents back after ReplaceFileW failed, whichever step it had reached. If that
/// is not possible, keeps every copy there is.
#[cfg(windows)]
fn recover(
    source: std::io::Error,
    path: &Path,
    mut temporary: tempfile::TempPath,
    backup: PathBuf,
) -> Error {
    use windows_sys::Win32::{
        Foundation::{ERROR_UNABLE_TO_MOVE_REPLACEMENT, ERROR_UNABLE_TO_MOVE_REPLACEMENT_2},
        Storage::FileSystem::MoveFileExW,
    };
    let missing = |path: &Path| {
        fs::symlink_metadata(path).is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
    };
    let original = if missing(&backup) {
        let part_way = source.raw_os_error().is_some_and(|code| {
            [
                ERROR_UNABLE_TO_MOVE_REPLACEMENT,
                ERROR_UNABLE_TO_MOVE_REPLACEMENT_2,
            ]
            .contains(&(code as u32))
        });
        if !part_way || !missing(path) {
            return io_at(path)(source);
        }
        None
    } else {
        let full = long(path).unwrap_or_else(|_| path.to_owned());
        let (from, to) = (wide(&backup), wide(&full));
        // SAFETY: both names are live NUL-terminated UTF-16 arrays. Without flags, a file that
        // has appeared at `path` is not overwritten.
        if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), 0) } != 0 {
            return io_at(path)(source);
        }
        Some(backup)
    };
    temporary.disable_cleanup(true);
    Error::Interrupted {
        path: path.to_owned(),
        original,
        new: temporary.to_path_buf(),
        source,
    }
}

#[cfg(not(windows))]
fn persist(temp: tempfile::NamedTempFile, path: &Path) -> Result<(), Error> {
    temp.persist(path).map_err(|e| {
        allow_removal(e.file.as_file());
        io_at(path)(e.error)
    })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn recreation_never_overwrites_a_file_that_reappears() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("deleted.md");
        fs::write(&path, "original").unwrap();
        let mut file = File::open(&path).unwrap();
        let draft = Text::decode(b"draft\r\n").unwrap();
        fs::remove_file(&path).unwrap();
        assert!(matches!(
            file.save(draft.clone(), Overwrite::Never),
            Err(Error::Missing)
        ));
        fs::write(&path, "reappeared").unwrap();
        assert!(matches!(file.recreate(draft.clone()), Err(Error::Changed)));
        assert_eq!(fs::read_to_string(&path).unwrap(), "reappeared");
        assert_eq!(file.text.text, "original");
        fs::remove_file(&path).unwrap();
        file.recreate(draft.clone()).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"draft\r\n");
        assert_eq!(file.text, draft);
        assert!(!file.changed().unwrap());
        assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 1);
    }
    #[test]
    fn byte_roundtrip() {
        for bytes in [
            b"".as_slice(),
            b"a\r\nb\rc\nd",
            b"\xef\xbb\xbf# Hello\r\n",
            "---\nname: café\n---".as_bytes(),
        ] {
            assert_eq!(Text::decode(bytes).unwrap().encode().unwrap(), bytes);
        }
        assert!(Text::decode(&[0xff]).is_err());
        assert!(Text::decode(b"binary\0file").is_err());
    }
    #[test]
    fn conflicts_and_missing_files_preserve_data() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.md");
        fs::write(&path, b"original").unwrap();
        let mut file = File::open(&path).unwrap();
        fs::write(&path, b"external").unwrap();
        assert!(matches!(
            file.save(Text::decode(b"mine").unwrap(), Overwrite::Never),
            Err(Error::Changed)
        ));
        assert_eq!(fs::read(&path).unwrap(), b"external");
        file.save(Text::decode(b"mine").unwrap(), Overwrite::Always)
            .unwrap();
        fs::remove_file(&path).unwrap();
        assert!(matches!(
            file.save(Text::decode(b"new").unwrap(), Overwrite::Never),
            Err(Error::Missing)
        ));
    }
    #[test]
    fn overwrite_only_replaces_the_reviewed_external_revision() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.md");
        fs::write(&path, b"original").unwrap();
        let mut file = File::open(&path).unwrap();
        fs::write(&path, b"first external edit").unwrap();
        let reviewed = file.external_revision().unwrap().unwrap();
        fs::write(&path, b"second external edit").unwrap();
        let draft = Text::decode(b"my draft").unwrap();
        assert!(matches!(
            file.save(draft.clone(), Overwrite::Revision(&reviewed)),
            Err(Error::Changed)
        ));
        assert_eq!(fs::read(&path).unwrap(), b"second external edit");
        let latest = file.external_revision().unwrap().unwrap();
        file.save(draft, Overwrite::Revision(&latest)).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"my draft");
    }

    #[test]
    fn failed_final_check_and_invalid_metadata_do_not_replace_target() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.md");
        fs::write(&path, b"old").unwrap();
        assert!(replace(&path, b"new", || Err(Error::Changed)).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"old");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
        assert!(
            Text {
                text: "a\nb".into(),
                endings: vec![],
                bom: false
            }
            .encode()
            .is_err()
        );
    }

    #[test]
    fn replacement_with_identical_bytes_is_detected() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("replaced.md");
        fs::write(&path, b"same content").unwrap();
        let original = File::open(&path).unwrap();
        replace(&path, b"same content", || Ok(())).unwrap();
        assert!(original.changed().unwrap());
    }

    #[cfg(windows)]
    #[test]
    fn locked_and_readonly_targets_remain_intact() {
        use std::os::windows::fs::OpenOptionsExt;
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("locked.md");
        fs::write(&path, b"original").unwrap();
        let handle = fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&path)
            .unwrap();
        assert!(replace(&path, b"replacement", || Ok(())).is_err());
        assert!(replace_private(&path, b"replacement").is_err());
        drop(handle);
        assert_eq!(fs::read(&path).unwrap(), b"original");
        let original_permissions = fs::metadata(&path).unwrap().permissions();
        let mut permissions = original_permissions.clone();
        permissions.set_readonly(true);
        fs::set_permissions(&path, permissions.clone()).unwrap();
        assert!(replace(&path, b"replacement", || Ok(())).is_err());
        assert!(replace_private(&path, b"replacement").is_err());
        fs::set_permissions(&path, original_permissions).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"original");
        assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 1);
    }

    #[test]
    fn temporary_files_are_named_after_their_target() {
        let directory = tempfile::tempdir().unwrap();
        // Long names, though short enough for a Windows path and a Linux file name. Characters
        // of several bytes must not be cut in half.
        for name in [
            "notes.md".to_owned(),
            format!("{}.md", "n".repeat(150)),
            "Дмитрий.md".to_owned(),
            format!("{}.md", "ü".repeat(120)),
            format!("{}.md", "😀".repeat(50)),
        ] {
            let path = directory.path().join(&name);
            let start = format!(".{}.", name.chars().take(48).collect::<String>());
            let mut seen = false;
            replace(&path, b"new", || {
                seen = fs::read_dir(directory.path())?
                    .flatten()
                    .any(|entry| entry.file_name().to_string_lossy().starts_with(&start));
                Ok(())
            })
            .unwrap();
            assert!(seen, "{name}");
            assert_eq!(fs::read(&path).unwrap(), b"new");
        }
    }

    #[cfg(unix)]
    fn mode(path: &Path) -> u32 {
        use std::os::unix::fs::PermissionsExt;
        fs::metadata(path).unwrap().permissions().mode() & 0o7777
    }

    #[cfg(unix)]
    #[test]
    fn new_files_get_ordinary_permissions_and_existing_ones_keep_theirs() {
        use std::os::unix::fs::PermissionsExt;
        let directory = tempfile::tempdir().unwrap();
        let ordinary = directory.path().join("ordinary.md");
        fs::write(&ordinary, b"x").unwrap();

        let new = directory.path().join("new.md");
        replace(&new, b"x", || Ok(())).unwrap();
        assert_eq!(mode(&new), mode(&ordinary));

        let created = directory.path().join("created.md");
        create_new(&created, b"x").unwrap();
        assert_eq!(mode(&created), mode(&ordinary));

        let mut file = File::open(&new).unwrap();
        fs::remove_file(&new).unwrap();
        file.recreate(Text::decode(b"again").unwrap()).unwrap();
        assert_eq!(mode(&new), mode(&ordinary));

        let private = directory.path().join("private.json");
        replace_private(&private, b"x").unwrap();
        assert_eq!(mode(&private), 0o600);

        for kept in [0o640, 0o664, 0o600] {
            fs::set_permissions(&new, fs::Permissions::from_mode(kept)).unwrap();
            replace(&new, b"y", || Ok(())).unwrap();
            assert_eq!(mode(&new), kept);
            replace_private(&new, b"z").unwrap();
            assert_eq!(mode(&new), kept);
        }
    }

    /// Only root can give a file away, so this checks nothing for anyone else.
    #[cfg(unix)]
    #[test]
    fn replacement_keeps_the_owner_and_group() {
        use std::os::unix::fs::{MetadataExt, chown};
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("theirs.md");
        fs::write(&path, b"x").unwrap();
        if fs::metadata(&path).unwrap().uid() != 0 {
            return;
        }
        chown(&path, Some(1234), Some(2345)).unwrap();
        replace(&path, b"y", || Ok(())).unwrap();
        let metadata = fs::metadata(&path).unwrap();
        assert_eq!((metadata.uid(), metadata.gid()), (1234, 2345));
    }

    #[test]
    fn edited_text_keeps_the_line_endings_of_the_file() {
        let edited = |from: &str, to: &str| {
            let mut text = Text::decode(from.as_bytes()).unwrap();
            text.set_text(to);
            String::from_utf8(text.encode().unwrap()).unwrap()
        };
        for (from, to, expected) in [
            // Nothing changed, in a file with every kind of ending.
            ("a\r\nb\rc\nd", "a\nb\nc\nd", "a\r\nb\rc\nd"),
            // A line changed, added at the start, in the middle and at the end.
            ("a\r\nb\nc\r\n", "a\nB\nc\n", "a\r\nB\nc\r\n"),
            ("a\r\nb\n", "x\na\nb\n", "x\r\na\r\nb\n"),
            ("a\nb\r\nc\r\n", "a\nx\nb\nc\n", "a\nx\r\nb\r\nc\r\n"),
            ("a\r\nb", "a\nb\nc", "a\r\nb\r\nc"),
            // A line removed.
            ("a\r\nb\nc\r\nd", "a\nc\nd", "a\r\nc\r\nd"),
            // From and to nothing.
            ("", "a\nb", "a\nb"),
            ("a\r\nb\r\n", "", ""),
            // Endings in the new text are only line breaks.
            ("a\nb\n", "a\r\nb\rc", "a\nb\nc"),
            ("\u{feff}a\r\n", "b\n", "\u{feff}b\r\n"),
        ] {
            assert_eq!(edited(from, to), expected, "{from:?} to {to:?}");
        }
    }

    #[test]
    fn set_text_handles_repeated_lines_and_empty_text() {
        let mut text = Text::decode(b"same\r\nsame\nlast").unwrap();
        text.set_text("same\nsame\nnew\nlast");
        assert_eq!(text.encode().unwrap(), b"same\r\nsame\nnew\r\nlast");

        text.set_text("");
        assert_eq!(text.encode().unwrap(), b"");

        text.set_text("\n");
        assert_eq!(text.encode().unwrap(), b"\n");
    }

    #[test]
    fn the_usual_ending_is_the_most_frequent_then_the_first() {
        for (from, usual) in [
            ("", LineEnding::Lf),
            ("a\nb\r\nc\r\n", LineEnding::CrLf),
            ("a\rb\nc\r\n", LineEnding::Cr),
            ("a\nb\r\nc\r\nd\n", LineEnding::Lf),
        ] {
            let text = Text::decode(from.as_bytes()).unwrap();
            assert_eq!(text.usual_ending(), usual, "{from:?}");
        }
    }

    /// Work that grows with the square of the lines would take many minutes here.
    #[test]
    fn editing_a_file_of_many_lines_is_quick() {
        let mut text = Text::decode("a\r\n".repeat(1_000_000).as_bytes()).unwrap();
        let edited = format!("{}b\n", text.text);
        let start = std::time::Instant::now();
        text.set_text(&edited);
        assert!(start.elapsed().as_secs() < 30, "{:?}", start.elapsed());
        assert_eq!(text.endings.len(), 1_000_001);
        assert_eq!(text.endings.last(), Some(&LineEnding::CrLf));
    }

    /// A folder as ReplaceFileW may leave it: the target, the new contents and the backup.
    #[cfg(windows)]
    fn part_way(
        target: Option<&str>,
        saved: Option<&str>,
    ) -> (tempfile::TempDir, PathBuf, tempfile::TempPath, PathBuf) {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("a.md");
        let backup = directory.path().join("backup~");
        let mut temp = temporary(&path, true).unwrap();
        temp.write_all(b"new").unwrap();
        if let Some(contents) = target {
            fs::write(&path, contents).unwrap();
        }
        if let Some(contents) = saved {
            fs::write(&backup, contents).unwrap();
        }
        (directory, path, temp.into_temp_path(), backup)
    }

    #[cfg(windows)]
    #[test]
    fn a_replacement_that_fails_part_way_puts_the_old_contents_back() {
        // Not started (1175, 1176 and a sharing violation), and stopped after the target moved.
        for (code, target, saved) in [
            (32, Some("old"), None),
            (1175, Some("old"), None),
            (1176, Some("old"), None),
            (1177, None, Some("old")),
        ] {
            let (directory, path, temp, backup) = part_way(target, saved);
            let error = recover(std::io::Error::from_raw_os_error(code), &path, temp, backup);
            assert!(
                matches!(&error, Error::Io { source, .. } if source.raw_os_error() == Some(code)),
                "{error:?}"
            );
            assert_eq!(fs::read(&path).unwrap(), b"old");
            assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 1);
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_replacement_that_cannot_be_undone_keeps_every_copy() {
        // Another program took the name before the old contents could be put back.
        let (_directory, path, temp, backup) = part_way(Some("theirs"), Some("old"));
        let error = recover(
            std::io::Error::from_raw_os_error(1177),
            &path,
            temp,
            backup.clone(),
        );
        let Error::Interrupted { original, new, .. } = &error else {
            panic!("{error:?}");
        };
        assert_eq!(original.as_ref(), Some(&backup));
        assert_eq!(fs::read(&path).unwrap(), b"theirs");
        assert_eq!(fs::read(&backup).unwrap(), b"old");
        assert_eq!(fs::read(new).unwrap(), b"new");
        for kept in [&path, &backup, new] {
            assert!(error.to_string().contains(&kept.display().to_string()));
        }

        // The old contents are gone, so the new ones are all there is (both 1176 and 1177).
        for code in [1176, 1177] {
            let (_directory, path, temp, backup) = part_way(None, None);
            let error = recover(std::io::Error::from_raw_os_error(code), &path, temp, backup);
            let Error::Interrupted { original, new, .. } = &error else {
                panic!("{error:?}");
            };
            assert_eq!(*original, None, "{code}");
            assert_eq!(fs::read(new).unwrap(), b"new", "{code}");
            assert!(!error.to_string().contains("old contents"), "{error}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_backup_is_restored_even_for_another_error_code() {
        let (directory, path, temp, backup) = part_way(None, Some("old"));
        let error = recover(std::io::Error::from_raw_os_error(32), &path, temp, backup);
        assert!(
            matches!(&error, Error::Io { source, .. } if source.raw_os_error() == Some(32)),
            "{error:?}"
        );
        assert_eq!(fs::read(&path).unwrap(), b"old");
        assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 1);
    }

    #[cfg(windows)]
    #[test]
    fn the_old_contents_are_put_back_at_a_long_path() {
        let directory = tempfile::tempdir().unwrap();
        let mut folder = directory.path().to_owned();
        folder.extend(["d".repeat(100), "d".repeat(100), "d".repeat(100)]);
        fs::create_dir_all(&folder).unwrap();
        let path = folder.join("a.md");
        let full = long(&path).unwrap();
        let temp = temporary(&full, true).unwrap().into_temp_path();
        let backup = full.with_file_name("backup~");
        fs::write(&backup, b"old").unwrap();

        let error = recover(std::io::Error::from_raw_os_error(1177), &path, temp, backup);
        assert!(matches!(error, Error::Io { .. }), "{error:?}");
        assert_eq!(fs::read(&path).unwrap(), b"old");
        assert_eq!(fs::read_dir(&folder).unwrap().count(), 1);
    }

    /// Someone else deleted the file, so there is nothing to rescue.
    #[cfg(windows)]
    #[test]
    fn a_target_that_vanished_leaves_no_temporary_file() {
        let (directory, path, temp, backup) = part_way(None, None);
        let error = recover(std::io::Error::from_raw_os_error(2), &path, temp, backup);
        assert!(matches!(error, Error::Io { .. }), "{error:?}");
        assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 0);
    }

    #[test]
    fn replacing_leaves_no_other_file() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("a.md");
        for contents in [b"one", b"two"] {
            replace(&path, contents, || Ok(())).unwrap();
            assert_eq!(fs::read(&path).unwrap(), contents);
            assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 1);
        }
    }

    #[cfg(unix)]
    #[test]
    fn access_for_a_group_that_is_not_kept_is_not_given_to_another() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("a.md");
        let file = fs::File::create(&path).unwrap();
        for (from, narrowed) in [
            (0o640, 0o600),
            (0o664, 0o644),
            (0o644, 0o644),
            // The old group was shut out, and would now count as everyone else.
            (0o604, 0o600),
            (0o755, 0o755),
        ] {
            protect(&file, from, None, true).unwrap();
            assert_eq!(mode(&path), from);
            protect(&file, from, None, false).unwrap();
            assert_eq!(mode(&path), narrowed, "{from:o}");
        }
    }

    /// The owner and daemon may read and write; `group` and `other` are as given.
    #[cfg(target_os = "linux")]
    fn acl_with(group: u16, other: u16) -> Vec<u8> {
        let mut bytes = 2u32.to_le_bytes().to_vec();
        for (tag, permissions, id) in [
            (0x01u16, 6u16, u32::MAX),
            (0x02, 6, 1),
            (0x04, group, u32::MAX),
            (0x10, 6, u32::MAX),
            (0x20, other, u32::MAX),
        ] {
            bytes.extend(tag.to_le_bytes());
            bytes.extend(permissions.to_le_bytes());
            bytes.extend(id.to_le_bytes());
        }
        bytes
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn replacement_keeps_an_access_control_list() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("a.md");
        let file = fs::File::create(&path).unwrap();
        let list = acl_with(0, 0);
        if acl::write(&file, &list).is_err() {
            return; // Not every filesystem has them.
        }
        replace(&path, b"new", || Ok(())).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"new");
        assert_eq!(acl::read(&path).unwrap(), Some(list));

        let file = fs::File::open(&path).unwrap();
        protect(&file, 0o664, Some(acl_with(6, 4)), false).unwrap();
        assert_eq!(acl::read(&path).unwrap(), Some(acl_with(4, 4)));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn replacement_does_not_take_on_the_folders_access_control_list() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("a.md");
        fs::write(&path, b"old").unwrap();
        let folder = fs::File::open(directory.path()).unwrap();
        let default = "system.posix_acl_default";
        let flags = rustix::fs::XattrFlags::empty();
        if rustix::fs::fsetxattr(&folder, default, &acl_with(6, 0), flags).is_err() {
            return; // Not every filesystem has them.
        }
        let before = mode(&path);
        replace(&path, b"new", || Ok(())).unwrap();
        assert_eq!(acl::read(&path).unwrap(), None);
        assert_eq!(mode(&path), before);
    }

    #[cfg(unix)]
    #[test]
    fn narrow_mode_clears_setgid_and_keeps_setuid_and_sticky() {
        for (from, narrowed) in [
            (0o2755, 0o0755),
            (0o4750, 0o4700),
            (0o1750, 0o1700),
            (0o6740, 0o4700),
        ] {
            assert_eq!(narrow_mode(from), narrowed, "{from:o}");
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn an_access_control_list_of_another_format_is_refused() {
        for mut bytes in [vec![], vec![3, 0, 0, 0], vec![2, 0, 0, 0, 1]] {
            assert!(acl::narrow(&mut bytes).is_err());
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn narrowing_an_acl_caps_group_and_other_by_the_mask() {
        let mut bytes = 2u32.to_le_bytes().to_vec();
        for (tag, permissions, id) in [
            (0x01u16, 6u16, u32::MAX), // owner
            (0x02, 6, 1),              // named user
            (0x04, 6, u32::MAX),       // group
            (0x10, 4, u32::MAX),       // mask (tighter than group and other)
            (0x20, 6, u32::MAX),       // other
        ] {
            bytes.extend(tag.to_le_bytes());
            bytes.extend(permissions.to_le_bytes());
            bytes.extend(id.to_le_bytes());
        }
        acl::narrow(&mut bytes).unwrap();
        let perm = |entry_index: usize| bytes[4 + entry_index * 8 + 2];
        assert_eq!(perm(0), 6); // owner unchanged
        assert_eq!(perm(1), 6); // named user unchanged
        assert_eq!(perm(2), 4); // group capped by mask
        assert_eq!(perm(3), 4); // mask unchanged
        assert_eq!(perm(4), 4); // other capped by mask
    }

    #[test]
    fn encoding_rejects_inconsistent_public_text_fields() {
        let invalid = Text {
            text: "one\ntwo".into(),
            endings: vec![],
            bom: false,
        };
        assert!(matches!(invalid.encode(), Err(Error::Newlines)));

        let mut repaired = invalid;
        repaired.set_text("one\ntwo");
        assert_eq!(repaired.encode().unwrap(), b"one\ntwo");
    }

    /// The owner may not write, though the group may: the file is not read-only as a whole.
    #[cfg(unix)]
    #[test]
    fn a_file_this_user_may_not_write_is_not_replaced() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("protected.md");
        fs::write(&path, b"original").unwrap();
        if fs::metadata(&path).unwrap().uid() == 0 {
            return; // Root may write anything.
        }
        fs::set_permissions(&path, fs::Permissions::from_mode(0o464)).unwrap();
        let mut file = File::open(&path).unwrap();
        assert!(file.readonly);
        for result in [
            replace(&path, b"mine", || Ok(())),
            replace_private(&path, b"mine"),
            file.save(Text::decode(b"mine").unwrap(), Overwrite::Always),
        ] {
            assert!(matches!(
                result,
                Err(Error::Io { source, .. })
                    if source.kind() == std::io::ErrorKind::PermissionDenied
            ));
        }
        assert_eq!(fs::read(&path).unwrap(), b"original");
        assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 1);
    }

    #[test]
    fn text_with_nul_is_refused_when_written() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("a.md");
        fs::write(&path, b"one\r\n").unwrap();
        let mut file = File::open(&path).unwrap();
        let mut text = file.text().clone();
        text.set_text("one\0\n");
        assert!(matches!(text.encode(), Err(Error::Nul)));
        assert!(matches!(
            file.save(text.clone(), Overwrite::Always),
            Err(Error::Nul)
        ));
        assert_eq!(fs::read(&path).unwrap(), b"one\r\n");
        fs::remove_file(&path).unwrap();
        assert!(matches!(file.recreate(text), Err(Error::Nul)));
        assert!(!path.exists());
    }

    /// The file itself may be written, but not the temporary one beside it.
    #[cfg(unix)]
    #[test]
    fn saving_needs_permission_to_write_to_the_folder() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("a.md");
        fs::write(&path, b"original").unwrap();
        if fs::metadata(&path).unwrap().uid() == 0 {
            return; // Root may write anywhere.
        }
        let allow = |mode| fs::set_permissions(directory.path(), fs::Permissions::from_mode(mode));
        allow(0o500).unwrap();
        let mut file = File::open(&path).unwrap();
        assert!(!file.is_readonly());
        let result = file.save(Text::decode(b"mine").unwrap(), Overwrite::Never);
        allow(0o700).unwrap();
        assert!(matches!(
            result,
            Err(Error::Io { source, .. })
                if source.kind() == std::io::ErrorKind::PermissionDenied
        ));
        assert_eq!(fs::read(&path).unwrap(), b"original");
    }

    #[cfg(windows)]
    #[test]
    fn an_opened_file_with_a_long_path_can_be_saved_and_recreated() {
        let directory = tempfile::tempdir().unwrap();
        let mut folder = directory.path().to_owned();
        folder.extend(["d".repeat(100), "d".repeat(100), "d".repeat(100)]);
        fs::create_dir_all(&folder).unwrap();
        let path = folder.join("a.md");
        fs::write(&path, b"one").unwrap();
        let mut file = File::open(&path).unwrap();
        file.save(Text::decode(b"two").unwrap(), Overwrite::Never)
            .unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"two");
        fs::remove_file(&path).unwrap();
        file.recreate(Text::decode(b"three").unwrap()).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"three");
    }

    #[cfg(windows)]
    #[test]
    fn paths_of_any_length_are_written() {
        let directory = tempfile::tempdir().unwrap();
        let base = directory.path().as_os_str().len();
        // Around the old limits of 248 and 260, where the temporary name crosses them first, and
        // well past them.
        for length in (230..=270).chain([400, 1000]) {
            let mut folder = directory.path().join(length.to_string());
            // What is left after the folder so far, a separator, and `\a.md`.
            let mut left = length - base - 4 - 5;
            while left > 101 {
                folder.push("d".repeat(100));
                left -= 101;
            }
            folder.push("d".repeat(left - 1));
            fs::create_dir_all(&folder).unwrap();
            let path = folder.join("a.md");

            create_new(&path, b"one").unwrap();
            replace(&path, b"two", || Ok(())).unwrap();
            assert_eq!(fs::read(&path).unwrap(), b"two", "{length}");
            fs::remove_file(&path).unwrap();
            replace_private(&path, b"three").unwrap();
            assert_eq!(fs::read(&path).unwrap(), b"three", "{length}");
            assert_eq!(fs::read_dir(&folder).unwrap().count(), 1, "{length}");

            // Errors name the path as it was given.
            let error = create_new(&path, b"x").unwrap_err();
            assert!(
                matches!(&error, Error::Io { path: Some(named), .. } if *named == path),
                "{error:?}"
            );
        }
    }

    #[cfg(windows)]
    #[test]
    fn paths_are_put_in_the_long_form() {
        let here = std::env::current_dir().unwrap();
        for (given, expected) in [
            (r"C:\a\b.md", r"\\?\C:\a\b.md".to_owned()),
            (r"c:\a\b.md", r"\\?\c:\a\b.md".to_owned()),
            (r"C:/a/./c/../b.md", r"\\?\C:\a\b.md".to_owned()),
            (
                r"\\server\share\b.md",
                r"\\?\UNC\server\share\b.md".to_owned(),
            ),
            (
                r"\\?\UNC\server\share\b.md",
                r"\\?\UNC\server\share\b.md".to_owned(),
            ),
            (r"\\?\C:\a\b.md", r"\\?\C:\a\b.md".to_owned()),
            ("NUL", r"\\.\NUL".to_owned()),
            ("b.md", format!(r"\\?\{}", here.join("b.md").display())),
        ] {
            assert_eq!(
                long(Path::new(given)).unwrap(),
                Path::new(&expected),
                "{given}"
            );
        }
    }

    #[cfg(windows)]
    #[test]
    fn opening_follows_a_symlink_and_replacing_one_is_refused() {
        let directory = tempfile::tempdir().unwrap();
        let target = directory.path().join("target.md");
        let link = directory.path().join("link.md");
        fs::write(&target, b"original").unwrap();
        if std::os::windows::fs::symlink_file(&target, &link).is_err() {
            return; // It needs a privilege that tests may not have.
        }
        let mut file = File::open(&link).unwrap();
        file.save(Text::decode(b"saved").unwrap(), Overwrite::Never)
            .unwrap();
        assert!(matches!(
            replace(&link, b"replaced", || Ok(())),
            Err(Error::Io { .. })
        ));
        assert!(fs::symlink_metadata(&link).unwrap().is_symlink());
        assert_eq!(fs::read(&target).unwrap(), b"saved");
        assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 2);
    }

    #[test]
    fn a_folder_is_not_replaced() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("folder");
        fs::create_dir(&path).unwrap();
        assert!(matches!(
            replace(&path, b"x", || Ok(())),
            Err(Error::NotFile)
        ));
        assert!(path.is_dir());
    }

    #[test]
    fn overwriting_writes_a_deleted_file_again() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("a.md");
        fs::write(&path, b"original").unwrap();
        let mut file = File::open(&path).unwrap();
        fs::remove_file(&path).unwrap();
        file.save(Text::decode(b"mine").unwrap(), Overwrite::Always)
            .unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"mine");
        assert!(!file.changed().unwrap());
    }

    #[test]
    fn a_reviewed_revision_does_not_bring_back_a_deleted_file() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("a.md");
        fs::write(&path, b"original").unwrap();
        let mut file = File::open(&path).unwrap();
        fs::write(&path, b"external").unwrap();
        let reviewed = file.external_revision().unwrap().unwrap();
        fs::remove_file(&path).unwrap();
        assert!(matches!(
            file.save(
                Text::decode(b"mine").unwrap(),
                Overwrite::Revision(&reviewed)
            ),
            Err(Error::Missing)
        ));
        assert!(!path.exists());
    }

    #[test]
    fn files_over_the_size_limit_are_refused() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("big.md");
        let mut bytes = vec![b'a'; DEFAULT_MAX_BYTES as usize];
        fs::write(&path, &bytes).unwrap();
        assert!(File::open(&path).is_ok());

        bytes.push(b'a');
        fs::write(&path, &bytes).unwrap();
        let refused = File::open(&path).unwrap_err();
        assert!(matches!(refused, Error::TooLarge(DEFAULT_MAX_BYTES)));
        assert_eq!(
            refused.to_string(),
            "Files larger than 16 MiB are not supported"
        );
        // A higher limit accepts it, and there can be none to speak of.
        for limit in [DEFAULT_MAX_BYTES + 1, u64::MAX] {
            assert!(File::options().max_bytes(limit).open(&path).is_ok());
        }
    }

    #[test]
    fn the_limit_of_an_opened_file_holds_for_as_long_as_it_is_open() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("small.md");
        fs::write(&path, b"12345").unwrap();
        let mut file = File::options().max_bytes(5).open(&path).unwrap();
        let long = Text::decode(b"123456").unwrap();

        for overwrite in [Overwrite::Never, Overwrite::Always] {
            assert!(matches!(
                file.save(long.clone(), overwrite),
                Err(Error::TooLarge(5))
            ));
        }
        assert_eq!(fs::read(&path).unwrap(), b"12345");

        fs::write(&path, b"grown elsewhere").unwrap();
        assert!(matches!(file.changed(), Err(Error::TooLarge(5))));

        fs::remove_file(&path).unwrap();
        assert!(matches!(file.recreate(long), Err(Error::TooLarge(5))));
        assert!(!path.exists());
        assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 0);
    }

    #[cfg(feature = "serde")]
    #[test]
    fn line_endings_are_serialized_as_their_characters() {
        let text = Text::decode(b"a\r\nb\rc\n").unwrap();
        let json = r#"{"text":"a\nb\nc\n","endings":["\r\n","\r","\n"],"bom":false}"#;
        assert_eq!(serde_json::to_string(&text).unwrap(), json);
        assert_eq!(serde_json::from_str::<Text>(json).unwrap(), text);

        let empty_bom = Text::decode(b"\xef\xbb\xbf").unwrap();
        let bom_json = r#"{"text":"","endings":[],"bom":true}"#;
        assert_eq!(serde_json::to_string(&empty_bom).unwrap(), bom_json);
        assert_eq!(serde_json::from_str::<Text>(bom_json).unwrap(), empty_bom);

        for (ending, encoded) in [
            (LineEnding::Lf, r#""\n""#),
            (LineEnding::CrLf, r#""\r\n""#),
            (LineEnding::Cr, r#""\r""#),
        ] {
            assert_eq!(serde_json::to_string(&ending).unwrap(), encoded);
            assert_eq!(serde_json::from_str::<LineEnding>(encoded).unwrap(), ending);
        }
        for invalid in [r#""x""#, r#""\n\r""#, r#""""#] {
            assert!(
                serde_json::from_str::<LineEnding>(invalid).is_err(),
                "{invalid}"
            );
        }
        assert!(serde_json::from_str::<Text>(r#"{"text":"","endings":[]}"#).is_err());
    }

    /// Making a symlink on Windows needs a privilege that tests may not have.
    #[cfg(unix)]
    #[test]
    fn opening_follows_a_symlink_and_replacing_one_does_not() {
        use std::os::unix::fs::symlink;
        let directory = tempfile::tempdir().unwrap();
        let target = directory.path().join("target.md");
        let link = directory.path().join("link.md");
        fs::write(&target, b"original").unwrap();
        symlink(&target, &link).unwrap();

        let mut file = File::open(&link).unwrap();
        assert_eq!(file.path(), fs::canonicalize(&target).unwrap());
        file.save(Text::decode(b"saved").unwrap(), Overwrite::Never)
            .unwrap();
        assert!(fs::symlink_metadata(&link).unwrap().is_symlink());
        assert_eq!(fs::read(&target).unwrap(), b"saved");

        replace(&link, b"replaced", || Ok(())).unwrap();
        assert!(!fs::symlink_metadata(&link).unwrap().is_symlink());
        assert_eq!(fs::read(&link).unwrap(), b"replaced");
        assert_eq!(fs::read(&target).unwrap(), b"saved");
    }

    #[cfg(unix)]
    #[test]
    fn opening_a_dangling_symlink_reports_not_found() {
        use std::os::unix::fs::symlink;
        let directory = tempfile::tempdir().unwrap();
        let link = directory.path().join("dangling.md");
        symlink(directory.path().join("nowhere.md"), &link).unwrap();
        let error = File::open(&link).unwrap_err();
        assert!(matches!(
            error,
            Error::Io { source, .. } if source.kind() == std::io::ErrorKind::NotFound
        ));
    }

    #[test]
    fn creating_a_file_leaves_whatever_is_there() {
        let directory = tempfile::tempdir().unwrap();
        let file = directory.path().join("a.md");
        let folder = directory.path().join("folder");
        fs::create_dir(&folder).unwrap();
        create_new(&file, b"first").unwrap();

        for taken in [&file, &folder] {
            let error = create_new(taken, b"second").unwrap_err();
            assert!(
                matches!(
                    &error,
                    Error::Io { path: Some(named), source }
                        if named == taken && source.kind() == std::io::ErrorKind::AlreadyExists
                ),
                "{error:?}"
            );
        }
        assert_eq!(fs::read(&file).unwrap(), b"first");
        assert!(folder.is_dir());
        assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 2);
    }

    /// The way that is left on drives that cannot rename without overwriting.
    #[test]
    fn a_name_is_claimed_only_if_nothing_has_it() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("a.md");
        let written = |contents: &[u8]| {
            let mut temp = temporary(&path, false).unwrap();
            temp.write_all(contents).unwrap();
            persist_claimed(temp, &path)
        };
        written(b"first").unwrap();
        let error = written(b"second").unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(&path).unwrap(), b"first");
        assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 1);

        let missing_parent = directory.path().join("absent").join("a.md");
        let mut temp = temporary(&path, false).unwrap();
        temp.write_all(b"third").unwrap();
        let error = persist_claimed(temp, &missing_parent).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
    }

    #[test]
    fn folder_of_uses_current_folder_when_no_parent_is_given() {
        assert_eq!(folder_of(Path::new("")), Path::new("."));
        assert_eq!(folder_of(Path::new("notes.txt")), Path::new("."));
        assert_eq!(folder_of(Path::new("dir/notes.txt")), Path::new("dir"));
    }

    #[test]
    fn a_file_is_gone_only_if_its_place_can_be_reached() {
        use std::io::{Error, ErrorKind};
        assert!(is_gone(&Error::from(ErrorKind::NotFound)));
        assert!(!is_gone(&Error::from(ErrorKind::PermissionDenied)));
        // No such file or folder, and then no such server or share.
        #[cfg(windows)]
        for (code, gone) in [(2, true), (3, true), (53, false), (67, false)] {
            assert_eq!(is_gone(&Error::from_raw_os_error(code)), gone, "{code}");
        }
    }

    /// The link is there, though what it points to is not.
    #[cfg(unix)]
    #[test]
    fn creating_a_file_does_not_replace_a_dangling_symlink() {
        use std::os::unix::fs::symlink;
        let directory = tempfile::tempdir().unwrap();
        let link = directory.path().join("link.md");
        symlink(directory.path().join("nowhere.md"), &link).unwrap();
        assert!(create_new(&link, b"x").is_err());
        assert!(fs::symlink_metadata(&link).unwrap().is_symlink());
        assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 1);
    }

    #[test]
    fn a_failed_rename_removes_the_temporary_file() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("taken.md");
        // A folder that appears at the last moment cannot be renamed over.
        let result = replace(&path, b"new", || {
            fs::create_dir(&path)?;
            fs::write(path.join("inside"), b"kept")?;
            Ok(())
        });
        assert!(matches!(
            result,
            Err(Error::Io { path: Some(named), .. }) if named == path
        ));
        assert_eq!(fs::read(path.join("inside")).unwrap(), b"kept");
        assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 1);
    }

    #[test]
    fn errors_from_the_system_name_the_file() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("missing").join("a.md");
        for error in [
            replace(&path, b"x", || Ok(())).unwrap_err(),
            File::open(&path).unwrap_err(),
            read_bytes(&path, DEFAULT_MAX_BYTES).unwrap_err(),
        ] {
            assert_eq!(
                error.to_string(),
                format!("File I/O failed on {}", path.display())
            );
            // The reason is given once in a chain of errors, not in both messages.
            let source = std::error::Error::source(&error).unwrap().to_string();
            assert!(!source.is_empty() && !error.to_string().contains(&source));
        }
        assert!(!path.parent().unwrap().exists());
    }

    /// A link to itself cannot be looked up, which is not the same as there being nothing.
    #[cfg(unix)]
    #[test]
    fn a_target_that_cannot_be_looked_up_is_not_replaced() {
        use std::os::unix::fs::symlink;
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("loop.md");
        symlink(&path, &path).unwrap();
        assert!(matches!(
            replace(&path, b"x", || Ok(())),
            Err(Error::Io { .. })
        ));
        assert!(fs::symlink_metadata(&path).unwrap().is_symlink());
        assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 1);
    }

    /// Without reading it there is no telling whether it changed.
    #[cfg(unix)]
    #[test]
    fn a_file_that_cannot_be_read_is_not_saved_over() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("hidden.md");
        fs::write(&path, b"original").unwrap();
        if fs::metadata(&path).unwrap().uid() == 0 {
            return; // Root may read anything.
        }
        let mut file = File::open(&path).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o200)).unwrap();
        assert!(matches!(
            file.save(Text::decode(b"mine").unwrap(), Overwrite::Never),
            Err(Error::Io { .. })
        ));
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"original");
        assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 1);
    }
}
