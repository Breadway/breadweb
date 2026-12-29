//! What the user types: shortcuts, and addresses or searches.

use std::sync::atomic::{AtomicUsize, Ordering};

use slint::platform::Key;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Action {
    NewTab,
    CloseTab,
    ReopenTab,
    /// This many tabs along.
    Along(i32),
    /// The tab at this place, or the last one.
    Tab(usize),
    LastTab,
    Pin,
    Address,
    Reload,
    ReloadHard,
    Stop,
    OpenFile,
    Back,
    Forward,
    Space(usize),
    PreviousSpace,
    NextSpace,
    NewSpace,
    EditSpace,
    Sidebar,
    Find,
    /// The next match, or the one before.
    FindNext(bool),
    /// Bigger, smaller, or back to normal at 0.
    Zoom(i32),
    Fullscreen,
    Passwords,
    History,
    Bookmarks,
    BookmarkPage,
    PrivateSpace,
    AdsHere,
    Downloads,
    Settings,
    Print,
    Reader,
    SavePage,
    /// Keep the page, or what is selected on it, as a note.
    Note,
}

pub fn shortcut(text: &str, shift: bool, control: bool, alt: bool) -> Option<Action> {
    let c = text.chars().next()?.to_ascii_lowercase();
    let is = |key: Key| c == char::from(key);
    if is(Key::F5) {
        return Some(if shift {
            Action::ReloadHard
        } else {
            Action::Reload
        });
    }
    if is(Key::F11) {
        return Some(Action::Fullscreen);
    }
    if is(Key::F3) {
        return Some(Action::FindNext(!shift));
    }
    match (control, alt, shift) {
        (true, false, _) if is(Key::Backtab) => Some(Action::Along(-1)),
        (false, false, false) if is(Key::F9) => Some(Action::Reader),
        (true, false, _) if is(Key::Tab) => Some(Action::Along(if shift { -1 } else { 1 })),
        (true, false, _) if matches!(c, '=' | '+') => Some(Action::Zoom(1)),
        (true, false, _) if matches!(c, '-' | '_') => Some(Action::Zoom(-1)),
        (true, false, _) if c == 'g' => Some(Action::FindNext(!shift)),
        (true, false, true) if c == 'l' => Some(Action::Passwords),
        (true, false, true) if c == 'r' => Some(Action::ReloadHard),
        (true, false, true) if c == 't' => Some(Action::ReopenTab),
        (true, false, true) if c == 'n' => Some(Action::PrivateSpace),
        (true, false, true) if c == 'u' => Some(Action::Note),
        (true, false, true) if c == 'b' => Some(Action::AdsHere),
        (true, false, true) if c == 'd' => Some(Action::BookmarkPage),
        (true, false, true) if c == 'o' => Some(Action::Bookmarks),
        (true, false, false) => match c {
            't' => Some(Action::NewTab),
            'w' => Some(Action::CloseTab),
            'o' => Some(Action::OpenFile),
            'd' => Some(Action::Pin),
            'l' => Some(Action::Address),
            'r' => Some(Action::Reload),
            'f' => Some(Action::Find),
            'h' => Some(Action::History),
            'j' => Some(Action::Downloads),
            'p' => Some(Action::Print),
            's' => Some(Action::SavePage),
            ',' => Some(Action::Settings),
            '0' => Some(Action::Zoom(0)),
            '1'..='8' => Some(Action::Tab(c as usize - '1' as usize)),
            '9' => Some(Action::LastTab),
            _ => None,
        },
        (false, true, false) if is(Key::LeftArrow) => Some(Action::Back),
        (false, true, false) if is(Key::RightArrow) => Some(Action::Forward),
        (false, true, false) if is(Key::PageUp) => Some(Action::PreviousSpace),
        (false, true, false) if is(Key::PageDown) => Some(Action::NextSpace),
        (false, true, false) => match c {
            '1'..='9' => Some(Action::Space(c as usize - '1' as usize)),
            'n' => Some(Action::NewSpace),
            'e' => Some(Action::EditSpace),
            'b' => Some(Action::Sidebar),
            _ => None,
        },
        _ => None,
    }
}

/// The address that was typed, if it is one.
fn address(text: &str) -> Option<String> {
    if text.contains(char::is_whitespace) {
        return None;
    }
    if text.contains("://") || text == "about:blank" {
        return Some(text.into());
    }
    if text.contains(['@', '\'', '"', '(', ')']) {
        return None;
    }
    let parsed = url::Url::parse(&format!("https://{text}")).ok()?;
    let authority = text.split(['/', '?', '#']).next().unwrap_or(text);
    let host_part = authority.split(':').next().unwrap_or(authority);
    let scheme = match parsed.host()? {
        url::Host::Ipv4(_) => {
            if host_part.split('.').count() != 4
                || !host_part
                    .split('.')
                    .all(|part| !part.is_empty() && part.chars().all(|c| c.is_ascii_digit()))
            {
                return None;
            }
            "http"
        }
        url::Host::Ipv6(_) => "http",
        url::Host::Domain(domain) => {
            if domain == "localhost" {
                "http"
            } else {
                let (_, end) = domain.rsplit_once('.')?;
                let valid = end.len() >= 2
                    && (end.chars().all(char::is_alphabetic)
                        || end.starts_with("xn--")
                            && end[4..].len() >= 2
                            && end[4..]
                                .chars()
                                .all(|c| c.is_ascii_alphanumeric() || c == '-'));
                if !valid {
                    return None;
                }
                "https"
            }
        }
    };
    Some(format!("{scheme}://{text}"))
}

/// Where to go for what was typed, and whether that is a search.
pub fn target(text: &str) -> Option<(String, bool)> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    if let Some(url) = address(text) {
        return Some((url, false));
    }
    Some((search_url(text), true))
}

