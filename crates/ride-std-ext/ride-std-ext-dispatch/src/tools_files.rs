//! The file calls: read, write, edit, grep and glob, each with its input and
//! its outcome.

use base64::Engine;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::io::Read;
use std::path::{Path, PathBuf};

/// A guest path as the host names it, without the `/host` prefix.
pub(crate) fn unmap_host_path(path: &Path) -> PathBuf {
    PathBuf::from(crate::ride::kernel::sys::unmap_host_path(
        &path.to_string_lossy(),
    ))
}

/// The most lines one read of a text file returns, and the most characters a
/// single line or total page may contain before truncation.
pub const DEFAULT_READ_LINES: usize = 500;
pub const MAX_READ_LINES: usize = 2000;
pub const MAX_LINE_CHARS: usize = 2000;
pub const MAX_READ_CHARS: usize = 30_000;
pub const MAX_IMAGE_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_EDIT_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_GREP_MATCHES: usize = 100;
pub const MAX_GLOB_RESULTS: usize = 200;
/// The most entries one walk steps over, whatever they are: a tree bigger
/// than this is walked no further. Grep and glob pull the walk lazily and
/// often stop at their own caps long before — but a pattern that matches
/// nothing would otherwise step over a whole disk before answering, and the
/// single-threaded store every timer runs on does not survive that.
pub const MAX_WALK_ENTRIES: usize = 50_000;

const SKIP_DIRS: [&str; 3] = [".git", "target", "node_modules"];

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, JsonSchema)]
pub struct ReadInput {
    pub path: String,
    /// 从 1 开始的起始行号（默认 1）。
    #[serde(default)]
    pub offset: Option<usize>,
    /// 最多读取的行数（默认 500，最大 2000）。
    #[serde(default)]
    pub limit: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, JsonSchema)]
pub struct WriteInput {
    pub path: String,
    pub content: String,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, JsonSchema)]
pub struct EditInput {
    pub path: String,
    pub old_string: String,
    pub new_string: String,
    #[serde(default)]
    pub replace_all: bool,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, JsonSchema)]
pub struct GrepInput {
    pub pattern: String,
    pub path: Option<String>,
    pub glob: Option<String>,
    #[serde(default)]
    pub output_mode: GrepMode,
    #[serde(default)]
    pub ignore_case: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum GrepMode {
    #[default]
    Content,
    FilesWithMatches,
    Count,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, JsonSchema)]
pub struct GlobInput {
    pub pattern: String,
    pub path: Option<String>,
}

/// What `read` found: a page of a text file, or an image.
#[derive(Debug, Clone, PartialEq)]
pub enum ReadOutcome {
    Text(TextPage),
    Image(ImagePayload),
}

/// Lines of a text file as they are in it, and how many lines of the file
/// are left before and after them.
#[derive(Debug, Clone, PartialEq)]
pub struct TextPage {
    pub text: String,
    pub before: usize,
    pub after: usize,
}

/// The text, with a line above it and one below it counting what is left
/// either side, when anything is.
impl std::fmt::Display for TextPage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.before > 0 {
            writeln!(f, "[{} lines before]", self.before)?;
        }
        f.write_str(&self.text)?;
        if self.after > 0 {
            if !self.text.is_empty() && !self.text.ends_with('\n') {
                writeln!(f)?;
            }
            write!(f, "[{} lines after]", self.after)?;
        }
        Ok(())
    }
}

