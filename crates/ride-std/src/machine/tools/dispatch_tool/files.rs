//! The file calls: read, write, edit, grep and glob, each with its input and
//! its outcome.

use crate::platform::fs::unmap_host_path;
use base64::Engine;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::io::Read;
use std::path::{Path, PathBuf};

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

#[cfg(test)]
mod resolve_tests {
    use super::*;

    #[test]
    fn a_relative_path_resolves_under_the_working_directory() {
        let temp = tempfile::tempdir().unwrap();
        assert_eq!(
            resolve(Some(temp.path()), "a.txt").unwrap(),
            temp.path().join("a.txt")
        );
        assert!(matches!(
            resolve(Some(&temp.path().join("missing")), "a.txt"),
            Err(FileError::MissingDir(_))
        ));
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
    if let Some(media_type) = image_type(&head) {
        if meta.len() > MAX_IMAGE_BYTES as u64 {
            return Err(FileError::ImageTooLarge {
                path: unmap_host_path(path),
                bytes: meta.len(),
            });
        }
        return Ok(ReadOutcome::Image(ImagePayload {
            media_type: media_type.into(),
            data: base64::engine::general_purpose::STANDARD.encode(std::fs::read(path)?),
        }));
    }
    if is_binary(&head) {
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
            *page_chars += line_buf.len();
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

/// The media type of an image the model can see, by its first bytes.
fn image_type(head: &[u8]) -> Option<&'static str> {
    match image::guess_format(head).ok()? {
        image::ImageFormat::Png => Some("image/png"),
        image::ImageFormat::Jpeg => Some("image/jpeg"),
        image::ImageFormat::Gif => Some("image/gif"),
        image::ImageFormat::WebP => Some("image/webp"),
        _ => None,
    }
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
    let raw = std::fs::read_to_string(path).map_err(|err| missing(path, err))?;
    if raw.len() > MAX_EDIT_BYTES {
        return Err(FileError::EditTooLarge {
            path: unmap_host_path(path),
            bytes: raw.len(),
            cap_mb: MAX_EDIT_BYTES / 1024 / 1024,
        });
    }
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
    for path in walk(root)? {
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
    for path in walk(root)? {
        if !pattern.matches(&relative(root, &path)) {
            continue;
        }
        if files.len() >= MAX_GLOB_RESULTS {
            truncated = true;
            break;
        }
        files.push(unmap_host_path(&path).display().to_string());
    }
    Ok(GlobOutcome { files, truncated })
}

/// The files under `root`, each directory walked in name order, skipping build
/// and VCS directories; or `root` itself when it is a file.
fn walk(root: &Path) -> Result<Vec<PathBuf>, FileError> {
    if std::fs::metadata(root)
        .map_err(|err| missing(root, err))?
        .is_file()
    {
        return Ok(vec![root.to_path_buf()]);
    }
    Ok(walkdir::WalkDir::new(root)
        .sort_by_file_name()
        .into_iter()
        .filter_entry(|e| e.depth() == 0 || !SKIP_DIRS.iter().any(|d| e.file_name() == *d))
        .flatten()
        .filter(|e| e.file_type().is_file())
        .map(walkdir::DirEntry::into_path)
        .collect())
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
mod tests {
    use super::*;
    use std::fs;

    fn path(p: &Path) -> String {
        p.to_string_lossy().into_owned()
    }

    fn read_input(p: &Path, offset: usize, limit: usize) -> ReadInput {
        ReadInput {
            path: path(p),
            offset: Some(offset),
            limit: Some(limit),
        }
    }

    fn edit_input(p: &Path, old: &str, new: &str, replace_all: bool) -> EditInput {
        EditInput {
            path: path(p),
            old_string: old.into(),
            new_string: new.into(),
            replace_all,
        }
    }

    fn grep_input(pattern: &str, root: &Path, mode: GrepMode) -> GrepInput {
        GrepInput {
            pattern: pattern.into(),
            path: Some(path(root)),
            glob: None,
            output_mode: mode,
            ignore_case: false,
        }
    }

    fn page(input: &ReadInput) -> TextPage {
        match read(input).unwrap() {
            ReadOutcome::Text(page) => page,
            ReadOutcome::Image(_) => panic!("a text file read as an image"),
        }
    }

    #[test]
    fn read_returns_the_lines_asked_for_and_counts_the_rest() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("a.txt");
        fs::write(&p, "one\ntwo\nthree\n").unwrap();
        let v = page(&read_input(&p, 2, 1));
        assert_eq!((v.text.as_str(), v.before, v.after), ("     2|two", 1, 1));
        assert_eq!(
            v.to_string(),
            "[1 lines before]\n     2|two\n[1 lines after]"
        );
        let v = page(&read_input(&p, 1, 10));
        assert_eq!(v.to_string(), "     1|one\n     2|two\n     3|three");
    }

    #[test]
    fn read_clips_overlong_lines_by_character() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("wide.txt");
        fs::write(&p, "é".repeat(MAX_LINE_CHARS + 10)).unwrap();
        let v = page(&read_input(&p, 1, 10));
        assert!(v.text.ends_with("… [10 chars omitted]"), "{}", v.text);
        assert_eq!((v.before, v.after), (0, 0));
    }

    #[test]
    fn read_caps_total_page_characters_and_rejects_non_utf8_binary() {
        let d = tempfile::tempdir().unwrap();
        let dense = d.path().join("dense.txt");
        let line = "a".repeat(MAX_LINE_CHARS);
        let content: String = (0..30).map(|_| format!("{line}\n")).collect();
        fs::write(&dense, content).unwrap();
        let v = page(&read_input(&dense, 1, 500));
        assert!(v.after > 0, "expected remaining lines after page cap");

        let non_utf8 = d.path().join("non_utf8.bin");
        fs::write(&non_utf8, [0xffu8, 0xfe, 0xfd]).unwrap();
        assert!(matches!(
            read(&read_input(&non_utf8, 1, 10)),
            Err(FileError::Binary(_))
        ));
    }

    #[test]
    fn an_image_reads_whole_as_its_media_type_and_base64() {
        let d = tempfile::tempdir().unwrap();
        let png = d.path().join("x.png");
        image::RgbaImage::from_pixel(1, 1, image::Rgba([0, 255, 0, 255]))
            .save(&png)
            .unwrap();
        let ReadOutcome::Image(payload) = read(&read_input(&png, 0, 10)).unwrap() else {
            panic!("an image read as text");
        };
        assert_eq!(payload.media_type, "image/png");
        let decoded = base64::engine::general_purpose::STANDARD
            .decode(&payload.data)
            .unwrap();
        assert_eq!(decoded, fs::read(&png).unwrap());
    }

    #[test]
    fn read_rejects_directory_binary_and_missing() {
        let d = tempfile::tempdir().unwrap();
        assert!(read(&read_input(d.path(), 0, 10)).is_err());
        let bin = d.path().join("b.bin");
        fs::write(&bin, [0u8, 1, 2, 3]).unwrap();
        let err = read(&read_input(&bin, 0, 10)).unwrap_err();
        assert!(err.to_string().contains("binary"));
        assert!(read(&read_input(&d.path().join("nope.txt"), 0, 10)).is_err());
        let big = d.path().join("big.png");
        let mut png = vec![0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n'];
        png.resize(MAX_IMAGE_BYTES + 1, 0);
        fs::write(&big, png).unwrap();
        assert!(matches!(
            read(&read_input(&big, 0, 10)),
            Err(FileError::ImageTooLarge { .. })
        ));
    }

    #[test]
    fn write_creates_parents_and_overwrites() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("nested/deep/x.txt");
        let input = |content: &str| WriteInput {
            path: path(&p),
            content: content.into(),
        };
        let v = write(&input("hello")).unwrap();
        assert!(v.created);
        assert_eq!(v.bytes, 5);
        write(&input("bye")).unwrap();
        assert_eq!(fs::read_to_string(&p).unwrap(), "bye");
    }

    #[test]
    fn edit_enforces_uniqueness() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("e.txt");
        fs::write(&p, "alpha\nbeta\nalpha\n").unwrap();
        let err = edit(&edit_input(&p, "alpha", "x", false)).unwrap_err();
        assert!(err.to_string().contains("2 times"));
        assert_eq!(fs::read_to_string(&p).unwrap(), "alpha\nbeta\nalpha\n");
        let v = edit(&edit_input(&p, "alpha", "x", true)).unwrap();
        assert_eq!(v.replacements, 2);
        assert_eq!(fs::read_to_string(&p).unwrap(), "x\nbeta\nx\n");
        assert!(edit(&edit_input(&p, "zzz", "y", false)).is_err());
        assert!(edit(&edit_input(&p, "", "y", false)).is_err());
    }

    #[test]
    fn edit_reports_the_line_of_a_single_match() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("s.txt");
        fs::write(&p, "l1\nl2\ntarget\nl4\n").unwrap();
        let v = edit(&edit_input(&p, "target", "hit", false)).unwrap();
        assert_eq!(v.replacements, 1);
        assert_eq!(v.line, 3);
    }

