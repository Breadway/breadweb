//! Notices when a login field of a page gets the keyboard. This runs in the
//! page's process, and gives the page nothing that it could call or read.

use cef::{rc::Rc, *};
use zeroize::Zeroizing;

pub const MESSAGE: &str = "breadweb.field";
const USED: &str = "breadweb.used";
const CLIP: &str = "breadweb.clip";
const PASSKEY: &str = "breadweb.passkey";
const ICONS: &str = "breadweb.icons";
const SPONSOR: &str = "breadweb.sponsor";
const AUDIO: &str = "breadweb.audio";
const LONGEST: usize = 1024;
const ADS: &str = "breadweb.ads";
const ALLOWED: &str = "breadweb.allowed";
const HIDE: &str = "breadweb.hide";

/// Whether ads are blocked, as this page's process was told.
static BLOCK_ADS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

/// What a new page's process has to know.
pub fn told() -> Option<DictionaryValue> {
    let told = dictionary_value_create()?;
    told.set_bool(Some(&ADS.into()), crate::adblock::enabled().into());
    let sites = crate::adblock::allowed().join(" ");
    told.set_string(Some(&ALLOWED.into()), Some(&sites.as_str().into()));
    Some(told)
}

/// What a login form was sent with.
pub struct Used {
    pub user: String,
    pub secret: Zeroizing<String>,
}

/// Where the page's icon is.
pub struct IconMsg {
    pub urls: Vec<String>,
}

pub fn icons(message: &ProcessMessage) -> Option<IconMsg> {
    if CefString::from(&message.name()).to_string() != ICONS {
        return None;
    }
    let list = message.argument_list()?;
    let value: serde_json::Value =
        serde_json::from_str(&CefString::from(&list.string(1)).to_string()).ok()?;
    Some(IconMsg {
        urls: value["urls"]
            .as_array()?
            .iter()
            .filter_map(|u| u.as_str().map(str::to_owned))
            .collect(),
    })
}

/// New names of classes and ids in a frame, and whether they are its first.
pub fn hide(message: &ProcessMessage) -> Option<(bool, Vec<String>)> {
    if CefString::from(&message.name()).to_string() != HIDE {
        return None;
    }
    let list = message.argument_list()?;
    let first = CefString::from(&list.string(0)).to_string() == "first";
    let names = CefString::from(&list.string(1)).to_string();
    Some((first, serde_json::from_str(&names).ok()?))
}

/// A YouTube video id for SponsorBlock.
pub fn sponsor(message: &ProcessMessage) -> Option<String> {
    if CefString::from(&message.name()).to_string() != SPONSOR {
        return None;
    }
    let list = message.argument_list()?;
    let id = CefString::from(&list.string(0)).to_string();
    (!id.is_empty()).then_some(id)
}

/// Whether a page started or stopped making sound.
pub fn audio(message: &ProcessMessage) -> Option<bool> {
    if CefString::from(&message.name()).to_string() != AUDIO {
        return None;
    }
    let list = message.argument_list()?;
    Some(CefString::from(&list.string(0)).to_string() == "1")
}

/// One message from the passkey helper in a page.
pub struct PasskeyMsg {
    pub event: String,
    pub data: serde_json::Value,
}

pub fn passkey(message: &ProcessMessage) -> Option<PasskeyMsg> {
    if CefString::from(&message.name()).to_string() != PASSKEY {
        return None;
    }
    let list = message.argument_list()?;
    let event = CefString::from(&list.string(0)).to_string();
    let data = serde_json::from_str(&CefString::from(&list.string(1)).to_string()).ok()?;
    Some(PasskeyMsg { event, data })
}

