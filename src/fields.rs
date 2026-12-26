//! Notices when a login field of a page gets the keyboard. This runs in the
//! page's process, and gives the page nothing that it could call or read.

use cef::{rc::Rc, *};

pub const MESSAGE: &str = "breadweb.field";

/// Where a login field is, in the page.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Field {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

fn is_login(kind: &str, complete: &str, names: &str) -> bool {
    let (kind, complete) = (kind.to_lowercase(), complete.to_lowercase());
    let has = |text: &str, words: &[&str]| words.iter().any(|w| text.contains(w));
    if has(&complete, &["new-password", "one-time-code"]) {
        return false;
    }
    match kind.as_str() {
        "password" => true,
        "" | "text" | "email" | "tel" => {
            has(&complete, &["username", "email"])
                || has(
                    &names.to_lowercase(),
                    &["user", "email", "login", "account"],
                )
        }
        _ => false,
    }
}

fn login_field(node: &Domnode) -> Option<Rect> {
    let text = |t: CefStringUserfree| CefString::from(&t).to_string();
    let get = |name: &str| text(node.element_attribute(Some(&name.into())));
    if node.is_element() == 0 || !text(node.element_tag_name()).eq_ignore_ascii_case("input") {
        return None;
    }
    let names = format!("{} {}", get("name"), get("id"));
    is_login(&get("type"), &get("autocomplete"), &names).then(|| node.element_bounds())
}

/// What a message from the page's process says. It may be anything, if that
/// process was taken over, so only a place in the page is taken from it.
pub fn read(message: &ProcessMessage, scale: f32) -> Option<Option<Field>> {
    if CefString::from(&message.name()).to_string() != MESSAGE {
        return None;
    }
    let list = message.argument_list()?;
    if list.size() != 4 {
        return Some(None);
    }
    let at = |i| list.int(i) as f32 / scale.max(0.1);
    Some(Some(Field {
        x: at(0),
        y: at(1),
        width: at(2),
        height: at(3),
    }))
}

wrap_render_process_handler! {
    pub struct Fields;

    impl RenderProcessHandler {
        fn on_focused_node_changed(
            &self,
            _browser: Option<&mut Browser>,
            frame: Option<&mut Frame>,
            node: Option<&mut Domnode>,
        ) {
            let (Some(frame), Some(mut message)) =
                (frame, process_message_create(Some(&MESSAGE.into())))
            else {
                return;
            };
            // Frames may belong to other sites, and are never filled.
            let place = node.filter(|_| frame.is_main() != 0).and_then(|n| login_field(n));
            if let (Some(place), Some(list)) = (place, message.argument_list()) {
                for (i, n) in [place.x, place.y, place.width, place.height].into_iter().enumerate() {
                    list.set_int(i, n);
                }
            }
            frame.send_process_message(ProcessId::BROWSER, Some(&mut message));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::is_login;

    #[test]
    fn login_fields_are_told_from_others() {
        assert!(is_login("password", "", ""));
        assert!(is_login("PASSWORD", "current-password", ""));
        assert!(is_login("text", "username", ""));
        assert!(is_login("", "", "login_id"));
        assert!(!is_login("password", "new-password", ""));
        assert!(!is_login("text", "one-time-code", "user-code"));
        assert!(!is_login("text", "", "q search"));
        assert!(!is_login("checkbox", "", "user"));
    }
}
