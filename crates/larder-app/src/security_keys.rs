//! Security keys (D-071): the list and "Add security key" form in Settings,
//! beside the authenticator app, and "Use a security key" at the second
//! step of signing in. The browser talks to the key through
//! `navigator.credentials`; the server checks its answers.

use leptos::html::Input;
use leptos::prelude::*;
use serde::Deserialize;
use serde::Serialize;

use crate::auth::error_message;
use crate::encryption::from_hex;
use crate::encryption::to_hex;
use crate::format::utc_date_time;

/// A security key in the Settings list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecurityKeyView {
    pub id: i64,
    pub name: String,
    /// Seconds since 1970.
    pub created_at: i64,
    /// Seconds since 1970.
    pub last_used_at: Option<i64>,
}

/// What the browser asks the key for; bytes in hex.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyRequest {
    pub challenge: String,
    pub rp_id: String,
    /// The account's handle on the key (adding only).
    pub user_handle: String,
    /// The account's name (adding only).
    pub user_name: String,
    /// Algorithms accepted, as COSE ids (adding only).
    pub algorithms: Vec<i64>,
    /// Keys to skip when adding, or to use when signing in.
    pub credentials: Vec<String>,
}

#[cfg(feature = "ssr")]
mod server {
    use larder_service::AuthError;
    use larder_service::KeyError;
    use leptos::prelude::ServerFnError;
    use leptos::prelude::expect_context;

    /// The site the request came from, which keys are bound to. The origin
    /// check has already made sure it is this site (D-053).
    pub fn request_origin() -> Result<String, ServerFnError> {
        expect_context::<http::request::Parts>()
            .headers
            .get(http::header::ORIGIN)
            .and_then(|origin| origin.to_str().ok())
            .map(str::to_owned)
            .ok_or_else(|| ServerFnError::new("Please reload the page and try again."))
    }

    /// The bytes of hex `text` from the browser, at most `max` of them.
    pub fn bytes(text: &str, max: usize) -> Result<Vec<u8>, ServerFnError> {
        let malformed = || ServerFnError::new("The security key's answer is malformed.");
        if text.len() > max * 2 {
            return Err(malformed());
        }
        crate::encryption::from_hex(text).ok_or_else(malformed)
    }

    /// The message for a failed security key operation.
    pub fn key_error(error: AuthError) -> ServerFnError {
        match error {
            AuthError::TooManyAttempts(wait) => {
                return ServerFnError::new(crate::auth::too_many(wait));
            }
            AuthError::KeyName => {
                return ServerFnError::new(format!(
                    "Give the key a name of 1 to {} characters.",
                    larder_service::MAX_KEY_NAME
                ));
            }
            _ => {}
        }
        ServerFnError::new(match error {
            AuthError::InvalidCredentials => "The password is wrong.",
            AuthError::TwoFactorOff => "Turn on two-factor sign-in with an app first.",
            AuthError::KeyTaken => "This security key is already added.",
            AuthError::TooManyKeys => "You have the most security keys allowed. Remove one first.",
            AuthError::KeyRequestExpired => "Adding the key took too long. Please try again.",
            AuthError::NoSuchKey => "That key was already removed.",
            AuthError::NoKeys => "This account has no security keys.",
            AuthError::SignInExpired => "The sign-in has expired. Please start again.",
            AuthError::Key(KeyError::Unsupported) => {
                "This security key uses an algorithm Larder doesn't support."
            }
            AuthError::Key(KeyError::NotPresent) => "Touch the security key when it blinks.",
            AuthError::Key(_) => "The security key's answer was refused. Please try again.",
            error => {
                leptos::logging::error!("security key operation failed: {error}");
                "That didn't work. Please try again later."
            }
        })
    }
}

/// The signed-in user's security keys.
#[server(endpoint = "security_keys")]
pub async fn list_security_keys() -> Result<Vec<SecurityKeyView>, ServerFnError> {
    let (services, user) = crate::auth::signed_in()?;
    let keys = larder_service::security_keys(&services.database, &user)
        .await
        .map_err(|error| server::key_error(error.into()))?;
    Ok(keys
        .into_iter()
        .map(|key| SecurityKeyView {
            id: key.id.get(),
            name: key.name,
            created_at: key.created_at,
            last_used_at: key.last_used_at,
        })
        .collect())
}

