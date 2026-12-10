//! Data for the preview pane and quick look that is not a picture: the start
//! of a text file, or how many items a folder holds. Read on a worker thread,
//! so a slow drive or network share never holds up the window.

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver};
use std::thread;

/// How much of a text file is shown.
pub const TEXT_LIMIT: usize = 64 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PreviewData {
    /// Text, and whether the file is longer than what is shown.
    Text { text: String, truncated: bool },
    /// Number of items in a folder (None: could not be read).
    Folder(Option<usize>),
    /// Nothing beyond the thumbnail (pictures, videos, other files).
    Nothing,
}

/// Start reading in the background; the answer arrives on the receiver.
pub fn load(path: PathBuf) -> Receiver<PreviewData> {
    let (tx, rx) = channel();
    thread::spawn(move || {
        let _ = tx.send(read(&path));
    });
    rx
}

pub fn read(path: &Path) -> PreviewData {
    let Ok(md) = fs::metadata(path) else { return PreviewData::Nothing };
    if md.is_dir() {
        return PreviewData::Folder(fs::read_dir(path).ok().map(|rd| rd.count()));
    }
    if !looks_like_text_name(path) && md.len() > 4 * 1024 * 1024 {
        return PreviewData::Nothing; // big file of unknown kind: not worth sniffing
    }
    let Ok(mut f) = fs::File::open(path) else { return PreviewData::Nothing };
    let mut buf = Vec::with_capacity(TEXT_LIMIT.min(md.len() as usize));
    if f.by_ref().take(TEXT_LIMIT as u64).read_to_end(&mut buf).is_err() {
        return PreviewData::Nothing;
    }
    if !looks_like_text_name(path) && !looks_like_text(&buf) {
        return PreviewData::Nothing;
    }
    let truncated = md.len() as usize > buf.len();
    let text = decode(&buf, truncated);
    PreviewData::Text { text, truncated }
}

/// Extensions always shown as text.
fn looks_like_text_name(path: &Path) -> bool {
    const EXTS: [&str; 52] = [
        "txt", "md", "markdown", "log", "csv", "tsv", "json", "jsonc", "xml", "yaml", "yml", "toml", "ini", "cfg", "conf",
        "env", "rs", "py", "js", "mjs", "cjs", "ts", "tsx", "jsx", "c", "h", "cpp", "hpp", "cc", "cs", "java", "kt", "go",
        "rb", "php", "lua", "sh", "bash", "ps1", "psm1", "bat", "cmd", "sql", "html", "htm", "css", "scss", "svg", "gitignore",
        "editorconfig", "srt", "reg",
    ];
    path.extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .is_some_and(|e| EXTS.contains(&e.as_str()))
}

/// No NUL bytes, and mostly printable: a text file, whatever its name.
fn looks_like_text(buf: &[u8]) -> bool {
    if buf.is_empty() {
        return true;
    }
    let head = &buf[..buf.len().min(4096)];
    if head.starts_with(&[0xFF, 0xFE]) || head.starts_with(&[0xFE, 0xFF]) {
        return true; // UTF-16 with a byte order mark
    }
    if head.contains(&0) {
        return false;
    }
    let controls = head.iter().filter(|&&b| b < 0x20 && !matches!(b, b'\n' | b'\r' | b'\t' | 0x0C)).count();
    controls * 100 <= head.len()
}

fn decode(buf: &[u8], truncated: bool) -> String {
    // UTF-16 (Notepad's "Unicode"), else UTF-8 with anything invalid replaced.
    if let Some(rest) = buf.strip_prefix(&[0xFF, 0xFE]) {
        let units: Vec<u16> = rest.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        return String::from_utf16_lossy(&units);
    }
    if let Some(rest) = buf.strip_prefix(&[0xFE, 0xFF]) {
        let units: Vec<u16> = rest.chunks_exact(2).map(|c| u16::from_be_bytes([c[0], c[1]])).collect();
        return String::from_utf16_lossy(&units);
    }
    let buf = buf.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(buf);
    // A cut in the middle of a character would show as a stray symbol: drop it.
    let end = if truncated {
        match std::str::from_utf8(buf) {
            Ok(_) => buf.len(),
            Err(e) => e.valid_up_to().max(buf.len().saturating_sub(3)),
        }
    } else {
        buf.len()
    };
    String::from_utf8_lossy(&buf[..end]).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds() {
        let dir = std::env::temp_dir().join(format!("fmcore-preview-{}", std::process::id()));
        fs::create_dir_all(dir.join("sub")).unwrap();
        fs::write(dir.join("a.rs"), "fn main() {}\n").unwrap();
        fs::write(dir.join("noext"), "plain words\nsecond line").unwrap();
        fs::write(dir.join("bin.dat"), [0u8, 1, 2, 3, 0, 255]).unwrap();
        let mut u16le = vec![0xFF, 0xFE];
        u16le.extend("héllo".encode_utf16().flat_map(|u| u.to_le_bytes()));
        fs::write(dir.join("notepad.txt"), u16le).unwrap();
        fs::write(dir.join("big.log"), "x".repeat(TEXT_LIMIT + 10)).unwrap();

        assert_eq!(read(&dir.join("a.rs")), PreviewData::Text { text: "fn main() {}\n".into(), truncated: false });
        assert!(matches!(read(&dir.join("noext")), PreviewData::Text { .. }));
        assert_eq!(read(&dir.join("bin.dat")), PreviewData::Nothing);
        assert_eq!(read(&dir.join("notepad.txt")), PreviewData::Text { text: "héllo".into(), truncated: false });
        match read(&dir.join("big.log")) {
            PreviewData::Text { text, truncated } => assert!(truncated && text.len() == TEXT_LIMIT),
            other => panic!("{other:?}"),
        }
        assert_eq!(read(&dir), PreviewData::Folder(Some(6)));
        fs::remove_dir_all(&dir).unwrap();
    }
}
