//! Server functions for logging in and out and asking who is signed in.

use leptos::prelude::*;

use crate::user_info::UserInfo;

/// Checks the credentials, sets the session cookie and redirects home. With
/// two-factor sign-in on, it sets the challenge cookie instead and sends the
/// visitor to the code form (D-063).
#[server(endpoint = "login")]
pub async fn log_in(username: String, password: String) -> Result<(), ServerFnError> {
    use larder_service::AuthError;
    use larder_service::Services;
    use larder_service::SignIn;

    let services = expect_context::<Services>();
    let from = crate::auth::client_address();
    let result = larder_service::log_in_limited(
        &services.database,
        &services.attempts,
        from,
        &username,
        &password,
    )
    .await;
    let response = expect_context::<leptos_axum::ResponseOptions>();
    match result {
        Ok(SignIn::Done(token, _)) => {
            response.insert_header(
                http::header::SET_COOKIE,
                larder_service::session_cookie(
                    &token,
                    larder_service::SESSION_LIFETIME,
                    services.cookie_scheme,
                ),
            );
            leptos_axum::redirect("/");
            Ok(())
        }
        Ok(SignIn::NeedsCode(challenge)) => {
            response.insert_header(
                http::header::SET_COOKIE,
                larder_service::login_challenge_cookie(
                    &challenge,
                    larder_service::LOGIN_CHALLENGE_LIFETIME,
                    services.cookie_scheme,
                ),
            );
            leptos_axum::redirect(CODE_STEP_PATH);
            Ok(())
        }
        Err(AuthError::InvalidCredentials) => {
            Err(ServerFnError::new("Wrong username or password."))
        }
        Err(AuthError::TooManyAttempts(wait)) => Err(ServerFnError::new(too_many(wait))),
        Err(error) => {
            leptos::logging::error!("login failed: {error}");
            Err(ServerFnError::new(
                "Logging in failed. Please try again later.",
            ))
        }
    }
}

/// The login page's second step, the code form.
#[cfg(feature = "ssr")]
const CODE_STEP_PATH: &str = "/login?step=code";

/// The second step of a sign-in: checks a code from the app or a recovery
/// code against the challenge cookie, starts the session and redirects home.
#[server(endpoint = "login_code")]
pub async fn log_in_code(code: String) -> Result<(), ServerFnError> {
    use larder_service::AuthError;
    use larder_service::Services;

    let services = expect_context::<Services>();
    let parts = expect_context::<http::request::Parts>();
    let response = expect_context::<leptos_axum::ResponseOptions>();
    let expired = || ServerFnError::new("The sign-in has expired. Please start again.");
    let challenge =
        larder_service::login_challenge_from_headers(&parts.headers).ok_or_else(expired)?;
    let result = larder_service::log_in_code(
        &services.database,
        &services.attempts,
        crate::auth::client_address(),
        &challenge,
        &code,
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
            leptos_axum::redirect("/");
            Ok(())
        }
        Err(AuthError::WrongCode) => Err(ServerFnError::new(
            "Wrong code. Use the newest code from your app, or an unused recovery code.",
        )),
        Err(AuthError::SignInExpired) => {
            response.insert_header(
                http::header::SET_COOKIE,
                larder_service::clear_login_challenge_cookie(services.cookie_scheme),
            );
            Err(expired())
        }
        Err(AuthError::TooManyAttempts(wait)) => Err(ServerFnError::new(too_many_codes(wait))),
        Err(error) => {
            leptos::logging::error!("login code check failed: {error}");
            Err(ServerFnError::new(
                "Logging in failed. Please try again later.",
            ))
        }
    }
}

/// Drops a sign-in waiting for its code and goes back to the password form.
#[server(endpoint = "login_restart")]
pub async fn restart_log_in() -> Result<(), ServerFnError> {
    use larder_service::Services;

    let services = expect_context::<Services>();
    let parts = expect_context::<http::request::Parts>();
    if let Some(challenge) = larder_service::login_challenge_from_headers(&parts.headers) {
        larder_service::cancel_log_in(&services.database, &challenge)
            .await
            .map_err(|error| {
                leptos::logging::error!("dropping a sign-in failed: {error}");
                ServerFnError::new("Please try again.")
            })?;
    }
    expect_context::<leptos_axum::ResponseOptions>().insert_header(
        http::header::SET_COOKIE,
        larder_service::clear_login_challenge_cookie(services.cookie_scheme),
    );
    leptos_axum::redirect("/login");
    Ok(())
}

/// Where the current request came from, as the server recorded it (D-038).
#[cfg(feature = "ssr")]
pub fn client_address() -> Option<larder_service::ClientAddress> {
    use_context::<http::request::Parts>().and_then(|parts| {
        parts
            .extensions
            .get::<larder_service::ClientAddress>()
            .copied()
    })
}