/// Starts adding a security key after checking the password.
#[server(endpoint = "start_adding_key")]
pub async fn start_adding_key(password: String) -> Result<KeyRequest, ServerFnError> {
    let (services, user) = crate::auth::signed_in()?;
    let options = larder_service::start_key_registration(
        &services.database,
        &services.attempts,
        crate::auth::client_address(),
        &user,
        &password,
        &server::request_origin()?,
    )
    .await
    .map_err(server::key_error)?;
    Ok(KeyRequest {
        challenge: to_hex(&options.challenge),
        rp_id: options.rp_id,
        user_handle: to_hex(&options.user_handle),
        user_name: options.user_name,
        algorithms: options.algorithms,
        credentials: options.exclude.iter().map(|id| to_hex(id)).collect(),
    })
}

/// Adds the key that answered: its client data and attestation object.
#[server(endpoint = "finish_adding_key")]
pub async fn finish_adding_key(
    name: String,
    client_data: String,
    attestation: String,
) -> Result<(), ServerFnError> {
    let (services, user) = crate::auth::signed_in()?;
    larder_service::finish_key_registration(
        &services.database,
        &user,
        &server::request_origin()?,
        &name,
        &server::bytes(&client_data, larder_service::MAX_CLIENT_DATA)?,
        &server::bytes(&attestation, larder_service::MAX_KEY_DATA)?,
    )
    .await
    .map_err(server::key_error)
}

/// Removes one of the user's keys.
#[server(endpoint = "delete_security_key")]
pub async fn delete_security_key(id: i64) -> Result<(), ServerFnError> {
    let (services, user) = crate::auth::signed_in()?;
    larder_service::delete_security_key(
        &services.database,
        &user,
        larder_core::SecurityKeyId::new(id),
    )
    .await
    .map_err(server::key_error)
}

/// Whether the sign-in waiting for its second step can use a key.
#[server(endpoint = "key_sign_in_available")]
pub async fn key_sign_in_available() -> Result<bool, ServerFnError> {
    use larder_service::Services;

    let services = expect_context::<Services>();
    let parts = expect_context::<http::request::Parts>();
    let Some(challenge) = larder_service::login_challenge_from_headers(&parts.headers) else {
        return Ok(false);
    };
    match larder_service::sign_in_has_keys(&services.database, &challenge).await {
        Ok(available) => Ok(available),
        Err(larder_service::AuthError::SignInExpired) => Ok(false),
        Err(error) => Err(server::key_error(error)),
    }
}

/// Starts the second step of signing in with a key.
#[server(endpoint = "start_key_sign_in")]
pub async fn start_key_sign_in() -> Result<KeyRequest, ServerFnError> {
    use larder_service::Services;

    let services = expect_context::<Services>();
    let parts = expect_context::<http::request::Parts>();
    let challenge = larder_service::login_challenge_from_headers(&parts.headers)
        .ok_or_else(|| server::key_error(larder_service::AuthError::SignInExpired))?;
    let options = larder_service::start_key_sign_in(
        &services.database,
        &challenge,
        &server::request_origin()?,
    )
    .await
    .map_err(server::key_error)?;
    Ok(KeyRequest {
        challenge: to_hex(&options.challenge),
        rp_id: options.rp_id,
        user_handle: String::new(),
        user_name: String::new(),
        algorithms: Vec::new(),
        credentials: options.allow.iter().map(|id| to_hex(id)).collect(),
    })
}

