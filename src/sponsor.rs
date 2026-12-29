//! SponsorBlock: fetches crowd-sourced YouTube segment times from the
//! SponsorBlock API and hands them to the page's player helper.

use std::{
    collections::HashMap,
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use serde_json::{Value, json};

static ENABLED: AtomicBool = AtomicBool::new(true);

type Cache = HashMap<String, Value>;
fn cache() -> &'static Mutex<Cache> {
    static CACHE: OnceLock<Mutex<Cache>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn set_enabled(on: bool) {
    ENABLED.store(on, Ordering::Relaxed);
}

pub fn enabled() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

/// The categories SponsorBlock skips by default.
const CATEGORIES: &[&str] = &[
    "sponsor",
    "selfpromo",
    "interaction",
    "intro",
    "outro",
    "music_offtopic",
    "preview",
    "filler",
];

/// Start looking up a video's segments. When they are ready, they are sent to
/// the page that asked for them through the window event loop.
pub fn start(page: u64, video_id: String) {
    if !enabled() || video_id.is_empty() || video_id.len() > 32 {
        return;
    }
    if let Some(segments) = cache().lock().ok().and_then(|c| c.get(&video_id).cloned()) {
        deliver(page, &video_id, segments);
        return;
    }
    std::thread::spawn(move || {
        let Some(segments) = fetch(&video_id) else {
            return;
        };
        if let Ok(mut all) = cache().lock() {
            all.insert(video_id.clone(), segments.clone());
        }
        deliver(page, &video_id, segments);
    });
}

fn deliver(page: u64, video_id: &str, segments: Value) {
    let video = video_id.to_string();
    let _ = slint::invoke_from_event_loop(move || {
        crate::web::deliver_sponsor(page, &video, &segments);
    });
}

fn fetch(video_id: &str) -> Option<Value> {
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_millis(6000))
        .user_agent("Mozilla/5.0 (X11; Linux x86_64) breadweb/0.1")
        .build()
        .ok()?;
    let categories = serde_json::to_string(CATEGORIES).ok()?;
    let response = client
        .get("https://sponsor.ajay.app/api/skipSegments")
        .query(&[("videoID", video_id), ("categories", categories.as_str())])
        .send()
        .ok()?;
    if !response.status().is_success() {
        return None;
    }
    let body: Value = serde_json::from_str(&response.text().ok()?).ok()?;
    Some(parse(&body))
}

/// Keep only what the player needs. The API returns a flat list of segments
/// for the videoID endpoint, or videos that contain segments for hash prefix
/// lookups; accept both.
fn parse(body: &Value) -> Value {
    let mut out = Vec::new();
    let entries = body.as_array().cloned().unwrap_or_default();
    let mut push = |seg: &Value| {
        let Some(range) = seg.get("segment").and_then(|s| s.as_array()) else {
            return;
        };
        let (Some(start), Some(end)) = (
            range.first().and_then(|v| v.as_f64()),
            range.get(1).and_then(|v| v.as_f64()),
        ) else {
            return;
        };
        if end <= start {
            return;
        }
        out.push(json!({
            "category": seg.get("category").and_then(|v| v.as_str()).unwrap_or("sponsor"),
            "start": start,
            "end": end,
            "UUID": seg.get("UUID").and_then(|v| v.as_str()).unwrap_or(""),
            "actionType": seg.get("actionType").and_then(|v| v.as_str()).unwrap_or("skip"),
        }));
    };
    for entry in entries {
        if entry.get("segment").is_some() {
            push(&entry);
        } else if let Some(segments) = entry.get("segments").and_then(|s| s.as_array()) {
            for seg in segments {
                push(seg);
            }
        }
    }
    Value::Array(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn segments_are_flattened() {
        let flat = json!([
            {"category": "music_offtopic", "actionType": "skip", "segment": [0, 4.013], "UUID": "u0"},
            {"category": "sponsor", "segment": [10.0, 25.5], "UUID": "u1"},
            {"category": "intro", "segment": [5.0, 5.0], "UUID": "bad"}
        ]);
        let list = parse(&flat);
        let list = list.as_array().unwrap();
        assert_eq!(list.len(), 2);
        assert_eq!(list[0]["category"], "music_offtopic");
        assert_eq!(list[0]["end"], 4.013);
        assert_eq!(list[1]["category"], "sponsor");
        assert_eq!(list[1]["start"], 10.0);
        assert_eq!(list[1]["end"], 25.5);
        let grouped = json!([
            {"videoID": "abc", "segments": [
                {"category": "outro", "segment": [100, 120]}
            ]}
        ]);
        let list = parse(&grouped);
        assert_eq!(list.as_array().unwrap().len(), 1);
        assert_eq!(list.as_array().unwrap()[0]["category"], "outro");
        assert_eq!(parse(&json!([])).as_array().unwrap().len(), 0);
    }
}
