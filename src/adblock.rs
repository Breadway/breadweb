//! The ad blocker add-on. Uses Brave's adblock engine with uBlock Origin's
//! standard filter lists, cached in the profile so blocking works offline.

use std::{
    fs,
    path::{Path, PathBuf},
    sync::{
        OnceLock, RwLock,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, SystemTime},
};

use adblock::{
    Engine,
    lists::{FilterSet, ParseOptions},
    request::Request,
};
use cef::ResourceType;

/// Lists that uBlock Origin uses by default, plus the uBO cookie list.
const LISTS: &[(&str, &str)] = &[
    (
        "ublock-filters.txt",
        "https://raw.githubusercontent.com/uBlockOrigin/uAssets/master/filters/filters.txt",
    ),
    (
        "ublock-privacy.txt",
        "https://raw.githubusercontent.com/uBlockOrigin/uAssets/master/filters/privacy.txt",
    ),
    (
        "ublock-badware.txt",
        "https://raw.githubusercontent.com/uBlockOrigin/uAssets/master/filters/badware.txt",
    ),
    (
        "ublock-annoyances.txt",
        "https://raw.githubusercontent.com/uBlockOrigin/uAssets/master/filters/annoyances.txt",
    ),
    ("easylist.txt", "https://easylist.to/easylist/easylist.txt"),
    (
        "easyprivacy.txt",
        "https://easylist.to/easylist/easyprivacy.txt",
    ),
    (
        "easycookie.txt",
        "https://secure.fanboy.co.nz/fanboy-cookiemonster.txt",
    ),
    (
        "peter-lowe.txt",
        "https://pgl.yoyo.org/adservers/serverlist.php?hostformat=adblockplus&showintro=0&mimetype=plaintext",
    ),
    ("urlhaus.txt", "https://urlhaus.abuse.ch/downloads/adblock/"),
];

/// Starter rules so the add-on protects from the first frame, before the full
/// lists have been fetched, and in offline installs.
const BUNDLED: &str = r#"[Adblock Plus 2.0]
! Title: Breadweb starter filters
||doubleclick.net^
||googlesyndication.com^
||googleadservices.com^
||google-analytics.com^
||googletagmanager.com^
||googletagservices.com^
||adservice.google.com^
||pagead2.googlesyndication.com^
||ads.yahoo.com^
||amazon-adsystem.com^
||taboola.com^
||outbrain.com^
||criteo.com^
||scorecardresearch.com^
||quantserve.com^
||hotjar.com^
||mixpanel.com^
||segment.io^
||facebook.com/tr^
||connect.facebook.net/en_US/fbevents.js
||analytics.twitter.com^
||ads-twitter.com^
||bat.bing.com^
||clarity.ms^
||adsrvr.org^
||adnxs.com^
||rubiconproject.com^
||pubmatic.com^
||openx.net^
||casalemedia.com^
||3lift.com^
||sharethrough.com^
||teads.tv^
||yieldmo.com^
||adroll.com^
||bidswitch.net^
||smartadserver.com^
||flashtalking.com^
||moatads.com^
||omtrdc.net^
||demdex.net^
||everesttech.net^
||advertising.com^
||atwola.com^
||yieldmanager.com^
||googleads.g.doubleclick.net^
||static.doubleclick.net^
||ad.doubleclick.net^
||youtube.com/pagead/
||www.youtube.com/pagead/
||youtube-nocookie.com/pagead/
||youtube.com/api/stats/ads
||youtube.com/get_midroll_info
||youtube.com/ptracking
||youtubei/v1/player/ad_break
||youtube.com/youtubei/v1/log_event
"#;

struct Slot {
    engine: Engine,
}

static ENGINE: OnceLock<RwLock<Slot>> = OnceLock::new();
static PROFILE: OnceLock<PathBuf> = OnceLock::new();
static ENABLED: AtomicBool = AtomicBool::new(true);
static DNT: AtomicBool = AtomicBool::new(true);

fn cache_dir(profile: &Path) -> PathBuf {
    profile.join("adblock")
}

fn make_bundled() -> Slot {
    let mut set = FilterSet::new(false);
    set.add_filter_list(BUNDLED.to_owned(), ParseOptions::default());
    Slot {
        engine: Engine::new_with_filter_set(set),
    }
}

fn make_engine(profile: &Path) -> Slot {
    let mut set = FilterSet::new(false);
    set.add_filter_list(BUNDLED.to_owned(), ParseOptions::default());
    let dir = cache_dir(profile);
    if let Ok(entries) = fs::read_dir(&dir) {
        let mut files: Vec<PathBuf> = entries
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().is_some_and(|ext| ext == "txt"))
            .collect();
        files.sort();
        for file in files {
            if let Ok(text) = fs::read_to_string(&file)
                && text.len() > 16
            {
                set.add_filter_list(text, ParseOptions::default());
            }
        }
    }
    Slot {
        engine: Engine::new_with_filter_set(set),
    }
}