/// Finishes signing in with the key's answer and sets the session cookie;
/// the page then goes home.
#[server(endpoint = "log_in_key")]
pub async fn log_in_key(
    credential_id: String,
    client_data: String,
    authenticator_data: String,
    signature: String,
) -> Result<(), ServerFnError> {
    use larder_service::AuthError;
    use larder_service::Services;

    let services = expect_context::<Services>();
    let parts = expect_context::<http::request::Parts>();
    let response = expect_context::<leptos_axum::ResponseOptions>();
    let challenge = larder_service::login_challenge_from_headers(&parts.headers)
        .ok_or_else(|| server::key_error(AuthError::SignInExpired))?;
    let answer = larder_service::KeyAnswer {
        credential_id: server::bytes(&credential_id, larder_service::MAX_CREDENTIAL_ID)?,
        client_data_json: server::bytes(&client_data, larder_service::MAX_CLIENT_DATA)?,
        authenticator_data: server::bytes(&authenticator_data, larder_service::MAX_KEY_DATA)?,
        signature: server::bytes(&signature, larder_service::MAX_SIGNATURE)?,
    };
    let result = larder_service::log_in_key(
        &services.database,
        &services.attempts,
        crate::auth::client_address(),
        &challenge,
        &server::request_origin()?,
        &answer,
    )
    .await;
    match result {
        Ok((token, _)) => {
            response.insert_header(
                http::header::SET_COOKIE,
                larder_service::session_cookie(
                    &token,
                    larder_service::SESSION_LIFETIME,
                    services.cookie_scheme,
                ),
            );
            response.append_header(
                http::header::SET_COOKIE,
                larder_service::clear_login_challenge_cookie(services.cookie_scheme),
            );
            Ok(())
        }
        Err(AuthError::TooManyAttempts(wait)) => {
            Err(ServerFnError::new(crate::auth::too_many_codes(wait)))
        }
        Err(error) => Err(server::key_error(error)),
    }
}

/// The security keys part of the two-factor section, while it is on.
#[component]
pub fn SecurityKeys() -> impl IntoView {
    let added = RwSignal::new(0_u32);
    let remove = ServerAction::<DeleteSecurityKey>::new();
    let keys = Resource::new(
        move || (added.get(), remove.version().get()),
        |_| list_security_keys(),
    );
    let name = NodeRef::<Input>::new();
    let password = NodeRef::<Input>::new();
    let problem = RwSignal::new(None::<String>);
    let busy = RwSignal::new(false);
    let add = move |event: leptos::ev::SubmitEvent| {
        event.prevent_default();
        let (Some(name), Some(password)) = (name.get_untracked(), password.get_untracked()) else {
            return;
        };
        problem.set(None);
        busy.set(true);
        leptos::task::spawn_local(async move {
            match add_key(name.value(), password.value()).await {
                Ok(()) => {
                    name.set_value("");
                    password.set_value("");
                    added.update(|count| *count += 1);
                }
                Err(message) => problem.set(Some(message)),
            }
            busy.set(false);
        });
    };
    view! {
        <div class="security-keys">
            <h3>"Security keys"</h3>
            <p class="muted">
                "A security key you touch can stand in for the app's code when you sign in."
            </p>
            <Transition fallback=|| ()>
                {move || keys.get().map(|result| match result {
                    Ok(list) if list.is_empty() => view! { <p class="muted">"No keys yet."</p> }.into_any(),
                    Ok(list) => view! { <KeyList list remove/> }.into_any(),
                    Err(error) => view! { <p class="form-error">{error_message(&error)}</p> }.into_any(),
                })}
            </Transition>
            {move || remove.value().get().and_then(Result::err).map(|error| {
                view! { <p class="form-error">{error_message(&error)}</p> }
            })}
            <form class="narrow-form add-key" on:submit=add>
                <label class="field">
                    <span>"Name of the key"</span>
                    <input type="text" name="name" maxlength="100" required node_ref=name/>
                </label>
                <label class="field">
                    <span>"Current password"</span>
                    <input type="password" name="password" autocomplete="current-password" required
                        node_ref=password/>
                </label>
                {move || problem.get().map(|message| view! { <p class="form-error">{message}</p> })}
                <button type="submit" class="button" disabled=move || busy.get()>
                    "Add security key"
                </button>
            </form>
        </div>
    }
}

/// The user's keys, each with a Remove button.
#[component]
fn KeyList(list: Vec<SecurityKeyView>, remove: ServerAction<DeleteSecurityKey>) -> impl IntoView {
    view! {
        <ul class="key-list">
            {list.into_iter().map(|key| {
                let used = key.last_used_at.map_or_else(
                    || "never used".to_owned(),
                    |time| format!("last used {}", utc_date_time(time)),
                );
                let id = key.id;
                view! {
                    <li>
                        <span class="key-name">{key.name}</span>
                        <span class="muted">{format!("added {}, {used}", utc_date_time(key.created_at))}</span>
                        <button type="button" class="button subtle" disabled=move || remove.pending().get()
                            on:click=move |_| { remove.dispatch(DeleteSecurityKey { id }); }>
                            "Remove"
                        </button>
                    </li>
                }
            }).collect_view()}
        </ul>
    }
}

