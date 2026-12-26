//! Favicons fetched for the sidebar and kept in memory.

use std::{
    collections::HashMap,
    sync::{Mutex, OnceLock},
    time::Duration,
};

pub struct Icon {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

fn done() -> &'static Mutex<HashMap<String, Option<Icon>>> {
    static DONE: OnceLock<Mutex<HashMap<String, Option<Icon>>>> = OnceLock::new();
    DONE.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn start(url: String) {
    std::thread::spawn(move || {
        let icon = fetch(&url);
        done().lock().unwrap().insert(url, icon);
        let _ = slint::invoke_from_event_loop(|| {});
    });
}

pub fn take() -> Vec<(String, Option<Icon>)> {
    let mut all = done().lock().unwrap();
    all.drain().collect()
}

fn fetch(url: &str) -> Option<Icon> {
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return None;
    }
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(4))
        .redirect(reqwest::redirect::Policy::limited(4))
        .user_agent(
            "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130 Safari/537.36",
        )
        .build()
        .ok()?;
    let res = client
        .get(url)
        .header("Accept", "image/*,*/*;q=0.8")
        .send()
        .ok()?;
    if !res.status().is_success() || res.content_length().is_some_and(|n| n > 2 * 1024 * 1024) {
        return None;
    }
    let bytes = res.bytes().ok()?;
    if bytes.is_empty() || bytes.len() > 2 * 1024 * 1024 {
        return None;
    }
    let image = image::load_from_memory(&bytes).ok()?;
    let image = if image.width() > 64 || image.height() > 64 {
        image.resize(64, 64, image::imageops::FilterType::Lanczos3)
    } else {
        image
    };
    let image = image.to_rgba8();
    let (width, height) = image.dimensions();
    Some(Icon {
        width,
        height,
        rgba: image.into_raw(),
    })
}

pub fn to_slint(icon: &Icon) -> slint::Image {
    let buffer = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::clone_from_slice(
        &icon.rgba,
        icon.width,
        icon.height,
    );
    slint::Image::from_rgba8(buffer)
}