fn store(slot: Slot) {
    if let Some(existing) = ENGINE.get() {
        match existing.write() {
            Ok(mut guard) => *guard = slot,
            Err(poisoned) => *poisoned.into_inner() = slot,
        }
    } else {
        let _ = ENGINE.set(RwLock::new(slot));
    }
}

/// The profile whose cached lists are used when the add-on is switched on later.
pub fn set_profile(profile: &Path) {
    let _ = PROFILE.set(profile.to_path_buf());
}

/// Install bundled rules now, then parse cached lists and fetch missing or old
/// ones on a background thread without holding up the first paint.
pub fn init(profile: &Path) {
    let dir = cache_dir(profile);
    let _ = fs::create_dir_all(&dir);
    store(make_bundled());
    let profile = profile.to_path_buf();
    std::thread::spawn(move || {
        store(make_engine(&profile));
        if std::env::var_os("BREADWEB_ADBLOCK_OFFLINE").is_some() {
            return;
        }
        let dir = cache_dir(&profile);
        let missing: Vec<(String, String)> = LISTS
            .iter()
            .filter(|(name, _)| {
                let path = dir.join(name);
                let ok = fs::metadata(&path)
                    .and_then(|m| m.modified())
                    .ok()
                    .and_then(|t| SystemTime::now().duration_since(t).ok())
                    .is_some_and(|age| age < Duration::from_secs(24 * 3600));
                !ok
            })
            .map(|(name, url)| (name.to_string(), url.to_string()))
            .collect();
        if missing.is_empty() {
            return;
        }
        let client = reqwest::blocking::Client::builder()
            .timeout(Duration::from_secs(25))
            .user_agent("Mozilla/5.0 (X11; Linux x86_64) Breadweb/0.1")
            .build();
        let Ok(client) = client else { return };
        let mut changed = false;
        for (name, url) in missing {
            let Ok(response) = client.get(&url).send() else {
                continue;
            };
            if !response.status().is_success() {
                continue;
            }
            let Ok(text) = response.text() else {
                continue;
            };
            if text.len() < 64 {
                continue;
            }
            let path = cache_dir(&profile).join(&name);
            let new = path.with_extension("new");
            if fs::write(&new, text).is_ok() && fs::rename(&new, &path).is_ok() {
                changed = true;
            }
        }
        if changed {
            store(make_engine(&profile));
        }
    });
}

pub fn set_enabled(on: bool) {
    ENABLED.store(on, Ordering::Relaxed);
    if on
        && ENGINE.get().is_none()
        && let Some(profile) = PROFILE.get()
    {
        init(profile);
    }
}

pub fn enabled() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

/// Sites where nothing is blocked, by host.
static ALLOWED: RwLock<Vec<String>> = RwLock::new(Vec::new());

pub fn set_allowed(sites: Vec<String>) {
    if let Ok(mut allowed) = ALLOWED.write() {
        *allowed = sites;
    }
}

pub fn allowed() -> Vec<String> {
    ALLOWED.read().map(|a| a.clone()).unwrap_or_default()
}

/// Whether ads are blocked on the page at this address.
pub fn active(page: &str) -> bool {
    let host = host(page);
    let allowed = ALLOWED
        .read()
        .is_ok_and(|a| a.iter().any(|site| site == host));
    enabled() && !allowed
}

/// The host of an address, without a `www.` before it.
pub fn host(address: &str) -> &str {
    let rest = address.split_once("://").map_or("", |(_, rest)| rest);
    let host = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    let host = host.rsplit_once('@').map_or(host, |(_, host)| host);
    let host = host.split(':').next().unwrap_or(host);
    host.strip_prefix("www.").unwrap_or(host)
}

/// A stylesheet that hides the ads of a page, from the names of its classes
/// (`.name`) and ids (`#name`). The rules of the site itself come once.
pub fn hiding(page: &str, names: &[String], first: bool) -> String {
    if !active(page) {
        return String::new();
    }
    let Some(slot) = ENGINE.get() else {
        return String::new();
    };
    let slot = slot.read().unwrap_or_else(|broken| broken.into_inner());
    let site = slot.engine.url_cosmetic_resources(page);
    let mut all = Vec::new();
    if !site.generichide {
        let classes = names.iter().filter_map(|n| n.strip_prefix('.'));
        let ids = names.iter().filter_map(|n| n.strip_prefix('#'));
        all = slot
            .engine
            .hidden_class_id_selectors(classes, ids, &site.exceptions);
    }
    if first {
        all.extend(site.hide_selectors);
    }
    // One at a time, as a browser drops a whole rule for one odd selector.
    let rules = all.iter().filter(|s| !s.contains(['{', '}']));
    rules
        .map(|s| format!("{s}{{display:none!important}}\n"))
        .collect()
}

pub fn set_dnt(on: bool) {
    DNT.store(on, Ordering::Relaxed);
}

pub fn dnt() -> bool {
    DNT.load(Ordering::Relaxed)
}

