//! Link rules for the terminal pane.
//!
//! The module holds the rules for hyperlinks and file drops. It has no UI
//! state and no terminal access, so every rule can be tested on its own.
//! The terminal only opens a destination that the user can read, so the
//! rules keep the destination text unchanged and refuse anything that
//! could hide its real target.

use regex::Regex;
use std::{
    io,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::LazyLock,
};

/// The schemes that the terminal may open.
const SCHEMES: [&str; 3] = ["http", "https", "mailto"];

/// The longest destination that the terminal accepts.
const MAX_URI: usize = 2048;

/// The characters that close a sentence instead of a link.
const TRAILING: [char; 10] = ['.', ',', ';', ':', '!', '?', ')', ']', '}', '>'];

/// Matches a plain text link that starts at a word boundary.
static TEXT_LINK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)\b(?:https?://|mailto:)[^\s<>"'`]+"#).expect("the text link pattern is valid")
});

/// One link in a row of terminal text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Link {
    /// First character of the link.
    pub start: usize,
    /// Last character of the link, exclusive.
    pub end: usize,
    /// The destination that the link opens.
    pub uri: String,
}

/// Returns the destination when the scheme is allowed and the destination
/// is well formed.
///
/// None means that the terminal refuses the link. The returned text is
/// the real destination, so the user sees what the terminal opens.
pub fn destination(uri: &str) -> Option<&str> {
    let uri = uri.trim();
    if uri.is_empty() || uri.len() > MAX_URI {
        return None;
    }
    // A space or a control character can hide the real target from the
    // reader, so the terminal refuses the destination.
    if uri.chars().any(|c| c.is_control() || c == ' ') {
        return None;
    }
    let (scheme, rest) = uri.split_once(':')?;
    let scheme = scheme.to_ascii_lowercase();
    if !SCHEMES.contains(&scheme.as_str()) {
        return None;
    }
    match scheme.as_str() {
        "http" | "https" => {
            let authority = rest.strip_prefix("//")?;
            let host = authority.split(['/', '?', '#']).next()?;
            if !valid_host(host) {
                return None;
            }
        }
        "mailto" => {
            let address = rest.split(['?', '#']).next().unwrap_or(rest);
            let (local, host) = address.split_once('@')?;
            if local.is_empty() || !valid_host(host) {
                return None;
            }
        }
        _ => return None,
    }
    Some(uri)
}

/// Returns true when a host name is well formed.
fn valid_host(host: &str) -> bool {
    !host.is_empty()
        && !host.starts_with('.')
        && !host.ends_with('.')
        && !host.contains("..")
        && host.chars().all(|c| {
            c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | ':' | '[' | ']' | '%')
        })
}

/// Finds the plain text links in one row of text.
///
/// The result holds the character range of every link and its destination.
/// A destination that the terminal refuses is dropped.
pub fn detect(text: &str) -> Vec<Link> {
    let mut links = Vec::new();
    for found in TEXT_LINK.find_iter(text) {
        let mut end = found.end();
        // A sentence can end with a link. The punctuation is not part of
        // the destination.
        while end > found.start() {
            let last = text[..end].chars().next_back().unwrap_or_default();
            if !TRAILING.contains(&last) {
                break;
            }
            end -= last.len_utf8();
        }
        if end == found.start() {
            continue;
        }
        let Some(uri) = destination(&text[found.start()..end]) else {
            continue;
        };
        links.push(Link {
            start: found.start(),
            end,
            uri: uri.to_owned(),
        });
    }
    links
}

/// Quotes a path as one literal argument for a POSIX shell.
///
/// The result never runs a command. A single quote in the path ends the
/// quoted text and starts a new quoted text.
pub fn quote_path(path: &Path) -> String {
    let text = path.to_string_lossy();
    let mut quoted = String::with_capacity(text.len() + 2);
    quoted.push('\'');
    for character in text.chars() {
        if character == '\'' {
            quoted.push_str("'\\''");
        } else {
            quoted.push(character);
        }
    }
    quoted.push('\'');
    quoted
}

/// Quotes every path and joins the results with one space.
pub fn quote_paths(paths: &[PathBuf]) -> String {
    let mut quoted = String::new();
    for path in paths {
        if !quoted.is_empty() {
            quoted.push(' ');
        }
        quoted.push_str(&quote_path(path));
    }
    quoted
}

/// Returns the text for a file drop.
///
/// None means that the drop is not allowed. A remote session refuses a
/// local path, because the path does not name a file on the remote
/// host. A drop without a path has no text either.
pub fn drop_text(paths: &[PathBuf], local: bool) -> Option<String> {
    if !local || paths.is_empty() {
        return None;
    }
    Some(quote_paths(paths))
}

