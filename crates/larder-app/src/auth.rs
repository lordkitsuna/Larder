//! Server functions for logging in and out and asking who is signed in.

use leptos::prelude::*;

use crate::user_info::UserInfo;

/// Checks the credentials, sets the session cookie and redirects home.
#[server(endpoint = "login")]
pub async fn log_in(username: String, password: String) -> Result<(), ServerFnError> {
    use larder_service::AuthError;
    use larder_service::Services;

    let services = expect_context::<Services>();
    match larder_service::log_in(&services.database, &username, &password).await {
        Ok((token, _)) => {
            let cookie = larder_service::session_cookie(
                &token,
                larder_service::SESSION_LIFETIME,
                services.cookie_scheme,
            );
            expect_context::<leptos_axum::ResponseOptions>()
                .insert_header(http::header::SET_COOKIE, cookie);
            leptos_axum::redirect("/");
            Ok(())
        }
        Err(AuthError::InvalidCredentials) => {
            Err(ServerFnError::new("Wrong username or password."))
        }
        Err(error) => {
            leptos::logging::error!("login failed: {error}");
            Err(ServerFnError::new(
                "Logging in failed. Please try again later.",
            ))
        }
    }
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

/// The signed-in user, if any.
#[server(endpoint = "current_user")]
pub async fn current_user() -> Result<Option<UserInfo>, ServerFnError> {
    use larder_service::CurrentUser;

    let parts = expect_context::<http::request::Parts>();
    let user = parts
        .extensions
        .get::<CurrentUser>()
        .and_then(|CurrentUser(user)| user.as_ref());
    Ok(user.map(|user| UserInfo {
        username: user.username.to_string(),
        display_name: user.display_name.clone(),
        is_admin: user.role.is_admin(),
    }))
}

/// The message to show for a failed server function call.
pub fn error_message(error: &ServerFnError) -> String {
    match error {
        ServerFnError::ServerError(message) => message.clone(),
        other => other.to_string(),
    }
}
