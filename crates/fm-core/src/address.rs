//! Parsing what the user types in the address bar.

use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    Path(PathBuf),
    Home,
    ThisPc,
    Recent,
}

/// Turn address-bar input into a place to open.
///
/// Accepts local paths, `%VAR%` and `~`, UNC paths (`\\host\share`),
/// `smb://host/share/...` and `file:///` URLs, plus the names
/// "Home", "This PC" and "Recent".
pub fn parse(input: &str, base: Option<&Path>) -> Result<Target, String> {
    let s = input.trim().trim_matches('"').trim();
    if s.is_empty() {
        return Err("Type a path".into());
    }
    match s.to_lowercase().as_str() {
        "home" | "quick access" => return Ok(Target::Home),
        "this pc" | "computer" | "my computer" => return Ok(Target::ThisPc),
        "recent" | "recents" => return Ok(Target::Recent),
        _ => {}
    }

    let lower = s.to_lowercase();
    if lower.starts_with("ftp://") || lower.starts_with("ftps://") || lower.starts_with("sftp://") {
        return Err("FTP is not supported yet. Use \\\\host\\share or smb://host/share.".into());
    }
    if lower.starts_with("http://") || lower.starts_with("https://") {
        return Err("Web addresses are not supported.".into());
    }

    let path = if let Some(rest) = strip_prefix_ci(s, "smb://") {
        smb_to_unc(rest)?
    } else if let Some(rest) = strip_prefix_ci(s, "file:") {
        file_url_to_path(rest)?
    } else {
        let expanded = expand_env(s);
        let expanded = if expanded == "~" || expanded.starts_with("~/") || expanded.starts_with("~\\") {
            match dirs::home_dir() {
                Some(h) => format!("{}{}", h.display(), &expanded[1..]),
                None => expanded,
            }
        } else {
            expanded
        };
        let mut p = expanded.replace('/', "\\");
        // "C:" alone means the root of C:, not its current directory.
        if p.len() == 2 && p.ends_with(':') {
            p.push('\\');
        }
        let pb = PathBuf::from(p);
        if pb.is_relative() && !pb.to_string_lossy().starts_with('\\') {
            match base {
                Some(b) => b.join(pb),
                None => return Err(format!("Cannot open relative path \"{s}\" here")),
            }
        } else {
            pb
        }
    };

    check_unc_has_share(&path)?;
    Ok(Target::Path(path))
}

fn strip_prefix_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    if s.len() >= prefix.len() && s[..prefix.len()].eq_ignore_ascii_case(prefix) {
        Some(&s[prefix.len()..])
    } else {
        None
    }
}

/// `host/share/dir` (after `smb://`) to `\\host\share\dir`.
fn smb_to_unc(rest: &str) -> Result<PathBuf, String> {
    let rest = percent_decode(rest.trim_end_matches('/'));
    // Drop "user[:pass]@": Windows uses the signed-in or saved credentials.
    let rest = match rest.find('@') {
        Some(at) if !rest[..at].contains('/') => rest[at + 1..].to_string(),
        _ => rest,
    };
    let unc = format!("\\\\{}", rest.replace('/', "\\"));
    Ok(PathBuf::from(unc))
}

fn file_url_to_path(rest: &str) -> Result<PathBuf, String> {
    let rest = percent_decode(rest);
    let rest = rest.trim_start_matches('/');
    // file:///C:/x  -> C:\x ; file://host/share -> \\host\share
    let p = if rest.len() >= 2 && rest.as_bytes()[1] == b':' {
        rest.replace('/', "\\")
    } else {
        format!("\\\\{}", rest.replace('/', "\\"))
    };
    let mut p = p;
    if p.len() == 2 && p.ends_with(':') {
        p.push('\\');
    }
    Ok(PathBuf::from(p))
}

/// `\\host` alone cannot be listed without the network share API; ask for a share.
fn check_unc_has_share(p: &Path) -> Result<(), String> {
    let s = p.to_string_lossy();
    if let Some(rest) = s.strip_prefix("\\\\") {
        if rest.starts_with("?\\") || rest.starts_with(".\\") {
            return Ok(());
        }
        let parts: Vec<&str> = rest.split('\\').filter(|x| !x.is_empty()).collect();
        if parts.len() < 2 {
            let host = parts.first().copied().unwrap_or("host");
            return Err(format!(
                "Listing the shares on a server is not supported yet. Enter a share, for example \\\\{host}\\share"
            ));
        }
    }
    Ok(())
}

/// Expand `%NAME%` from the environment. Unknown names are left as typed.
pub fn expand_env(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        match after.find('%') {
            Some(end) if end > 0 => {
                let name = &after[..end];
                match std::env::var(name) {
                    Ok(v) => out.push_str(&v),
                    Err(_) => {
                        out.push('%');
                        out.push_str(name);
                        out.push('%');
                    }
                }
                rest = &after[end + 1..];
            }
            _ => {
                out.push('%');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// Decode `%20` style escapes. Invalid sequences are kept as typed.
pub fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() && s.is_char_boundary(i + 3) {
            let hex = &s[i + 1..i + 3];
            if let Ok(b) = u8::from_str_radix(hex, 16) {
                out.push(b);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(s: &str) -> Target {
        Target::Path(PathBuf::from(s))
    }

    #[test]
    fn smb() {
        assert_eq!(parse("smb://nas/media/My%20Films", None), Ok(p(r"\\nas\media\My Films")));
        assert_eq!(parse("SMB://nas/media/", None), Ok(p(r"\\nas\media")));
        assert_eq!(parse("smb://bob@nas/share", None), Ok(p(r"\\nas\share")));
        assert!(parse("smb://nas", None).is_err());
        assert!(parse(r"\\nas", None).is_err());
        assert_eq!(parse(r"\\nas\share\x", None), Ok(p(r"\\nas\share\x")));
    }

    #[test]
    fn local() {
        assert_eq!(parse("C:", None), Ok(p(r"C:\")));
        assert_eq!(parse("\"C:/Windows\"", None), Ok(p(r"C:\Windows")));
        assert_eq!(parse("file:///C:/Users/a%20b", None), Ok(p(r"C:\Users\a b")));
        assert_eq!(parse("file://nas/share", None), Ok(p(r"\\nas\share")));
        assert_eq!(parse("sub", Some(Path::new(r"C:\x"))), Ok(p(r"C:\x\sub")));
        assert!(parse("sub", None).is_err());
    }

    #[test]
    fn names_and_errors() {
        assert_eq!(parse("this pc", None), Ok(Target::ThisPc));
        assert_eq!(parse("Home", None), Ok(Target::Home));
        assert!(parse("ftp://host", None).is_err());
        assert!(parse("   ", None).is_err());
    }

    #[test]
    fn env() {
        std::env::set_var("FM_TEST_VAR", r"C:\t");
        assert_eq!(expand_env(r"%FM_TEST_VAR%\a"), r"C:\t\a");
        assert_eq!(expand_env("100%"), "100%");
        assert_eq!(expand_env("%NOPE_NOT_SET_X%"), "%NOPE_NOT_SET_X%");
    }

    #[test]
    fn decode() {
        assert_eq!(percent_decode("a%20b"), "a b");
        assert_eq!(percent_decode("100%"), "100%");
        assert_eq!(percent_decode("%zz"), "%zz");
        assert_eq!(percent_decode("caf%C3%A9"), "café");
    }
}