/// "Use a security key" at the second step of signing in, if the account
/// has one.
#[component]
pub fn KeySignIn() -> impl IntoView {
    let available = Resource::new(|| (), |()| key_sign_in_available());
    let problem = RwSignal::new(None::<String>);
    let busy = RwSignal::new(false);
    let use_key = move |_| {
        problem.set(None);
        busy.set(true);
        leptos::task::spawn_local(async move {
            match sign_in_with_key().await {
                Ok(()) => {
                    // The session cookie is set: if going home fails, the
                    // user is signed in anyway and can open any page.
                    let _ = window().location().assign("/");
                }
                Err(message) => {
                    problem.set(Some(message));
                    busy.set(false);
                }
            }
        });
    };
    view! {
        <Transition fallback=|| ()>
            {move || available.get().and_then(Result::ok).filter(|available| *available).map(|_| view! {
                <div class="key-sign-in">
                    <button type="button" class="button wide subtle" disabled=move || busy.get()
                        on:click=use_key>
                        "Use a security key"
                    </button>
                    {move || problem.get().map(|message| view! { <p class="form-error">{message}</p> })}
                </div>
            })}
        </Transition>
    }
}

/// Adds a key named `name`: the server's challenge, the key's answer, the
/// server's check.
async fn add_key(name: String, password: String) -> Result<(), String> {
    let request = start_adding_key(password)
        .await
        .map_err(|error| error_message(&error))?;
    let (client_data, attestation) = browser::create(&request).await?;
    finish_adding_key(name, to_hex(&client_data), to_hex(&attestation))
        .await
        .map_err(|error| error_message(&error))
}

/// Signs in with a key: the server's challenge, the key's answer, the
/// server's check.
async fn sign_in_with_key() -> Result<(), String> {
    let request = start_key_sign_in()
        .await
        .map_err(|error| error_message(&error))?;
    let answer = browser::get(&request).await?;
    log_in_key(
        to_hex(&answer.credential_id),
        to_hex(&answer.client_data),
        to_hex(&answer.authenticator_data),
        to_hex(&answer.signature),
    )
    .await
    .map_err(|error| error_message(&error))
}

/// The browser's WebAuthn API, through `js_sys`.
mod browser {
    use js_sys::Array;
    use js_sys::Function;
    use js_sys::Object;
    use js_sys::Promise;
    use js_sys::Reflect;
    use js_sys::Uint8Array;
    use leptos::prelude::window;
    use wasm_bindgen::JsValue;
    use wasm_bindgen_futures::JsFuture;

    use super::KeyRequest;
    use super::from_hex;

    /// How long the browser waits for the key, in milliseconds.
    const TIMEOUT_MS: f64 = 120_000.0;

    /// A key's answer to a sign-in.
    pub struct Answer {
        pub credential_id: Vec<u8>,
        pub client_data: Vec<u8>,
        pub authenticator_data: Vec<u8>,
        pub signature: Vec<u8>,
    }

    const FAILED: &str = "The security key couldn't be used. Please try again.";

    fn set(object: &Object, name: &str, value: &JsValue) {
        // Setting a property on a plain new object can't fail.
        let _ = Reflect::set(object, &name.into(), value);
    }

    fn object(pairs: &[(&str, JsValue)]) -> Object {
        let object = Object::new();
        for (name, value) in pairs {
            set(&object, name, value);
        }
        object
    }

    /// Hex from the server as a buffer for the browser.
    fn buffer(hex: &str) -> Result<JsValue, String> {
        let bytes = from_hex(hex).ok_or_else(|| FAILED.to_owned())?;
        Ok(Uint8Array::from(bytes.as_slice()).into())
    }

    /// Keys as `{type: "public-key", id}` descriptors.
    fn descriptors(ids: &[String]) -> Result<Array, String> {
        ids.iter()
            .map(|id| {
                Ok(JsValue::from(object(&[
                    ("type", "public-key".into()),
                    ("id", buffer(id)?),
                ])))
            })
            .collect()
    }