/// Returns true when the text holds a control character or a line break.
///
/// The terminal previews such text before it reaches the shell, because
/// a program that reads raw input can act on it.
pub fn dangerous(text: &str) -> bool {
    text.chars().any(|c| c.is_control() && c != '\t')
}

/// Opens a destination with the desktop opener.
///
/// The destination is checked again before the opener starts. The opener
/// receives one argument, so no shell can run it.
pub fn open(uri: &str) -> io::Result<()> {
    let uri =
        destination(uri).ok_or_else(|| io::Error::other("The link destination is not allowed."))?;
    let mut child = Command::new("xdg-open")
        .arg(uri)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    child.wait()?;
    Ok(())
}

/// Shows the control characters of a text preview.
///
/// A preview must show what the terminal inserts, so a line break or an
/// escape character appears as text instead of acting on the display.
pub fn preview(text: &str) -> String {
    let mut shown = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '\n' => shown.push_str("\\n"),
            '\r' => shown.push_str("\\r"),
            '\t' => shown.push_str("\\t"),
            '\u{1b}' => shown.push_str("\\e"),
            c if c.is_control() => shown.push_str(&format!("\\x{:02x}", c as u32)),
            c => shown.push(c),
        }
    }
    shown
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allowed_schemes_are_accepted() {
        assert_eq!(
            destination("https://example.com/a?b=c#d"),
            Some("https://example.com/a?b=c#d")
        );
        assert_eq!(
            destination("http://example.com:8080/x"),
            Some("http://example.com:8080/x")
        );
        assert_eq!(
            destination("mailto:user@example.com"),
            Some("mailto:user@example.com")
        );
        assert_eq!(
            destination("  https://example.com  "),
            Some("https://example.com")
        );
    }

    #[test]
    fn other_schemes_and_malformed_destinations_are_refused() {
        assert_eq!(destination("file:///etc/passwd"), None);
        assert_eq!(destination("javascript:alert(1)"), None);
        assert_eq!(destination("data:text/html,<script>"), None);
        assert_eq!(destination("https://"), None);
        assert_eq!(destination("https:// example.com"), None);
        assert_eq!(destination("https://example.com/\u{1b}"), None);
        assert_eq!(destination("mailto:"), None);
        assert_eq!(destination("mailto:user@"), None);
        assert_eq!(destination("example.com"), None);
        assert_eq!(destination(""), None);
        assert_eq!(destination(&"h".repeat(MAX_URI + 1)), None);
    }

    #[test]
    fn text_links_are_found_and_trimmed() {
        let text = "see https://example.com/docs, or write mailto:me@example.com.";
        let links = detect(text);
        assert_eq!(links.len(), 2);
        assert_eq!(links[0].uri, "https://example.com/docs");
        assert_eq!(
            &text[links[0].start..links[0].end],
            "https://example.com/docs"
        );
        assert_eq!(links[1].uri, "mailto:me@example.com");
        assert_eq!(&text[links[1].start..links[1].end], "mailto:me@example.com");
    }

    #[test]
    fn refused_text_links_are_dropped() {
        assert!(detect("javascript:alert(1)").is_empty());
        assert!(detect("file:///etc/passwd").is_empty());
        assert!(detect("http://").is_empty());
        assert!(detect("plain text").is_empty());
    }

    #[test]
    fn paths_are_quoted_as_literal_arguments() {
        assert_eq!(quote_path(Path::new("/tmp/a b")), "'/tmp/a b'");
        assert_eq!(quote_path(Path::new("/tmp/it's")), "'/tmp/it'\\''s'");
        assert_eq!(
            quote_paths(&[PathBuf::from("/tmp/a"), PathBuf::from("/tmp/b c")]),
            "'/tmp/a' '/tmp/b c'"
        );
    }

    #[test]
    fn a_remote_session_refuses_a_file_drop() {
        let files = [PathBuf::from("/tmp/a")];
        assert_eq!(drop_text(&files, false), None);
        assert_eq!(drop_text(&files, true), Some("'/tmp/a'".to_owned()));
        assert_eq!(drop_text(&[], true), None);
    }

    #[test]
    fn control_characters_make_text_dangerous() {
        assert!(dangerous("a\nb"));
        assert!(dangerous("a\u{1b}b"));
        assert!(!dangerous("a\tb"));
        assert!(!dangerous("plain"));
    }

    #[test]
    fn previews_show_control_characters_as_text() {
        assert_eq!(preview("a\nb"), "a\\nb");
        assert_eq!(preview("a\u{1b}b"), "a\\eb");
        assert_eq!(preview("plain"), "plain");
    }
}