/// The message for too many wrong passwords.
#[cfg(feature = "ssr")]
pub fn too_many(wait: larder_service::TooManyAttempts) -> String {
    format!("Too many wrong passwords. {}", try_again_in(wait))
}

/// The message for too many wrong codes.
#[cfg(feature = "ssr")]
pub(crate) fn too_many_codes(wait: larder_service::TooManyAttempts) -> String {
    format!("Too many wrong codes. {}", try_again_in(wait))
}

/// "Please try again in N minutes." for the wait the limit asks.
#[cfg(feature = "ssr")]
fn try_again_in(wait: larder_service::TooManyAttempts) -> String {
    let minutes = wait.0.as_secs().div_ceil(60).max(1);
    let unit = if minutes == 1 { "minute" } else { "minutes" };
    format!("Please try again in {minutes} {unit}.")
}

/// Ends the session, clears the cookie and redirects to the login page.
#[server(endpoint = "logout")]
pub async fn log_out() -> Result<(), ServerFnError> {
    use larder_service::Services;

    let services = expect_context::<Services>();
    let parts = expect_context::<http::request::Parts>();
    if let Some(token) = larder_service::session_token_from_headers(&parts.headers) {
        larder_service::log_out(&services.database, &token)
            .await
            .map_err(|error| {
                leptos::logging::error!("logout failed: {error}");
                ServerFnError::new("Logging out failed. Please try again.")
            })?;
    }
    expect_context::<leptos_axum::ResponseOptions>().insert_header(
        http::header::SET_COOKIE,
        larder_service::clear_session_cookie(services.cookie_scheme),
    );
    leptos_axum::redirect("/login");
    Ok(())
}

/// Changes the signed-in user's password; their other sessions end.
#[server(endpoint = "change_password")]
pub async fn change_password(
    current_password: String,
    new_password: String,
    repeat_password: String,
) -> Result<(), ServerFnError> {
    use larder_service::AuthError;

    if new_password != repeat_password {
        return Err(ServerFnError::new("The new passwords differ."));
    }
    let (services, user) = signed_in()?;
    let parts = expect_context::<http::request::Parts>();
    let token =
        larder_service::session_token_from_headers(&parts.headers).ok_or_else(session_ended)?;
    let result = larder_service::change_password(
        &services.database,
        &services.attempts,
        client_address(),
        &user,
        &current_password,
        &new_password,
        &token,
    )
    .await;
    match result {
        Ok(()) => Ok(()),
        Err(AuthError::InvalidCredentials) => {
            Err(ServerFnError::new("The current password is wrong."))
        }
        Err(AuthError::TooManyAttempts(wait)) => Err(ServerFnError::new(too_many(wait))),
        Err(AuthError::PasswordTooShort) => Err(ServerFnError::new(format!(
            "The new password needs at least {} characters.",
            larder_service::MIN_PASSWORD_LENGTH
        ))),
        Err(AuthError::PasswordTooLong) => Err(ServerFnError::new(format!(
            "The new password may be at most {} bytes long.",
            larder_service::MAX_PASSWORD_LENGTH
        ))),
        Err(error) => {
            leptos::logging::error!("password change failed: {error}");
            Err(ServerFnError::new(
                "Changing the password failed. Please try again later.",
            ))
        }
    }
}

/// The signed-in user, if any.
#[server(endpoint = "current_user")]
pub async fn current_user() -> Result<Option<UserInfo>, ServerFnError> {
    use larder_service::CurrentUser;

    let parts = expect_context::<http::request::Parts>();
    let user = parts
        .extensions
        .get::<CurrentUser>()
        .and_then(|CurrentUser(user)| user.clone());
    let Some(user) = user else {
        return Ok(None);
    };
    let services = expect_context::<larder_service::Services>();
    let space = larder_service::my_space(&services.database, &user)
        .await
        .map_err(crate::files_api::server::files_error)?;
    Ok(Some(UserInfo {
        username: user.username.to_string(),
        display_name: user.display_name.clone(),
        is_admin: user.role.is_admin(),
        space,
    }))
}

/// The services and the signed-in user, for server functions that need one.
#[cfg(feature = "ssr")]
pub(crate) fn signed_in()
-> Result<(larder_service::Services, larder_service::UserRecord), ServerFnError> {
    use larder_service::CurrentUser;

    let parts = expect_context::<http::request::Parts>();
    let user = parts
        .extensions
        .get::<CurrentUser>()
        .and_then(|CurrentUser(user)| user.clone())
        .ok_or_else(session_ended)?;
    Ok((expect_context::<larder_service::Services>(), user))
}

#[cfg(feature = "ssr")]
fn session_ended() -> ServerFnError {
    ServerFnError::new("Your session has ended. Please log in again.")
}

/// The message to show for a failed server function call.
pub fn error_message(error: &ServerFnError) -> String {
    match error {
        ServerFnError::ServerError(message) => message.clone(),
        other => other.to_string(),
    }
}
