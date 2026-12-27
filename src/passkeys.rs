//! Passkeys, through Chromium's virtual authenticator. The page's request is
//! held until the user allows it; the credential comes from the vault.

use base64::Engine;
use cef::*;

use crate::web::Page;

/// A binary value from the debugging protocol, encoded the way the vault is.
pub fn from_std(text: &str) -> Option<String> {
    let e = base64::engine::general_purpose::STANDARD;
    let bytes = e
        .decode(text)
        .or_else(|_| base64::engine::general_purpose::STANDARD_NO_PAD.decode(text))
        .ok()?;
    Some(base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes))
}

/// A value from the vault, encoded for the debugging protocol.
pub fn to_std(text: &str) -> Option<String> {
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(text)
        .or_else(|_| base64::engine::general_purpose::URL_SAFE.decode(text))
        .ok()?;
    Some(base64::engine::general_purpose::STANDARD.encode(bytes))
}

wrap_dev_tools_message_observer! {
    pub struct Observer {
        page: std::rc::Weak<Page>,
    }

    impl DevToolsMessageObserver {
        fn on_dev_tools_message(
            &self,
            _browser: Option<&mut Browser>,
            message: Option<&[u8]>,
        ) -> i32 {
            if let (Some(bytes), Some(page)) = (message, self.page.upgrade()) {
                page.devtools_message(bytes);
            }
            0
        }
    }
}

pub fn send(host: &BrowserHost, id: i32, method: &str, params: serde_json::Value) -> bool {
    let text = serde_json::json!({ "id": id, "method": method, "params": params }).to_string();
    host.send_dev_tools_message(Some(text.as_bytes())) != 0
}