pub fn token() -> String {
    use std::io::Read;
    let mut bytes = [0u8; 16];
    if let Ok(mut source) = std::fs::File::open("/dev/urandom")
        && source.read_exact(&mut bytes).is_ok()
    {
        return bytes.iter().map(|b| format!("{b:02x}")).collect();
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    format!("{now:032x}")
}

/// A selection that the page copied or cut.
pub struct Clip {
    pub kind: String,
    pub text: String,
}

pub fn clip(message: &ProcessMessage) -> Option<Clip> {
    if CefString::from(&message.name()).to_string() != CLIP {
        return None;
    }
    let list = message.argument_list()?;
    Some(Clip {
        kind: CefString::from(&list.string(0)).to_string(),
        text: CefString::from(&list.string(1)).to_string(),
    })
}

pub fn used(message: &ProcessMessage) -> Option<Used> {
    if CefString::from(&message.name()).to_string() != USED {
        return None;
    }
    let list = message.argument_list()?;
    let text = |i| CefString::from(&list.string(i)).to_string();
    let (user, secret) = (text(0), Zeroizing::new(text(1)));
    let fits = user.len() <= LONGEST && !secret.is_empty() && secret.len() <= LONGEST;
    fits.then_some(Used { user, secret })
}

wrap_v8_handler! {
    struct Send;

    impl V8Handler {
        fn execute(
            &self,
            _name: Option<&CefString>,
            _object: Option<&mut V8Value>,
            arguments: Option<&[Option<V8Value>]>,
            _retval: Option<&mut Option<V8Value>>,
            _exception: Option<&mut CefString>,
        ) -> i32 {
            let frame = v8_context_get_current_context().and_then(|c| c.frame());
            let message = process_message_create(Some(&CLIP.into()));
            let (Some(frame), Some(mut message), Some(arguments)) = (frame, message, arguments)
            else {
                return 1;
            };
            let Some(list) = message.argument_list() else {
                return 1;
            };
            for (i, value) in arguments.iter().take(2).enumerate() {
                if let Some(value) = value {
                    list.set_string(i, Some(&CefString::from(&value.string_value())));
                }
            }
            frame.send_process_message(ProcessId::BROWSER, Some(&mut message));
            1
        }
    }
}

wrap_v8_handler! {
    struct IconsSend;

    impl V8Handler {
        fn execute(
            &self,
            _name: Option<&CefString>,
            _object: Option<&mut V8Value>,
            arguments: Option<&[Option<V8Value>]>,
            _retval: Option<&mut Option<V8Value>>,
            _exception: Option<&mut CefString>,
        ) -> i32 {
            let frame = v8_context_get_current_context().and_then(|c| c.frame());
            let message = process_message_create(Some(&ICONS.into()));
            let (Some(frame), Some(mut message), Some(arguments)) = (frame, message, arguments)
            else {
                return 1;
            };
            let Some(list) = message.argument_list() else {
                return 1;
            };
            for (i, value) in arguments.iter().take(2).enumerate() {
                if let Some(value) = value {
                    list.set_string(i, Some(&CefString::from(&value.string_value())));
                }
            }
            frame.send_process_message(ProcessId::BROWSER, Some(&mut message));
            1
        }
    }
}

wrap_v8_handler! {
    struct HideSend;

    impl V8Handler {
        fn execute(
            &self,
            _name: Option<&CefString>,
            _object: Option<&mut V8Value>,
            arguments: Option<&[Option<V8Value>]>,
            _retval: Option<&mut Option<V8Value>>,
            _exception: Option<&mut CefString>,
        ) -> i32 {
            let frame = v8_context_get_current_context().and_then(|c| c.frame());
            let message = process_message_create(Some(&HIDE.into()));
            let (Some(frame), Some(mut message), Some(arguments)) = (frame, message, arguments)
            else {
                return 1;
            };
            let Some(list) = message.argument_list() else {
                return 1;
            };
            for (i, value) in arguments.iter().take(2).enumerate() {
                if let Some(value) = value {
                    list.set_string(i, Some(&CefString::from(&value.string_value())));
                }
            }
            frame.send_process_message(ProcessId::BROWSER, Some(&mut message));
            1
        }
    }
}

wrap_v8_handler! {
    struct AudioSend;

    impl V8Handler {
        fn execute(
            &self,
            _name: Option<&CefString>,
            _object: Option<&mut V8Value>,
            arguments: Option<&[Option<V8Value>]>,
            _retval: Option<&mut Option<V8Value>>,
            _exception: Option<&mut CefString>,
        ) -> i32 {
            let frame = v8_context_get_current_context().and_then(|c| c.frame());
            let message = process_message_create(Some(&AUDIO.into()));
            let (Some(frame), Some(mut message), Some(arguments)) = (frame, message, arguments)
            else {
                return 1;
            };
            let Some(list) = message.argument_list() else {
                return 1;
            };
            if let Some(Some(value)) = arguments.first() {
                list.set_string(0, Some(&CefString::from(&value.string_value())));
            }
            frame.send_process_message(ProcessId::BROWSER, Some(&mut message));
            1
        }
    }
}

wrap_v8_handler! {
    struct SponsorSend;

    impl V8Handler {
        fn execute(
            &self,
            _name: Option<&CefString>,
            _object: Option<&mut V8Value>,
            arguments: Option<&[Option<V8Value>]>,
            _retval: Option<&mut Option<V8Value>>,
            _exception: Option<&mut CefString>,
        ) -> i32 {
            let frame = v8_context_get_current_context().and_then(|c| c.frame());
            let message = process_message_create(Some(&SPONSOR.into()));
            let (Some(frame), Some(mut message), Some(arguments)) = (frame, message, arguments)
            else {
                return 1;
            };
            let Some(list) = message.argument_list() else {
                return 1;
            };
            if let Some(Some(value)) = arguments.first() {
                list.set_string(0, Some(&CefString::from(&value.string_value())));
            }
            frame.send_process_message(ProcessId::BROWSER, Some(&mut message));
            1
        }
    }
}

wrap_v8_handler! {
    struct PasskeySend;

    impl V8Handler {
        fn execute(
            &self,
            _name: Option<&CefString>,
            _object: Option<&mut V8Value>,
            arguments: Option<&[Option<V8Value>]>,
            _retval: Option<&mut Option<V8Value>>,
            _exception: Option<&mut CefString>,
        ) -> i32 {
            let frame = v8_context_get_current_context().and_then(|c| c.frame());
            let message = process_message_create(Some(&PASSKEY.into()));
            let (Some(frame), Some(mut message), Some(arguments)) = (frame, message, arguments)
            else {
                return 1;
            };
            let Some(list) = message.argument_list() else {
                return 1;
            };
            for (i, value) in arguments.iter().take(2).enumerate() {
                if let Some(value) = value {
                    list.set_string(i, Some(&CefString::from(&value.string_value())));
                }
            }
            frame.send_process_message(ProcessId::BROWSER, Some(&mut message));
            1
        }
    }
}

wrap_v8_handler! {
    struct Report;

    impl V8Handler {
        fn execute(
            &self,
            _name: Option<&CefString>,
            _object: Option<&mut V8Value>,
            arguments: Option<&[Option<V8Value>]>,
            _retval: Option<&mut Option<V8Value>>,
            _exception: Option<&mut CefString>,
        ) -> i32 {
            let frame = v8_context_get_current_context().and_then(|c| c.frame());
            let message = process_message_create(Some(&USED.into()));
            let (Some(frame), Some(mut message), Some(arguments)) = (frame, message, arguments)
            else {
                return 1;
            };
            let Some(list) = message.argument_list() else {
                return 1;
            };
            for (i, value) in arguments.iter().take(2).enumerate() {
                if let Some(value) = value {
                    list.set_string(i, Some(&CefString::from(&value.string_value())));
                }
            }
            frame.send_process_message(ProcessId::BROWSER, Some(&mut message));
            1
        }
    }
}

/// Where a login field is, in the page.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Field {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    /// It is for a one-time code.
    pub code: bool,
}

