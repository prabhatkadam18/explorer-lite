//! Command-line arguments, in the forms Windows uses for a file manager:
//! `explorer-lite C:\folder`, `/select,C:\folder\file.txt`, `/e,C:\folder`.

/// One thing the app was asked to show.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Request {
    /// A folder, share, address or special name ("This PC"), as the address bar takes it.
    Open(String),
    /// Open the item's folder with the item selected.
    Select(String),
}

/// What to do with a command line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Parsed {
    Requests(Vec<Request>),
    /// Something only Windows Explorer can show (Control Panel pages,
    /// `shell:` locations, `::{CLSID}` objects): hand the whole line to it.
    Unsupported,
}

/// Options for this app itself, removed before parsing the rest.
const THIS_PC: &str = "::{20d04fe0-3aea-1069-a2d8-08002b30309d}";
pub const FLAG_NEW_WINDOW: &str = "--new-window";
pub const FLAG_SET_DEFAULT: &str = "--set-default";
pub const FLAG_RESET: &str = "--reset";
pub const FLAG_UNSET_DEFAULT: &str = "--unset-default";

pub fn parse(args: &[String]) -> Parsed {
    let mut out = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let arg = clean(&args[i]);
        i += 1;
        if arg.is_empty() || arg.starts_with("--") {
            continue;
        }
        let lower = arg.to_lowercase();
        // "This PC" arrives as its shell object name; that one we show ourselves.
        if lower == THIS_PC || lower == format!("shell:{THIS_PC}") {
            out.push(Request::Open("This PC".into()));
            continue;
        }
        if lower.starts_with("::") || lower.starts_with("shell:") {
            return Parsed::Unsupported;
        }
        if let Some(switch) = arg.strip_prefix('/') {
            // "/select,path", "/e,path", "/n", "/root,path" (the value may be the next argument).
            let (name, value) = match switch.split_once(',') {
                Some((n, v)) => (n.to_lowercase(), clean(v)),
                None => (switch.to_lowercase(), String::new()),
            };
            let takes_value = matches!(name.as_str(), "select" | "e" | "root");
            if !takes_value && name != "n" {
                return Parsed::Unsupported;
            }
            let value = if value.is_empty() && takes_value && i < args.len() && !args[i].starts_with('/') {
                i += 1;
                clean(&args[i - 1])
            } else {
                value
            };
            if value.is_empty() {
                continue; // a bare "/e" or "/n": just open a window
            }
            let v = value.to_lowercase();
            if v.starts_with("::") || v.starts_with("shell:") {
                return Parsed::Unsupported;
            }
            out.push(if name == "select" { Request::Select(value) } else { Request::Open(value) });
        } else {
            out.push(Request::Open(arg));
        }
    }
    Parsed::Requests(out)
}

/// Trim, and drop quotes left over from the command line. `"C:\"` reaches a
/// program as `C:"` because the backslash escapes the closing quote.
fn clean(s: &str) -> String {
    s.trim().trim_matches('"').trim().to_string()
}

/// One request per line, for sending to an already running window.
pub fn encode(requests: &[Request]) -> String {
    requests
        .iter()
        .map(|r| match r {
            Request::Open(s) => format!("open\t{s}"),
            Request::Select(s) => format!("select\t{s}"),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn decode(message: &str) -> Vec<Request> {
    message
        .lines()
        .filter_map(|l| match l.split_once('\t') {
            Some(("open", s)) if !s.is_empty() => Some(Request::Open(s.to_string())),
            Some(("select", s)) if !s.is_empty() => Some(Request::Select(s.to_string())),
            _ => None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    fn open(s: &str) -> Request {
        Request::Open(s.into())
    }

    #[test]
    fn explorer_forms() {
        assert_eq!(parse(&args(&[])), Parsed::Requests(vec![]));
        assert_eq!(parse(&args(&[r"C:\Users"])), Parsed::Requests(vec![open(r"C:\Users")]));
        assert_eq!(parse(&args(&["C:\""])), Parsed::Requests(vec![open("C:")]));
        assert_eq!(
            parse(&args(&[r"/select,C:\a b\c.txt"])),
            Parsed::Requests(vec![Request::Select(r"C:\a b\c.txt".into())])
        );
        assert_eq!(
            parse(&args(&["/select,", r"C:\a\c.txt"])),
            Parsed::Requests(vec![Request::Select(r"C:\a\c.txt".into())])
        );
        assert_eq!(parse(&args(&[r"/e,D:\x"])), Parsed::Requests(vec![open(r"D:\x")]));
        assert_eq!(parse(&args(&["/n", r"/e,D:\x"])), Parsed::Requests(vec![open(r"D:\x")]));
        assert_eq!(parse(&args(&["--new-window", "home"])), Parsed::Requests(vec![open("home")]));
    }

    #[test]
    fn left_to_explorer() {
        assert_eq!(parse(&args(&["::{20D04FE0-3AEA-1069-A2D8-08002B30309D}"])), Parsed::Requests(vec![open("This PC")]));
        assert_eq!(parse(&args(&["::{26EE0668-A00A-44D7-9371-BEB064C98683}"])), Parsed::Unsupported);
        assert_eq!(parse(&args(&["shell:Downloads"])), Parsed::Unsupported);
        assert_eq!(parse(&args(&["/e,::{645FF040-5081-101B-9F08-00AA002F954E}"])), Parsed::Unsupported);
        assert_eq!(parse(&args(&["/separate"])), Parsed::Unsupported);
    }

    #[test]
    fn round_trip() {
        let r = vec![open(r"C:\a b"), Request::Select(r"\\nas\share\f.txt".into())];
        assert_eq!(decode(&encode(&r)), r);
        assert!(decode("").is_empty());
    }
}