    #[test]
    fn edit_is_crlf_transparent() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("c.txt");
        fs::write(&p, "a\r\nb\r\nc\r\n").unwrap();
        let v = edit(&edit_input(&p, "b\nc", "B\nC", false)).unwrap();
        assert_eq!(v.replacements, 1);
        assert_eq!(fs::read_to_string(&p).unwrap(), "a\r\nB\r\nC\r\n");
    }

    #[test]
    fn edit_handles_unicode() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("u.txt");
        fs::write(&p, "你好世界\n再见\n").unwrap();
        edit(&edit_input(&p, "你好", "您好", false)).unwrap();
        assert_eq!(fs::read_to_string(&p).unwrap(), "您好世界\n再见\n");
    }

    #[test]
    fn grep_modes_and_skip_rules() {
        let d = tempfile::tempdir().unwrap();
        fs::write(d.path().join("a.rs"), "fn main() {\n    let x = 1;\n}\n").unwrap();
        fs::create_dir_all(d.path().join("target")).unwrap();
        fs::write(d.path().join("target/ignored.rs"), "fn main() {}").unwrap();

        let v = grep(&grep_input("fn ", d.path(), GrepMode::Content)).unwrap();
        let GrepMatches::Content(rows) = v.matches else {
            panic!("content mode");
        };
        assert_eq!(rows.len(), 1);

        let v = grep(&grep_input("main", d.path(), GrepMode::FilesWithMatches)).unwrap();
        let GrepMatches::Files(files) = v.matches else {
            panic!("files mode");
        };
        assert_eq!(files.len(), 1);
        assert!(files[0].ends_with("a.rs"));

        let v = grep(&grep_input("let", d.path(), GrepMode::Count)).unwrap();
        let GrepMatches::Count(counts) = v.matches else {
            panic!("count mode");
        };
        assert_eq!(counts[0].count, 1);

        let mut input = grep_input("FN", d.path(), GrepMode::Content);
        input.ignore_case = true;
        let GrepMatches::Content(rows) = grep(&input).unwrap().matches else {
            panic!("content mode");
        };
        assert_eq!(rows.len(), 1);

        let mut input = grep_input("fn", d.path(), GrepMode::Content);
        input.glob = Some("*.py".into());
        let GrepMatches::Content(rows) = grep(&input).unwrap().matches else {
            panic!("content mode");
        };
        assert!(rows.is_empty());
    }

    #[test]
    fn glob_matches_nested_and_caps() {
        let d = tempfile::tempdir().unwrap();
        fs::write(d.path().join("x.rs"), "").unwrap();
        fs::create_dir_all(d.path().join("sub")).unwrap();
        fs::write(d.path().join("sub/y.rs"), "").unwrap();
        fs::write(d.path().join("z.txt"), "").unwrap();
        let input = |pattern: &str| GlobInput {
            pattern: pattern.into(),
            path: Some(path(d.path())),
        };
        assert_eq!(glob(&input("**/*.rs")).unwrap().files.len(), 2);
        assert_eq!(glob(&input("**/*")).unwrap().files.len(), 3);
    }
}