/// An image, base64-encoded.
#[derive(Debug, Clone, PartialEq)]
pub struct ImagePayload {
    pub media_type: String,
    pub data: String,
    pub bytes: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct WriteOutcome {
    pub path: String,
    pub bytes: usize,
    pub created: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct EditOutcome {
    pub path: String,
    pub replacements: usize,
    pub line: usize,
}

/// The matches in the order the files were walked, at most
/// [`MAX_GREP_MATCHES`] of them.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct GrepOutcome {
    pub matches: GrepMatches,
    pub truncated: bool,
}

/// One shape per mode.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(untagged)]
pub enum GrepMatches {
    Content(Vec<ContentMatch>),
    Files(Vec<String>),
    Count(Vec<CountMatch>),
}

impl GrepMatches {
    fn len(&self) -> usize {
        match self {
            GrepMatches::Content(rows) => rows.len(),
            GrepMatches::Files(files) => files.len(),
            GrepMatches::Count(counts) => counts.len(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ContentMatch {
    pub file: String,
    pub line: usize,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CountMatch {
    pub file: String,
    pub count: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct GlobOutcome {
    pub files: Vec<String>,
    pub truncated: bool,
}

/// Why a file call failed. The message is what the model reads, so each
/// variant states the fact at fault: the path, the size, the count. What to do
/// about it belongs to the tool's description.
#[derive(Debug, thiserror::Error)]
pub enum FileError {
    #[error(transparent)]
    Io(#[from] std::io::Error),

    #[error("{} does not exist", .0.display())]
    Missing(PathBuf),

    #[error("directory {} does not exist", .0.display())]
    MissingDir(PathBuf),

    #[error("{} is a directory", .0.display())]
    IsDirectory(PathBuf),

    #[error("{} looks like a binary file", .0.display())]
    Binary(PathBuf),

    #[error("{} is an image of {bytes} bytes (> {} MB cap)", .path.display(), MAX_IMAGE_BYTES / 1024 / 1024)]
    ImageTooLarge { path: PathBuf, bytes: u64 },

    #[error("{} is {bytes} bytes (> {cap_mb} MB edit cap)", .path.display())]
    EditTooLarge {
        path: PathBuf,
        bytes: usize,
        cap_mb: usize,
    },

    #[error("old_string is empty")]
    EmptyOldString,

    #[error("old_string not found in {} ({lines} lines, {bytes} bytes)", .path.display())]
    NotFound {
        path: PathBuf,
        lines: usize,
        bytes: usize,
    },

    #[error("old_string matches {count} times in {}", .path.display())]
    Ambiguous { path: PathBuf, count: usize },

    #[error("invalid regex `{pattern}`: {source}")]
    Regex {
        pattern: String,
        #[source]
        source: regex::Error,
    },

    #[error("invalid glob `{pattern}`: {source}")]
    Glob {
        pattern: String,
        #[source]
        source: glob::PatternError,
    },
}

/// The file `path` names: an absolute path as it is, a relative one under
/// `cwd`. A relative path needs a working directory that exists.
pub fn resolve(cwd: Option<&Path>, path: &str) -> Result<PathBuf, FileError> {
    let path = Path::new(path);
    if path.is_absolute() {
        return Ok(path.to_path_buf());
    }
    let Some(cwd) = cwd else {
        return Ok(path.to_path_buf());
    };
    if !cwd.is_dir() {
        return Err(FileError::MissingDir(unmap_host_path(cwd)));
    }
    Ok(cwd.join(path))
}

fn missing(path: &Path, err: std::io::Error) -> FileError {
    if err.kind() == std::io::ErrorKind::NotFound {
        FileError::Missing(unmap_host_path(path))
    } else {
        FileError::Io(err)
    }
}

/// Reads a file: an image, told by its first bytes, whole; any other file as
/// up to `limit` lines of text starting at 1-based line `offset`.
pub fn read(input: &ReadInput) -> Result<ReadOutcome, FileError> {
    let path = Path::new(&input.path);
    let meta = std::fs::metadata(path).map_err(|err| missing(path, err))?;
    if meta.is_dir() {
        return Err(FileError::IsDirectory(unmap_host_path(path)));
    }
    let head = head(path)?;
    if is_binary(&head) {
        if let Some(media_type) = vision_image_mime(&head) {
            if meta.len() > MAX_IMAGE_BYTES as u64 {
                return Err(FileError::ImageTooLarge {
                    path: unmap_host_path(path),
                    bytes: meta.len(),
                });
            }
            let raw = std::fs::read(path)?;
            return Ok(ReadOutcome::Image(ImagePayload {
                media_type: media_type.into(),
                bytes: raw.len(),
                data: base64::engine::general_purpose::STANDARD.encode(raw),
            }));
        }
        return Err(FileError::Binary(unmap_host_path(path)));
    }
    let start = input.offset.unwrap_or(1).max(1) - 1;
    let limit = input
        .limit
        .unwrap_or(DEFAULT_READ_LINES)
        .clamp(1, MAX_READ_LINES);
    let mut file = std::fs::File::open(path)?;
    let mut buf = vec![0u8; 64 * 1024];
    let mut pending = Vec::new();
    let mut selected: Vec<String> = Vec::new();
    let mut page_chars = 0usize;
    let mut total_lines = 0usize;
    let mut line_buf = String::new();
    let mut line_chars = 0usize;

    let commit_line = |selected: &mut Vec<String>,
                       page_chars: &mut usize,
                       line_buf: &mut String,
                       line_chars: &mut usize,
                       total: &mut usize| {
        let idx = *total;
        *total += 1;
        if line_buf.ends_with('\r') && *line_chars <= MAX_LINE_CHARS {
            line_buf.pop();
            *line_chars = line_chars.saturating_sub(1);
        }
        if idx >= start && selected.len() < limit && *page_chars < MAX_READ_CHARS {
            let line_no = idx + 1;
            let omitted = line_chars.saturating_sub(MAX_LINE_CHARS);
            let formatted = if omitted > 0 {
                format!("{line_no:>6}|{line_buf}… [{omitted} chars omitted]")
            } else {
                format!("{line_no:>6}|{line_buf}")
            };
            *page_chars += (*line_chars).min(MAX_LINE_CHARS);
            selected.push(formatted);
        }
        line_buf.clear();
        *line_chars = 0;
    };

    loop {
        let n = file.read(&mut buf)?;
        pending.extend_from_slice(&buf[..n]);
        let chunk = match n {
            0 => String::from_utf8_lossy(&std::mem::take(&mut pending)).into_owned(),
            _ => super::whole(&mut pending),
        };
        for c in chunk.chars() {
            if c == '\n' {
                commit_line(
                    &mut selected,
                    &mut page_chars,
                    &mut line_buf,
                    &mut line_chars,
                    &mut total_lines,
                );
            } else {
                if total_lines >= start
                    && selected.len() < limit
                    && page_chars < MAX_READ_CHARS
                    && line_chars < MAX_LINE_CHARS
                {
                    line_buf.push(c);
                }
                line_chars += 1;
            }
        }
        if n == 0 {
            if line_chars > 0 {
                commit_line(
                    &mut selected,
                    &mut page_chars,
                    &mut line_buf,
                    &mut line_chars,
                    &mut total_lines,
                );
            }
            break;
        }
    }

    let before = start.min(total_lines);
    let after = total_lines.saturating_sub(before + selected.len());
    Ok(ReadOutcome::Text(TextPage {
        text: selected.join("\n"),
        before,
        after,
    }))
}

/// The MIME type of a binary raster image upstream vision models accept.
pub(crate) fn vision_image_mime(bytes: &[u8]) -> Option<&'static str> {
    if !is_binary(bytes) {
        return None;
    }
    infer::get(bytes)
        .map(|kind| kind.mime_type())
        .filter(|&mime| {
            matches!(
                mime,
                "image/png" | "image/jpeg" | "image/gif" | "image/webp"
            )
        })
}

pub fn write(input: &WriteInput) -> Result<WriteOutcome, FileError> {
    let path = Path::new(&input.path);
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    let existed = path.exists();
    std::fs::write(path, &input.content)?;
    Ok(WriteOutcome {
        path: unmap_host_path(path).display().to_string(),
        bytes: input.content.len(),
        created: !existed,
    })
}

/// Replaces `old_string`, which must match once unless `replace_all`. A file
/// with CRLF line ends is matched as if its lines ended in LF, and keeps CRLF.
pub fn edit(input: &EditInput) -> Result<EditOutcome, FileError> {
    let path = Path::new(&input.path);
    if input.old_string.is_empty() {
        return Err(FileError::EmptyOldString);
    }
    let meta = std::fs::metadata(path).map_err(|err| missing(path, err))?;
    if meta.len() > MAX_EDIT_BYTES as u64 {
        return Err(FileError::EditTooLarge {
            path: unmap_host_path(path),
            bytes: meta.len() as usize,
            cap_mb: MAX_EDIT_BYTES / 1024 / 1024,
        });
    }
    let raw = std::fs::read_to_string(path).map_err(|err| missing(path, err))?;
    let crlf = !raw.contains(&input.old_string) && raw.contains("\r\n");
    let lf = |s: &str| {
        if crlf {
            s.replace("\r\n", "\n")
        } else {
            s.to_string()
        }
    };
    let (haystack, old, new) = (lf(&raw), lf(&input.old_string), lf(&input.new_string));

    let count = haystack.matches(&old).count();
    if count == 0 {
        return Err(FileError::NotFound {
            path: unmap_host_path(path),
            lines: raw.lines().count(),
            bytes: raw.len(),
        });
    }
    if count > 1 && !input.replace_all {
        return Err(FileError::Ambiguous {
            path: unmap_host_path(path),
            count,
        });
    }
    let first = haystack.find(&old).unwrap_or(0);
    let line = haystack[..first].matches('\n').count() + 1;
    let edited = if input.replace_all {
        haystack.replace(&old, &new)
    } else {
        haystack.replacen(&old, &new, 1)
    };
    let edited = if crlf {
        edited.replace('\n', "\r\n")
    } else {
        edited
    };
    std::fs::write(path, edited)?;
    Ok(EditOutcome {
        path: unmap_host_path(path).display().to_string(),
        replacements: if input.replace_all { count } else { 1 },
        line,
    })
}

pub fn grep(input: &GrepInput) -> Result<GrepOutcome, FileError> {
    let root = Path::new(input.path.as_deref().unwrap_or("."));
    let re = regex::RegexBuilder::new(&input.pattern)
        .case_insensitive(input.ignore_case)
        .build()
        .map_err(|source| FileError::Regex {
            pattern: input.pattern.clone(),
            source,
        })?;
    let filter = input
        .glob
        .as_deref()
        .map(|glob| {
            glob::Pattern::new(glob).map_err(|source| FileError::Glob {
                pattern: glob.to_string(),
                source,
            })
        })
        .transpose()?;

    let mut matches = match input.output_mode {
        GrepMode::Content => GrepMatches::Content(Vec::new()),
        GrepMode::FilesWithMatches => GrepMatches::Files(Vec::new()),
        GrepMode::Count => GrepMatches::Count(Vec::new()),
    };
    let mut truncated = false;
    let mut walk = walk(root)?;
    for path in &mut walk {
        if matches.len() >= MAX_GREP_MATCHES {
            truncated = true;
            break;
        }
        if filter
            .as_ref()
            .is_some_and(|f| !f.matches(&relative(root, &path)))
            || head(&path).map_or(true, |head| is_binary(&head))
        {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let file = unmap_host_path(&path).display().to_string();
        let mut hits = text
            .lines()
            .enumerate()
            .filter(|(_, line)| re.is_match(line));
        match &mut matches {
            GrepMatches::Content(rows) => {
                for (i, line) in hits {
                    if rows.len() >= MAX_GREP_MATCHES {
                        truncated = true;
                        break;
                    }
                    let clipped: String = line.chars().take(MAX_LINE_CHARS).collect();
                    let text = if line.chars().count() > MAX_LINE_CHARS {
                        format!("{clipped}…")
                    } else {
                        clipped
                    };
                    rows.push(ContentMatch {
                        file: file.clone(),
                        line: i + 1,
                        text,
                    });
                }
            }
            GrepMatches::Files(files) => {
                if hits.next().is_some() {
                    files.push(file);
                }
            }
            GrepMatches::Count(counts) => match hits.count() {
                0 => {}
                count => counts.push(CountMatch { file, count }),
            },
        }
    }
    if walk.truncated() {
        truncated = true;
    }
    Ok(GrepOutcome { matches, truncated })
}

pub fn glob(input: &GlobInput) -> Result<GlobOutcome, FileError> {
    let root = Path::new(input.path.as_deref().unwrap_or("."));
    let pattern = glob::Pattern::new(&input.pattern).map_err(|source| FileError::Glob {
        pattern: input.pattern.clone(),
        source,
    })?;
    let mut files = Vec::new();
    let mut truncated = false;
    let mut walk = walk(root)?;
    for path in &mut walk {
        if !pattern.matches(&relative(root, &path)) {
            continue;
        }
        if files.len() >= MAX_GLOB_RESULTS {
            truncated = true;
            break;
        }
        files.push(unmap_host_path(&path).display().to_string());
    }
    if walk.truncated() {
        truncated = true;
    }
    Ok(GlobOutcome { files, truncated })
}

/// The files under `root`, each directory walked in name order, skipping build
/// and VCS directories; or `root` itself when it is a file. The walk is lazy —
/// a caller reading only what it needs never steps over the rest — and stops
/// for good at [`MAX_WALK_ENTRIES`], saying so through [`Walk::truncated`].
fn walk(root: &Path) -> Result<Walk, FileError> {
    // A root that is missing is the caller's error to hear. A root that is a
    // file — a symlink to one included, which `metadata` sees through — walks
    // as the one-entry tree it is, and says so as a file: a plain walk would
    // stop at the link itself and read nothing.
    let is_file = std::fs::metadata(root)
        .map_err(|err| missing(root, err))?
        .is_file();
    Ok(Walk {
        entries: Box::new(
            walkdir::WalkDir::new(root)
                .follow_links(is_file)
                .sort_by_file_name()
                .into_iter()
                .filter_entry(|e| e.depth() == 0 || !SKIP_DIRS.iter().any(|d| e.file_name() == *d))
                .flatten(),
        ),
        scanned: 0,
        cap: MAX_WALK_ENTRIES,
        truncated: false,
    })
}

/// The lazy walk [`walk`] hands back: files only, pulled as far as its caller
/// reads, and cut off at its cap — the entries a walk steps over are the cost
/// of the walk, directories and all.
struct Walk {
    entries: Box<dyn Iterator<Item = walkdir::DirEntry>>,
    scanned: usize,
    cap: usize,
    truncated: bool,
}

impl Walk {
    /// Whether the cap cut the walk short before the tree was done.
    fn truncated(&self) -> bool {
        self.truncated
    }
}

impl Iterator for Walk {
    type Item = PathBuf;

    fn next(&mut self) -> Option<PathBuf> {
        loop {
            if self.truncated {
                return None;
            }
            let entry = self.entries.next()?;
            if self.scanned >= self.cap {
                self.truncated = true;
                return None;
            }
            self.scanned += 1;
            if entry.file_type().is_file() {
                return Some(entry.into_path());
            }
        }
    }
}

/// `path` as a glob pattern is matched against: relative to the `root` walked,
/// parts joined by `/`. A root that is itself a file goes by its name.
fn relative(root: &Path, path: &Path) -> String {
    match path.strip_prefix(root) {
        Ok(relative) if !relative.as_os_str().is_empty() => relative,
        _ => path.file_name().map_or(path, Path::new),
    }
    .to_string_lossy()
    .replace('\\', "/")
}

/// A file's first bytes: enough to tell an image or a binary.
fn head(path: &Path) -> Result<Vec<u8>, FileError> {
    let mut head = vec![0u8; 8192];
    let n = std::io::Read::read(&mut std::fs::File::open(path)?, &mut head).unwrap_or(0);
    head.truncate(n);
    Ok(head)
}

/// Whether `head` looks like binary data (contains a NUL byte or invalid UTF-8,
/// ignoring an incomplete multi-byte character cut off at the buffer boundary).
fn is_binary(head: &[u8]) -> bool {
    head.contains(&0)
        || match std::str::from_utf8(head) {
            Ok(_) => false,
            Err(err) => err.error_len().is_some(),
        }
}

#[cfg(test)]
mod walk_tests {
    use super::*;

    fn temp_tree(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ride-walk-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("a temp tree");
        for file in ["a", "b", "c"] {
            std::fs::write(dir.join(file), "").expect("a file");
        }
        dir
    }

    fn walk_capped(dir: &Path, cap: usize) -> Walk {
        Walk {
            entries: Box::new(
                walkdir::WalkDir::new(dir)
                    .sort_by_file_name()
                    .into_iter()
                    .flatten(),
            ),
            scanned: 0,
            cap,
            truncated: false,
        }
    }

    /// A walk that runs past its cap stops there and says so: the tree is
    /// never stepped over whole, and the caller learns the answer came up
    /// short.
    #[test]
    fn a_walk_cut_at_its_cap_stops_and_says_so() {
        let dir = temp_tree("capped");
        let mut walk = walk_capped(&dir, 3);
        let pulled: Vec<String> = (&mut walk)
            .map(|path| path.file_name().unwrap().to_string_lossy().to_string())
            .collect();
        assert!(walk.truncated(), "the cap says the walk came up short");
        assert_eq!(pulled, vec!["a", "b"], "nothing is pulled past the cap");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// A tree smaller than the cap is walked whole, and says nothing of
    /// truncation: the cap is for the disk-sized tree, not this one.
    #[test]
    fn a_walk_under_its_cap_answers_whole_and_untruncated() {
        let dir = temp_tree("whole");
        let mut walk = walk_capped(&dir, 100);
        let pulled: Vec<String> = (&mut walk)
            .filter(|path| path.is_file())
            .map(|path| path.file_name().unwrap().to_string_lossy().to_string())
            .collect();
        assert!(!walk.truncated());
        assert_eq!(pulled, vec!["a", "b", "c"]);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn read_guards_text_decoys_and_non_vision_binaries() {
        let dir = std::env::temp_dir().join(format!("ride-read-mime-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let read_at = |name: &str, data: &[u8]| {
            let p = dir.join(name);
            std::fs::write(&p, data).unwrap();
            read(&ReadInput {
                path: p.to_string_lossy().into_owned(),
                offset: None,
                limit: None,
            })
            .unwrap()
        };

        assert!(
            matches!(read_at("a.png", b"\x89PNG\r\n\x1a\n\x00\x00"), ReadOutcome::Image(img) if img.media_type == "image/png")
        );
        assert!(matches!(
            read_at("gif.txt", b"GIF notes\n"),
            ReadOutcome::Text(_)
        ));
        assert!(matches!(
            read_at("webp.txt", b"12345678WEBP notes\n"),
            ReadOutcome::Text(_)
        ));
        assert_eq!(vision_image_mime(b"BM\x00\x00\x00\x00"), None);
        std::fs::remove_dir_all(&dir).ok();
    }
}
