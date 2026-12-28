//! Two-factor sign-in on the settings page (D-063): turning it on with an
//! authenticator app, recovery codes, turning it off.

use leptos::prelude::*;
use serde::Deserialize;
use serde::Serialize;

use crate::auth::error_message;
use crate::libraries_page::ActionError;

/// Where the signed-in user's two-factor sign-in stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TwoFactorInfo {
    pub enabled: bool,
    /// Unused recovery codes.
    pub recovery_left: i64,
}

/// What the authenticator app needs.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TwoFactorSetupInfo {
    /// The secret in base32, for typing in.
    pub key: String,
    /// The `otpauth://` address.
    pub uri: String,
    /// The address as a QR code (SVG made on the server).
    pub qr_svg: String,
}

impl std::fmt::Debug for TwoFactorSetupInfo {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("TwoFactorSetupInfo(redacted)")
    }
}

/// Recovery codes just made, shown once.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IssuedCodes {
    pub codes: Vec<String>,
}

impl std::fmt::Debug for IssuedCodes {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "IssuedCodes({} redacted)", self.codes.len())
    }
}

#[cfg(feature = "ssr")]
mod server {
    use larder_service::AuthError;
    use leptos::prelude::ServerFnError;

    /// The message for a failed two-factor change.
    pub fn two_factor_error(error: AuthError) -> ServerFnError {
        if let AuthError::TooManyAttempts(wait) = error {
            return ServerFnError::new(crate::auth::too_many(wait));
        }
        ServerFnError::new(match error {
            AuthError::InvalidCredentials => "The password is wrong.",
            AuthError::WrongCode => "Wrong code. Enter the code your app shows now.",
            AuthError::TwoFactorOn => "Two-factor sign-in is already on.",
            AuthError::TwoFactorOff => "Two-factor sign-in is not on. Start again.",
            error => {
                leptos::logging::error!("two-factor change failed: {error}");
                "That didn't work. Please try again later."
            }
        })
    }
}

/// The signed-in user's two-factor status.
#[server(endpoint = "two_factor_status")]
pub async fn two_factor_status() -> Result<TwoFactorInfo, ServerFnError> {
    let (services, user) = crate::auth::signed_in()?;
    let status = larder_service::two_factor_status(&services.database, &user)
        .await
        .map_err(|error| server::two_factor_error(error.into()))?;
    Ok(TwoFactorInfo {
        enabled: status.enabled,
        recovery_left: status.recovery_left,
    })
}

/// Starts the setup after checking the password: a new secret for the app.
#[server(endpoint = "start_two_factor")]
pub async fn start_two_factor(password: String) -> Result<TwoFactorSetupInfo, ServerFnError> {
    let (services, user) = crate::auth::signed_in()?;
    let setup = larder_service::start_two_factor(
        &services.database,
        &services.attempts,
        crate::auth::client_address(),
        &user,
        &password,
    )
    .await
    .map_err(server::two_factor_error)?;
    Ok(TwoFactorSetupInfo {
        key: setup.key,
        uri: setup.uri,
        qr_svg: setup.qr_svg,
    })
}

/// Turns two-factor sign-in on with a code from the app; returns the
/// recovery codes. The user's other sessions end.
#[server(endpoint = "confirm_two_factor")]
pub async fn confirm_two_factor(code: String) -> Result<IssuedCodes, ServerFnError> {
    let (services, user) = crate::auth::signed_in()?;
    let parts = expect_context::<http::request::Parts>();
    let token = larder_service::session_token_from_headers(&parts.headers)
        .ok_or_else(|| ServerFnError::new("Your session has ended. Please log in again."))?;
    larder_service::confirm_two_factor(&services.database, &user, &code, &token)
        .await
        .map(|issued| IssuedCodes {
            codes: issued.codes,
        })
        .map_err(server::two_factor_error)
}

/// New recovery codes after checking the password.
#[server(endpoint = "new_recovery_codes")]
pub async fn new_recovery_codes(password: String) -> Result<IssuedCodes, ServerFnError> {
    let (services, user) = crate::auth::signed_in()?;
    larder_service::replace_recovery_codes(
        &services.database,
        &services.attempts,
        crate::auth::client_address(),
        &user,
        &password,
    )
    .await
    .map(|issued| IssuedCodes {
        codes: issued.codes,
    })
    .map_err(server::two_factor_error)
}

/// Turns two-factor sign-in off after checking the password.
#[server(endpoint = "turn_off_two_factor")]
pub async fn turn_off_two_factor(password: String) -> Result<(), ServerFnError> {
    let (services, user) = crate::auth::signed_in()?;
    larder_service::turn_off_two_factor(
        &services.database,
        &services.attempts,
        crate::auth::client_address(),
        &user,
        &password,
    )
    .await
    .map_err(server::two_factor_error)
}