pub(crate) fn query_part(text: &str) -> String {
    text.trim()
        .bytes()
        .map(|b| match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                char::from(b).to_string()
            }
            b => format!("%{b:02X}"),
        })
        .collect()
}

pub struct Engine {
    pub name: &'static str,
    page: &'static str,
    /// Where suggestions come from.
    pub suggest: &'static str,
}

pub const ENGINES: [Engine; 4] = [
    Engine {
        name: "Google",
        page: "https://www.google.com/search?q=",
        suggest: "https://suggestqueries.google.com/complete/search?client=firefox&hl=en&q=",
    },
    Engine {
        name: "DuckDuckGo",
        page: "https://duckduckgo.com/?q=",
        suggest: "https://duckduckgo.com/ac/?type=list&q=",
    },
    Engine {
        name: "Brave",
        page: "https://search.brave.com/search?q=",
        suggest: "https://search.brave.com/api/suggest?q=",
    },
    Engine {
        name: "Ecosia",
        page: "https://www.ecosia.org/search?q=",
        suggest: "https://ac.ecosia.org/autocomplete?type=list&q=",
    },
];

static ENGINE: AtomicUsize = AtomicUsize::new(0);

pub fn engine() -> &'static Engine {
    &ENGINES[ENGINE.load(Ordering::Relaxed)]
}

pub fn set_engine(name: &str) {
    let at = ENGINES.iter().position(|e| e.name == name);
    ENGINE.store(at.unwrap_or(0), Ordering::Relaxed);
}

/// The search page for a query.
pub fn search_url(query: &str) -> String {
    format!("{}{}", engine().page, query_part(query))
}

pub fn suggest_url(query: &str) -> String {
    format!("{}{}", engine().suggest, query_part(query))
}

/// The query searched for, if this is the address of a search.
pub fn searched(url: &str) -> Option<String> {
    let (page, query) = url.split_once('?')?;
    let known = |e: &Engine| e.page.split('?').next() == Some(page);
    if !ENGINES.iter().any(known) {
        return None;
    }
    let raw = query.split('&').find_map(|part| part.strip_prefix("q="))?;
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' if i + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).ok()?;
                out.push(u8::from_str_radix(hex, 16).ok()?);
                i += 3;
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            other => {
                out.push(other);
                i += 1;
            }
        }
    }
    String::from_utf8(out).ok().filter(|s| !s.trim().is_empty())
}

/// An address without the parts that nobody reads.
pub fn short(url: &str) -> &str {
    let url = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .unwrap_or(url);
    url.strip_prefix("www.")
        .unwrap_or(url)
        .trim_end_matches('/')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_are_opened() {
        for (typed, url) in [
            ("bos.breadway.dev", "https://bos.breadway.dev"),
            (" example.com/a?b=c ", "https://example.com/a?b=c"),
            ("example.com:8080/x", "https://example.com:8080/x"),
            ("localhost:3000", "http://localhost:3000"),
            ("192.168.1.102:80", "http://192.168.1.102:80"),
            ("file:///tmp/a.html", "file:///tmp/a.html"),
            ("[::1]:8080/path", "http://[::1]:8080/path"),
            ("[2001:db8::1]", "http://[2001:db8::1]"),
            ("example.xn--p1ai", "https://example.xn--p1ai"),
            ("bücher.de", "https://bücher.de"),
        ] {
            assert_eq!(target(typed), Some((url.into(), false)), "{typed}");
        }
    }

    #[test]
    fn a_search_can_be_read_back() {
        let url = search_url("bread & butter 1.5");
        assert_eq!(
            url,
            "https://www.google.com/search?q=bread%20%26%20butter%201.5"
        );
        assert_eq!(searched(&url).as_deref(), Some("bread & butter 1.5"));
        let other = searched("https://duckduckgo.com/?q=rye+loaf");
        assert_eq!(other.as_deref(), Some("rye loaf"));
        assert_eq!(searched("https://example.com/?q=x"), None);
        assert_eq!(searched("https://example.com/"), None);
    }

    #[test]
    fn everything_else_is_searched_for() {
        for (typed, query) in [
            ("bread", "bread"),
            ("what is 1.5", "what%20is%201.5"),
            ("1.5", "1.5"),
            ("c++ & é", "c%2B%2B%20%26%20%C3%A9"),
            ("javascript:alert(1)", "javascript%3Aalert%281%29"),
        ] {
            let url = format!("https://www.google.com/search?q={query}");
            assert_eq!(target(typed), Some((url, true)), "{typed}");
        }
        assert_eq!(target("  "), None);
    }

    #[test]
    fn shortcuts_need_exactly_their_keys() {
        let tab = char::from(Key::Tab).to_string();
        assert_eq!(shortcut("t", false, true, false), Some(Action::NewTab));
        assert_eq!(shortcut("T", true, true, false), Some(Action::ReopenTab));
        assert_eq!(shortcut("t", false, false, false), None);
        assert_eq!(shortcut("t", false, true, true), None);
        assert_eq!(shortcut("2", false, false, true), Some(Action::Space(1)));
        assert_eq!(shortcut("c", false, true, false), None);
        assert_eq!(shortcut("+", true, true, false), Some(Action::Zoom(1)));
        assert_eq!(shortcut("0", false, true, false), Some(Action::Zoom(0)));
        assert_eq!(
            shortcut("G", true, true, false),
            Some(Action::FindNext(false))
        );
        assert_eq!(shortcut(&tab, true, true, false), Some(Action::Along(-1)));
        assert_eq!(shortcut(&tab, false, false, false), None);
        assert_eq!(shortcut("o", false, true, false), Some(Action::OpenFile));
        assert_eq!(shortcut("R", true, true, false), Some(Action::ReloadHard));
    }
}
