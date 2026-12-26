//! Which logins belong to a page. A mistake here gives a password away, so
//! anything that is unclear does not match.

use rbw::api::UriMatchType;
use url::{Host, Url};

fn is_local(url: &Url) -> bool {
    match url.host() {
        Some(Host::Domain(name)) => name == "localhost" || name.ends_with(".localhost"),
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    }
}

/// The part of a name that one owner has, such as `example.co.uk`.
fn owner(url: &Url) -> Option<String> {
    match url.host()? {
        Host::Domain(name) => {
            let name = name.trim_end_matches('.');
            let domain = psl::domain(name.as_bytes())?;
            // Endings that are not on the list are anyone's guess.
            if !domain.suffix().is_known() {
                return None;
            }
            Some(std::str::from_utf8(domain.as_bytes()).ok()?.to_owned())
        }
        _ => None,
    }
}

fn same_host(a: &Url, b: &Url) -> bool {
    a.host().is_some()
        && a.host() == b.host()
        && a.port_or_known_default() == b.port_or_known_default()
}

/// The address of a login, which may lack its `https://`.
fn parse(saved: &str) -> Option<Url> {
    let saved = saved.trim();
    let url = if saved.contains("://") {
        Url::parse(saved)
    } else {
        Url::parse(&format!("https://{saved}"))
    };
    url.ok().filter(|u| matches!(u.scheme(), "http" | "https"))
}

pub fn matches(saved: &str, how: Option<UriMatchType>, page: &Url) -> bool {
    if !matches!(page.scheme(), "http" | "https") {
        return false;
    }
    let how = how.unwrap_or(UriMatchType::Domain);
    if matches!(how, UriMatchType::Never) {
        return false;
    }
    if matches!(how, UriMatchType::RegularExpression) {
        let whole = format!("^(?:{saved})$");
        return (page.scheme() == "https" || is_local(page))
            && regex::RegexBuilder::new(&whole)
                .case_insensitive(true)
                .build()
                .is_ok_and(|r| r.is_match(page.as_str()));
    }
    let Some(saved) = parse(saved) else {
        return false;
    };
    // Anyone on the way can read and change a page without https.
    if page.scheme() == "http" && saved.scheme() != "http" && !is_local(page) {
        return false;
    }
    match how {
        UriMatchType::Domain => {
            same_host(&saved, page)
                || owner(page).is_some_and(|o| owner(&saved).as_deref() == Some(o.as_str()))
        }
        UriMatchType::Host => same_host(&saved, page),
        UriMatchType::StartsWith => {
            same_host(&saved, page) && page.as_str().starts_with(saved.as_str())
        }
        UriMatchType::Exact => saved == *page,
        UriMatchType::RegularExpression | UriMatchType::Never => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn on(saved: &str, how: Option<UriMatchType>, page: &str) -> bool {
        matches(saved, how, &Url::parse(page).unwrap())
    }

    #[test]
    fn one_owner_shares_its_logins() {
        assert!(on(
            "https://accounts.example.com",
            None,
            "https://www.example.com/in"
        ));
        assert!(on("example.com", None, "https://example.com/"));
        assert!(on(
            "https://a.example.co.uk",
            None,
            "https://b.example.co.uk"
        ));
    }

    #[test]
    fn others_never_get_them() {
        for page in [
            "https://example.com.evil.net/",
            "https://evilexample.com/",
            "https://example.org/",
            "https://example.com@evil.net/",
            "https://evil.net/?https://example.com",
            "http://example.com/",
            "data:text/html,example.com",
            "file:///example.com",
        ] {
            assert!(!on("https://example.com", None, page), "{page}");
        }
        // Different people have these.
        assert!(!on("https://me.github.io", None, "https://you.github.io"));
        assert!(!on("https://a.co.uk", None, "https://b.co.uk"));
        assert!(!on("https://192.168.1.1", None, "https://192.168.1.2"));
        assert!(!on("", None, "https://example.com"));
        assert!(!on("com", None, "https://example.com"));
    }

    #[test]
    fn stricter_rules_are_kept() {
        let host = Some(UriMatchType::Host);
        assert!(on("https://a.example.com", host, "https://a.example.com/x"));
        assert!(!on("https://a.example.com", host, "https://b.example.com"));
        assert!(!on(
            "https://a.example.com:1",
            host,
            "https://a.example.com:2"
        ));
        let start = Some(UriMatchType::StartsWith);
        assert!(on(
            "https://example.com/a",
            start,
            "https://example.com/a/b"
        ));
        assert!(!on(
            "https://example.com",
            start,
            "https://example.com.evil.net"
        ));
        let regex = Some(UriMatchType::RegularExpression);
        assert!(on(
            r"https://example\.com/.*",
            regex,
            "https://example.com/a"
        ));
        assert!(!on(
            r"https://example\.com/",
            regex,
            "https://evil.net/?https://example.com/"
        ));
        let never = Some(UriMatchType::Never);
        assert!(!on("https://example.com", never, "https://example.com"));
    }

    #[test]
    fn this_computer_needs_no_https() {
        assert!(on("http://localhost:80", None, "http://localhost/"));
        assert!(!on("http://localhost:81", None, "http://localhost:82/"));
    }
}