/// The settings page's two-factor section.
#[component]
pub fn TwoFactorSection() -> impl IntoView {
    let start = ServerAction::<StartTwoFactor>::new();
    let confirm = ServerAction::<ConfirmTwoFactor>::new();
    let renew = ServerAction::<NewRecoveryCodes>::new();
    let off = ServerAction::<TurnOffTwoFactor>::new();
    let status = Resource::new(
        move || {
            (
                confirm.version().get(),
                renew.version().get(),
                off.version().get(),
            )
        },
        |_| two_factor_status(),
    );
    // A finished or abandoned setup must not show its old QR code again.
    Effect::new(move |_| {
        let done = confirm.value().with(|value| matches!(value, Some(Ok(_))))
            || off.value().with(|value| matches!(value, Some(Ok(()))));
        if done {
            start.value().set(None);
        }
    });
    Effect::new(move |_| {
        if off.value().with(|value| matches!(value, Some(Ok(())))) {
            confirm.value().set(None);
            renew.value().set(None);
        }
    });
    // Codes just made, from turning it on or from new ones; shown once.
    let fresh_codes = move || {
        let codes = |value: Option<Result<IssuedCodes, ServerFnError>>| {
            value.and_then(Result::ok).map(|issued| issued.codes)
        };
        codes(renew.value().get()).or_else(|| codes(confirm.value().get()))
    };
    view! {
        <section class="settings-section two-factor">
            <h2>"Two-factor sign-in"</h2>
            {move || fresh_codes().map(|codes| view! { <RecoveryCodes codes/> })}
            <Transition fallback=|| view! { <p class="muted">"Loading…"</p> }>
                {move || status.get().map(|result| match result {
                    Ok(info) if info.enabled => view! { <TwoFactorOn info renew off/> }.into_any(),
                    Ok(_) => view! { <TwoFactorOff start confirm/> }.into_any(),
                    Err(error) => view! { <p class="form-error">{error_message(&error)}</p> }.into_any(),
                })}
            </Transition>
        </section>
    }
}

/// Off: the password form that starts the setup, then the app's QR code and
/// the form for its first code.
#[component]
fn TwoFactorOff(
    start: ServerAction<StartTwoFactor>,
    confirm: ServerAction<ConfirmTwoFactor>,
) -> impl IntoView {
    let setup = move || start.value().get().and_then(Result::ok);
    move || {
        match setup() {
        None => view! {
            <p class="muted">
                "Off. With it on, signing in also asks for a code from an authenticator app on your phone."
            </p>
            <ActionForm action=start attr:class="narrow-form">
                <label class="field">
                    <span>"Current password"</span>
                    <input type="password" name="password" autocomplete="current-password" required/>
                </label>
                <ActionError value=start.value()/>
                <button type="submit" class="button" disabled=move || start.pending().get()>
                    "Turn on"
                </button>
            </ActionForm>
        }
        .into_any(),
        Some(setup) => view! {
            <ol class="setup-steps">
                <li>"Scan this code with your authenticator app, or enter the key by hand."</li>
                <li>"Enter the six-digit code the app then shows."</li>
            </ol>
            <div class="totp-qr" inner_html=setup.qr_svg></div>
            <p class="totp-key">
                "Key: " <code>{grouped(&setup.key)}</code>
                " · " <a href=setup.uri>"Open in an app on this device"</a>
            </p>
            <ActionForm action=confirm attr:class="narrow-form">
                <label class="field">
                    <span>"Code from the app"</span>
                    <input type="text" name="code" autocomplete="one-time-code" inputmode="numeric" required/>
                </label>
                <ActionError value=confirm.value()/>
                <button type="submit" class="button" disabled=move || confirm.pending().get()>
                    "Confirm"
                </button>
            </ActionForm>
        }
        .into_any(),
    }
    }
}

/// On: recovery codes left, new ones, and turning it off.
#[component]
fn TwoFactorOn(
    info: TwoFactorInfo,
    renew: ServerAction<NewRecoveryCodes>,
    off: ServerAction<TurnOffTwoFactor>,
) -> impl IntoView {
    let left = match info.recovery_left {
        1 => "1 recovery code left.".to_owned(),
        count => format!("{count} recovery codes left."),
    };
    view! {
        <p class="two-factor-on">
            <strong>"On."</strong> " Signing in asks for a code from your authenticator app. " {left}
        </p>
        <crate::security_keys::SecurityKeys/>
        <ActionForm action=renew attr:class="narrow-form">
            <label class="field">
                <span>"Current password"</span>
                <input type="password" name="password" autocomplete="current-password" required/>
            </label>
            <ActionError value=renew.value()/>
            <button type="submit" class="button" disabled=move || renew.pending().get()>
                "New recovery codes"
            </button>
        </ActionForm>
        <ActionForm action=off attr:class="narrow-form">
            <label class="field">
                <span>"Current password"</span>
                <input type="password" name="password" autocomplete="current-password" required/>
            </label>
            <ActionError value=off.value()/>
            <button type="submit" class="button danger" disabled=move || off.pending().get()>
                "Turn off"
            </button>
        </ActionForm>
    }
}

/// Recovery codes just made.
#[component]
fn RecoveryCodes(codes: Vec<String>) -> impl IntoView {
    view! {
        <div class="recovery-codes" role="status">
            <p>
                <strong>"Your recovery codes."</strong>
                " Keep them somewhere safe: each lets you sign in once without your phone. They are not shown again."
            </p>
            <ol>{codes.into_iter().map(|code| view! { <li><code>{code}</code></li> }).collect_view()}</ol>
        </div>
    }
}

/// `key` in groups of four letters, easier to type.
fn grouped(key: &str) -> String {
    key.as_bytes()
        .chunks(4)
        .map(|group| String::from_utf8_lossy(group).into_owned())
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_grouped() {
        assert_eq!(grouped("ABCDEFGHIJ"), "ABCD EFGH IJ", "groups of four");
        assert_eq!(grouped(""), "", "nothing");
    }
}
