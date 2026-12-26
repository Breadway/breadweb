//! What a page asks the user. It waits with its tab until it is answered.

use std::cell::Cell;

/// What was typed, if there was anything to type in.
#[derive(Default)]
pub struct Typed {
    pub first: String,
    pub second: String,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    /// alert, confirm, prompt, or leaving with unsaved work.
    Script,
    Login,
    Media,
    Permission(u64),
    Certificate,
    Crash,
}

pub struct Question {
    pub id: u64,
    pub kind: Kind,
    pub title: String,
    pub text: String,
    /// What the first field is for, if there is one.
    pub first: Option<&'static str>,
    pub default: String,
    /// A second field, for a password.
    pub password: bool,
    pub yes: &'static str,
    /// Empty if there is nothing to refuse.
    pub no: &'static str,
    /// Yes is the dangerous answer, and Enter does not choose it.
    pub careful: bool,
    answer: Option<Box<dyn FnOnce(Option<Typed>)>>,
}

thread_local! {
    static NEXT: Cell<u64> = const { Cell::new(1) };
}

/// Pages choose their text, so it must not be able to fill the window.
fn shorten(text: &str) -> String {
    let lines: Vec<&str> = text.lines().take(12).collect();
    let mut short: String = lines.join("\n").chars().take(600).collect();
    if short.len() < text.trim_end().len() {
        short.push('…');
    }
    short
}

impl Question {
    pub fn new(
        kind: Kind,
        title: String,
        text: &str,
        yes: &'static str,
        no: &'static str,
        answer: impl FnOnce(Option<Typed>) + 'static,
    ) -> Self {
        Self {
            id: NEXT.replace(NEXT.get() + 1),
            kind,
            title: title.chars().take(80).collect(),
            text: shorten(text),
            first: None,
            default: String::new(),
            password: false,
            yes,
            no,
            careful: matches!(kind, Kind::Media | Kind::Permission(_) | Kind::Certificate),
            answer: Some(Box::new(answer)),
        }
    }

    pub fn answer(mut self, typed: Option<Typed>) {
        if let Some(answer) = self.answer.take() {
            answer(typed);
        }
    }
}

/// A question that goes away unanswered is refused.
impl Drop for Question {
    fn drop(&mut self) {
        if let Some(answer) = self.answer.take() {
            answer(None);
        }
    }
}

fn names(bits: u32, all: &[(u32, &'static str)]) -> String {
    let mut found: Vec<&str> = Vec::new();
    for (bit, name) in all {
        if bits & bit != 0 && !found.contains(name) {
            found.push(name);
        }
    }
    match found.split_last() {
        None => "use something breadweb does not know".into(),
        Some((only, [])) => (*only).into(),
        Some((last, rest)) => format!("{} and {last}", rest.join(", ")),
    }
}

pub const COMPUTER_SOUND: u32 = 1 << 2;

/// The bits of `cef_media_access_permission_types_t`.
pub fn media(bits: u32) -> String {
    names(
        bits,
        &[
            (1, "use your microphone"),
            (1 << 1, "use your camera"),
            (1 << 3, "see a screen or window that you choose"),
        ],
    )
}

/// The bits of `cef_permission_request_types_t`.
pub fn permission(bits: u32) -> String {
    names(
        bits,
        &[
            (1 << 1 | 1 << 2, "use your camera"),
            (1 << 4, "read your clipboard"),
            (1 << 5 | 1 << 20, "use its cookies on this site"),
            (1 << 6, "store a lot of data"),
            (1 << 7, "see which fonts you have"),
            (1 << 8, "know where you are"),
            (1 << 11, "know when you are away"),
            (1 << 12, "use your microphone"),
            (1 << 13, "control your MIDI devices"),
            (1 << 14, "download several files"),
            (1 << 15, "show notifications"),
            (1 << 16, "take over the keyboard"),
            (1 << 17, "take over the mouse pointer"),
            (1 << 18, "identify this device for protected video"),
            (1 << 19, "open links of its own kind"),
            (1 << 23, "place windows on your screens"),
            (1 << 24, "change files on your computer"),
            (1 << 25 | 1 << 26, "reach devices on your network"),
            (1 << 27, "reach programs on this computer"),
            (1 << 28, "use your sensors"),
        ],
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::rc::Rc;

    #[test]
    fn unanswered_is_refused_once() {
        let heard = Rc::new(Cell::new((0, false)));
        let ask = || {
            let heard = heard.clone();
            Question::new(Kind::Media, "a".into(), "b", "Allow", "Block", move |t| {
                heard.set((heard.get().0 + 1, t.is_some()));
            })
        };
        drop(ask());
        assert_eq!(heard.get(), (1, false));
        ask().answer(Some(Typed::default()));
        assert_eq!(heard.get(), (2, true));
    }

    #[test]
    fn permissions_are_told_in_words() {
        assert_eq!(media(3), "use your microphone and use your camera");
        assert_eq!(permission(1 << 8), "know where you are");
        assert_eq!(permission(1 << 1 | 1 << 2), "use your camera");
        assert!(permission(1 << 30).contains("does not know"));
    }

    #[test]
    fn a_page_cannot_fill_the_window() {
        assert_eq!(shorten("hello"), "hello");
        assert_eq!(shorten(&"a\n".repeat(500)).lines().count(), 12);
        assert_eq!(shorten(&"a".repeat(5000)).chars().count(), 601);
    }
}