fn is_code(kind: &str, complete: &str, names: &str) -> bool {
    let kinds = ["", "text", "tel", "number", "password"];
    let names = names.to_lowercase();
    let short = ["otp", "totp", "2fa", "mfa", "tfa"];
    let long = [
        "one-time",
        "one_time",
        "onetime",
        "verification",
        "twofactor",
        "two-factor",
        "two_factor",
        "authcode",
        "auth_code",
        "auth-code",
    ];
    let mut words = names.split(|c: char| !c.is_ascii_alphanumeric());
    kinds.contains(&kind.to_lowercase().as_str())
        && (complete.to_lowercase().contains("one-time-code")
            || long.iter().any(|l| names.contains(l))
            || words.any(|w| short.iter().any(|s| w.starts_with(s))))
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

/// Where a login field is, and whether it is for a one-time code.
fn login_field(node: &Domnode) -> Option<(Rect, bool)> {
    let text = |t: CefStringUserfree| CefString::from(&t).to_string();
    let get = |name: &str| text(node.element_attribute(Some(&name.into())));
    if node.is_element() == 0 || !text(node.element_tag_name()).eq_ignore_ascii_case("input") {
        return None;
    }
    let names = format!("{} {}", get("name"), get("id"));
    let (kind, complete) = (get("type"), get("autocomplete"));
    let code = is_code(&kind, &complete, &names);
    (code || is_login(&kind, &complete, &names)).then(|| (node.element_bounds(), code))
}

/// What a message from the page's process says. It may be anything, if that
/// process was taken over, so only a place in the page is taken from it.
pub fn read(message: &ProcessMessage, scale: f32) -> Option<Option<Field>> {
    if CefString::from(&message.name()).to_string() != MESSAGE {
        return None;
    }
    let list = message.argument_list()?;
    if list.size() != 5 {
        return Some(None);
    }
    let at = |i| list.int(i) as f32 / scale.max(0.1);
    Some(Some(Field {
        x: at(0),
        y: at(1),
        width: at(2),
        height: at(3),
        code: list.int(4) != 0,
    }))
}

wrap_render_process_handler! {
    pub struct Fields;

    impl RenderProcessHandler {
        fn on_browser_created(
            &self,
            _browser: Option<&mut Browser>,
            extra: Option<&mut DictionaryValue>,
        ) {
            if let Some(extra) = extra
                && extra.has_key(Some(&ADS.into())) != 0
            {
                let on = extra.bool(Some(&ADS.into())) != 0;
                BLOCK_ADS.store(on, std::sync::atomic::Ordering::Relaxed);
                let sites = CefString::from(&extra.string(Some(&ALLOWED.into()))).to_string();
                let sites = sites.split_whitespace().map(str::to_owned).collect();
                crate::adblock::set_allowed(sites);
            }
        }

        fn on_context_created(
            &self,
            _browser: Option<&mut Browser>,
            frame: Option<&mut Frame>,
            context: Option<&mut V8Context>,
        ) {
            // Before any script of the page has run.
            let (Some(frame), Some(context)) = (frame, context) else {
                return;
            };
            if let (Some(global), Some(mut send)) =
                (context.global(), v8_value_create_function(Some(&"send".into()), Some(&mut Send::new())))
            {
                global.set_value_bykey(
                    Some(&"breadwebClip".into()),
                    Some(&mut send),
                    V8Propertyattribute::default(),
                );
                // Every frame, as the keyboard may be in one from another site.
                frame.execute_java_script(Some(&include_str!("clip.js").into()), None, 0);
            }
            if let (Some(global), Some(mut send)) = (
                context.global(),
                v8_value_create_function(Some(&"send".into()), Some(&mut HideSend::new())),
            ) {
                global.set_value_bykey(
                    Some(&"breadwebHide".into()),
                    Some(&mut send),
                    V8Propertyattribute::default(),
                );
                frame.execute_java_script(Some(&include_str!("hide.js").into()), None, 0);
            }
            if frame.is_main() == 0 {
                return;
            }
            let report = v8_value_create_function(Some(&"report".into()), Some(&mut Report::new()));
            if let (Some(global), Some(mut report)) = (context.global(), report) {
                global.set_value_bykey(
                    Some(&"breadwebReport".into()),
                    Some(&mut report),
                    V8Propertyattribute::default(),
                );
                // `eval` here runs nothing, while this does. The script takes
                // the function off the window again.
                frame.execute_java_script(Some(&include_str!("used.js").into()), None, 0);
            }
            if let (Some(global), Some(mut send)) = (
                context.global(),
                v8_value_create_function(Some(&"send".into()), Some(&mut PasskeySend::new())),
            ) {
                global.set_value_bykey(
                    Some(&"breadwebPasskey".into()),
                    Some(&mut send),
                    V8Propertyattribute::default(),
                );
                let script = include_str!("webauthn.js").replace("__BREADWEB_TOKEN__", &token());
                frame.execute_java_script(Some(&script.as_str().into()), None, 0);
            }
            if let (Some(global), Some(mut send)) = (
                context.global(),
                v8_value_create_function(Some(&"send".into()), Some(&mut IconsSend::new())),
            ) {
                global.set_value_bykey(
                    Some(&"breadwebIcons".into()),
                    Some(&mut send),
                    V8Propertyattribute::default(),
                );
                frame.execute_java_script(Some(&include_str!("icons.js").into()), None, 0);
            }
            if let (Some(global), Some(mut send)) = (
                context.global(),
                v8_value_create_function(Some(&"send".into()), Some(&mut SponsorSend::new())),
            ) {
                global.set_value_bykey(
                    Some(&"breadwebSponsorRequest".into()),
                    Some(&mut send),
                    V8Propertyattribute::default(),
                );
                let page = CefString::from(&frame.url()).to_string();
                let ads = BLOCK_ADS.load(std::sync::atomic::Ordering::Relaxed)
                    && crate::adblock::active(&page);
                let sponsor = crate::sponsor::enabled();
                let script = include_str!("youtube.js")
                    .replace("__BREADWEB_ADS__", &ads.to_string())
                    .replace("__BREADWEB_SPONSOR__", &sponsor.to_string());
                frame.execute_java_script(Some(&script.as_str().into()), None, 0);
            }
            if let (Some(global), Some(mut send)) = (
                context.global(),
                v8_value_create_function(Some(&"send".into()), Some(&mut AudioSend::new())),
            ) {
                global.set_value_bykey(
                    Some(&"breadwebAudio".into()),
                    Some(&mut send),
                    V8Propertyattribute::default(),
                );
                frame.execute_java_script(Some(&include_str!("audio.js").into()), None, 0);
            }
        }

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
            if let (Some((place, code)), Some(list)) = (place, message.argument_list()) {
                let all = [place.x, place.y, place.width, place.height, code.into()];
                for (i, n) in all.into_iter().enumerate() {
                    list.set_int(i, n);
                }
            }
            frame.send_process_message(ProcessId::BROWSER, Some(&mut message));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{is_code, is_login};

    #[test]
    fn code_fields_are_told_from_others() {
        assert!(is_code("text", "one-time-code", ""));
        assert!(is_code("tel", "", "otpCode"));
        assert!(is_code("", "", "user_2fa"));
        assert!(!is_code("text", "", "footprint"));
        assert!(!is_code("text", "", "coupon-code"));
        assert!(!is_code("checkbox", "one-time-code", ""));
    }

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