    /// The bytes of the buffer at `field` of `value`.
    fn read(value: &JsValue, field: &str) -> Result<Vec<u8>, String> {
        let buffer = Reflect::get(value, &field.into()).map_err(|_| FAILED.to_owned())?;
        if buffer.is_undefined() || buffer.is_null() {
            return Err(FAILED.to_owned());
        }
        Ok(Uint8Array::new(&buffer).to_vec())
    }

    /// `navigator.credentials[method]({publicKey})`.
    async fn call(method: &str, public_key: Object) -> Result<JsValue, String> {
        let unsupported = || "This browser can't use security keys.".to_owned();
        let credentials = Reflect::get(&window().navigator(), &"credentials".into())
            .ok()
            .filter(|credentials| !credentials.is_undefined())
            .ok_or_else(unsupported)?;
        let function = Reflect::get(&credentials, &method.into())
            .ok()
            .filter(JsValue::is_function)
            .ok_or_else(unsupported)?;
        let options = object(&[("publicKey", public_key.into())]);
        let promise = Function::from(function)
            .call1(&credentials, &options)
            .map_err(|_| FAILED.to_owned())?;
        JsFuture::from(Promise::from(promise))
            .await
            .map_err(|error| {
                let name = Reflect::get(&error, &"name".into())
                    .ok()
                    .and_then(|name| name.as_string())
                    .unwrap_or_default();
                match name.as_str() {
                    "NotAllowedError" => {
                        "The security key didn't answer in time, or you cancelled.".to_owned()
                    }
                    "InvalidStateError" => "This security key is already added.".to_owned(),
                    _ => FAILED.to_owned(),
                }
            })
    }

    /// Asks a key to make a credential: its client data and attestation
    /// object.
    pub async fn create(request: &KeyRequest) -> Result<(Vec<u8>, Vec<u8>), String> {
        let algorithms: Array = request
            .algorithms
            .iter()
            .filter_map(|&algorithm| i32::try_from(algorithm).ok())
            .map(|algorithm| {
                JsValue::from(object(&[
                    ("type", "public-key".into()),
                    ("alg", algorithm.into()),
                ]))
            })
            .collect();
        let public_key = object(&[
            ("challenge", buffer(&request.challenge)?),
            (
                "rp",
                object(&[
                    ("id", request.rp_id.as_str().into()),
                    ("name", "Larder".into()),
                ])
                .into(),
            ),
            (
                "user",
                object(&[
                    ("id", buffer(&request.user_handle)?),
                    ("name", request.user_name.as_str().into()),
                    ("displayName", request.user_name.as_str().into()),
                ])
                .into(),
            ),
            ("pubKeyCredParams", algorithms.into()),
            (
                "excludeCredentials",
                descriptors(&request.credentials)?.into(),
            ),
            ("timeout", JsValue::from_f64(TIMEOUT_MS)),
            ("attestation", "none".into()),
            (
                "authenticatorSelection",
                object(&[
                    ("residentKey", "discouraged".into()),
                    ("userVerification", "discouraged".into()),
                ])
                .into(),
            ),
        ]);
        let credential = call("create", public_key).await?;
        let response =
            Reflect::get(&credential, &"response".into()).map_err(|_| FAILED.to_owned())?;
        Ok((
            read(&response, "clientDataJSON")?,
            read(&response, "attestationObject")?,
        ))
    }

    /// Asks one of the account's keys to sign the challenge.
    pub async fn get(request: &KeyRequest) -> Result<Answer, String> {
        let public_key = object(&[
            ("challenge", buffer(&request.challenge)?),
            ("rpId", request.rp_id.as_str().into()),
            (
                "allowCredentials",
                descriptors(&request.credentials)?.into(),
            ),
            ("timeout", JsValue::from_f64(TIMEOUT_MS)),
            ("userVerification", "discouraged".into()),
        ]);
        let credential = call("get", public_key).await?;
        let response =
            Reflect::get(&credential, &"response".into()).map_err(|_| FAILED.to_owned())?;
        Ok(Answer {
            credential_id: read(&credential, "rawId")?,
            client_data: read(&response, "clientDataJSON")?,
            authenticator_data: read(&response, "authenticatorData")?,
            signature: read(&response, "signature")?,
        })
    }
}
