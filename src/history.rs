//! Searches the user typed, newest first, kept between runs.

use std::path::{Path, PathBuf};

const MOST: usize = 50;

pub struct Searches {
    file: PathBuf,
    terms: Vec<String>,
}

impl Searches {
    pub fn load(profile: &Path) -> Self {
        let file = profile.join("search-history.json");
        let terms = crate::store::load_json(&file).unwrap_or_default();
        Self { file, terms }
    }

    pub fn terms(&self) -> &[String] {
        &self.terms
    }

    pub fn clear(&mut self) {
        self.terms.clear();
        if let Err(error) = self.save() {
            eprintln!("breadweb: could not save search history: {error}");
        }
    }

    pub fn remember(&mut self, term: &str) {
        let term = term.trim();
        if term.is_empty() {
            return;
        }
        let same = term.to_lowercase();
        self.terms.retain(|t| t.to_lowercase() != same);
        self.terms.insert(0, term.to_owned());
        self.terms.truncate(MOST);
        if let Err(error) = self.save() {
            eprintln!("breadweb: could not save search history: {error}");
        }
    }

    fn save(&self) -> std::io::Result<()> {
        crate::store::save_json(&self.file, &self.terms)
    }
}
