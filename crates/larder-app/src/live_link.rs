//! A live session's WebSocket in the browser (D-110, D-111): CBOR
//! messages out, and each message in handed to the editor.

use larder_odf::MAX_LIVE_MESSAGE;
use larder_odf::ToClient;
use larder_odf::ToServer;
use leptos::prelude;
use wasm_bindgen::JsCast;
use wasm_bindgen::closure::Closure;

use crate::format;

/// An open live session's connection. Dropping it closes it; it must
/// not be dropped from within its own handlers.
pub(crate) struct LiveSocket {
    /// The connection.
    socket: web_sys::WebSocket,
    /// Called with each message.
    _message: Closure<dyn FnMut(web_sys::MessageEvent)>,
    /// Called once it closes.
    _closed: Closure<dyn FnMut(web_sys::Event)>,
}

impl LiveSocket {
    /// Opens the live session of the file at `path` of `library`:
    /// `received` gets each message, `closed` is called when the
    /// connection ends. `None` if the browser can't open one.
    pub(crate) fn open(
        library: &str,
        path: &str,
        mut received: impl FnMut(ToClient) + 'static,
        mut closed: impl FnMut() + 'static,
    ) -> Option<Self> {
        let location = prelude::window().location();
        let scheme = if location.protocol().ok()? == "https:" {
            "wss"
        } else {
            "ws"
        };
        let host = location.host().ok()?;
        let mut href = format!("{scheme}://{host}/api/v1/libraries/{library}/live?path=");
        format::push_query_value(&mut href, path);
        let socket = web_sys::WebSocket::new(&href).ok()?;
        socket.set_binary_type(web_sys::BinaryType::Arraybuffer);
        let message = Closure::<dyn FnMut(web_sys::MessageEvent)>::new(
            move |event: web_sys::MessageEvent| {
                let Ok(buffer) = event.data().dyn_into::<js_sys::ArrayBuffer>() else {
                    // The server sends binary messages only.
                    return;
                };
                let bytes = js_sys::Uint8Array::new(&buffer);
                if usize::try_from(bytes.length()).map_or(true, |length| length > MAX_LIVE_MESSAGE)
                {
                    return;
                }
                // A message this browser can't read is one it can do
                // nothing with.
                if let Ok(message) = larder_odf::decode_live::<ToClient>(&bytes.to_vec()) {
                    received(message);
                }
            },
        );
        socket.set_onmessage(Some(message.as_ref().unchecked_ref()));
        let ended = Closure::<dyn FnMut(web_sys::Event)>::new(move |_: web_sys::Event| closed());
        socket.set_onclose(Some(ended.as_ref().unchecked_ref()));
        Some(Self {
            socket,
            _message: message,
            _closed: ended,
        })
    }

    /// Sends `message`: whether it went.
    #[must_use = "a message not sent is told"]
    pub(crate) fn send(&self, message: &ToServer) -> bool {
        larder_odf::encode_live(message)
            .is_ok_and(|bytes| self.socket.send_with_u8_array(&bytes).is_ok())
    }

    /// Closes the connection; its handlers are called no more.
    pub(crate) fn close(&self) {
        self.socket.set_onmessage(None);
        self.socket.set_onclose(None);
        // Closing one already closed does nothing.
        let _ = self.socket.close();
    }
}

impl Drop for LiveSocket {
    fn drop(&mut self) {
        self.close();
    }
}