/// The filter type name that the adblock engine expects for a CEF resource.
pub fn kind(resource: ResourceType) -> &'static str {
    if resource == ResourceType::MAIN_FRAME {
        "document"
    } else if resource == ResourceType::SUB_FRAME {
        "subdocument"
    } else if resource == ResourceType::STYLESHEET {
        "stylesheet"
    } else if resource == ResourceType::SCRIPT {
        "script"
    } else if resource == ResourceType::IMAGE {
        "image"
    } else if resource == ResourceType::FONT_RESOURCE {
        "font"
    } else if resource == ResourceType::MEDIA {
        "media"
    } else if resource == ResourceType::XHR {
        "xmlhttprequest"
    } else if resource == ResourceType::PING {
        "ping"
    } else if resource == ResourceType::OBJECT {
        "object"
    } else {
        "other"
    }
}

/// `page` is the one in the tab, and `source` the frame that asks.
pub fn should_block(page: &str, url: &str, source: &str, method: &str, resource: &str) -> bool {
    if !active(page) {
        return false;
    }
    let Some(slot) = ENGINE.get() else {
        return false;
    };
    let Ok(request) = Request::new(url, source, resource, method) else {
        return false;
    };
    let blocked = match slot.read() {
        Ok(guard) => guard.engine.check_network_request(&request).should_block(),
        Err(poisoned) => poisoned
            .into_inner()
            .engine
            .check_network_request(&request)
            .should_block(),
    };
    if blocked && std::env::var_os("BREADWEB_ADBLOCK_LOG").is_some() {
        eprintln!("breadweb: adblock [{resource}] {url}");
    }
    blocked
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    const PAGE: &str = "https://www.example.com/a";
    /// The engine is shared, so its tests take turns.
    static TURN: Mutex<()> = Mutex::new(());

    fn temp(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("breadweb-adblock-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("adblock")).unwrap();
        dir
    }

    #[test]
    fn bundled_rules_block_ads_and_allow_content() {
        let _turn = TURN.lock();
        let dir = temp("rules");
        store(make_engine(&dir));
        set_enabled(true);
        assert!(should_block(
            PAGE,
            "https://pagead2.googlesyndication.com/pagead/js/adsbygoogle.js",
            "https://example.com/",
            "GET",
            "script"
        ));
        assert!(should_block(
            PAGE,
            "https://www.google-analytics.com/analytics.js",
            "https://example.com/",
            "GET",
            "script"
        ));
        assert!(!should_block(
            PAGE,
            "https://example.com/main.js",
            "https://example.com/",
            "GET",
            "script"
        ));
        set_enabled(false);
        assert!(!should_block(
            PAGE,
            "https://www.google-analytics.com/analytics.js",
            "https://example.com/",
            "GET",
            "script"
        ));
        set_enabled(true);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn cached_lists_are_loaded() {
        let _turn = TURN.lock();
        let dir = temp("cache");
        fs::write(
            dir.join("adblock/test.txt"),
            "! Title: test\n||example.com/blocked.js$script\n",
        )
        .unwrap();
        store(make_engine(&dir));
        set_enabled(true);
        assert!(should_block(
            PAGE,
            "https://example.com/blocked.js",
            "https://news.test/",
            "GET",
            "script"
        ));
        assert!(!should_block(
            PAGE,
            "https://example.com/blocked.js",
            "https://news.test/",
            "GET",
            "image"
        ));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn empty_boxes_are_hidden_but_not_on_allowed_sites() {
        let _turn = TURN.lock();
        let dir = temp("hide");
        let list = "##.ad-box\n##.odd{}\nexample.com##.promo\nother.com##.else\n||ads.test^\n";
        fs::write(dir.join("adblock/test.txt"), list).unwrap();
        store(make_engine(&dir));
        set_enabled(true);
        let names = [".ad-box".to_owned(), "#main".to_owned()];
        let css = hiding(PAGE, &names, true);
        assert!(css.contains(".ad-box{") && css.contains(".promo{"), "{css}");
        assert!(!css.contains(".else") && !css.contains("main"), "{css}");
        assert!(!hiding(PAGE, &names, false).contains(".promo"));
        let ad = |page| should_block(page, "https://ads.test/a.js", page, "GET", "script");
        assert!(ad(PAGE));
        set_allowed(vec!["example.com".into()]);
        assert!(!ad(PAGE) && hiding(PAGE, &names, true).is_empty());
        assert!(ad("https://other.com/"));
        set_allowed(Vec::new());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn hosts_are_found() {
        assert_eq!(host("https://me:x@www.a.test:80/b?c"), "a.test");
        assert_eq!(host("about:blank"), "");
    }

    #[test]
    fn resources_have_the_names_that_lists_use() {
        assert_eq!(kind(ResourceType::MAIN_FRAME), "document");
        assert_eq!(kind(ResourceType::SCRIPT), "script");
        assert_eq!(kind(ResourceType::XHR), "xmlhttprequest");
    }
}
