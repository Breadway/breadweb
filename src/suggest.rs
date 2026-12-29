//! Suggestions from the search engine, fetched without blocking the window.

use std::{
    collections::HashMap,
    sync::{Mutex, OnceLock},
    time::Duration,
};

use serde_json::Value;

fn results() -> &'static Mutex<HashMap<u64, Vec<String>>> {
    static RESULTS: OnceLock<Mutex<HashMap<u64, Vec<String>>>> = OnceLock::new();
    RESULTS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn client() -> Option<&'static reqwest::blocking::Client> {
    static CLIENT: OnceLock<Option<reqwest::blocking::Client>> = OnceLock::new();
    CLIENT
        .get_or_init(|| {
            reqwest::blocking::Client::builder()
                .timeout(Duration::from_millis(1600))
                .user_agent(
                    "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130 Safari/537.36",
                )
                .build()
                .ok()
        })
        .as_ref()
}

pub fn start(turn: u64, query: String) {
    std::thread::spawn(move || {
        let list = fetch(&query).unwrap_or_default();
        results().lock().unwrap().insert(turn, list);
        let _ = slint::invoke_from_event_loop(|| {});
    });
}

pub fn take() -> Vec<(u64, Vec<String>)> {
    let mut all = results().lock().unwrap();
    all.drain().collect()
}

fn fetch(query: &str) -> Option<Vec<String>> {
    if query.trim().is_empty() {
        return Some(Vec::new());
    }
    let endpoint = match std::env::var("BREADWEB_SUGGEST_URL") {
        Ok(base) => format!("{}{}", base, crate::words::query_part(query)),
        Err(_) => crate::words::suggest_url(query),
    };
    let res = client()?.get(endpoint).send().ok()?;
    if !res.status().is_success() {
        return None;
    }
    parse(&res.text().ok()?)
}

fn parse(body: &str) -> Option<Vec<String>> {
    let value: Value = serde_json::from_str(body).ok()?;
    let list = value.get(1)?.as_array()?;
    Some(
        list.iter()
            .filter_map(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .take(6)
            .map(str::to_owned)
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn google_suggestions_are_read() {
        let body = r#"["brea",["breaking news","breakfast","brea","","bread"],[]]"#;
        assert_eq!(
            parse(body),
            Some(vec![
                "breaking news".into(),
                "breakfast".into(),
                "brea".into(),
                "bread".into()
            ])
        );
        assert_eq!(parse("not json"), None);
    }
}
