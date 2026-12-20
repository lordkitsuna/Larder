//! The login page, shown without the app frame.

use leptos::prelude::*;
use leptos_meta::Title;

use crate::auth::LogIn;
use crate::auth::error_message;

/// Username and password form. Works without JavaScript too: the form posts to
/// the server function, which redirects.
#[component]
pub fn LoginPage() -> impl IntoView {
    let log_in = ServerAction::<LogIn>::new();
    let error = move || {
        log_in
            .value()
            .get()
            .and_then(Result::err)
            .map(|error| error_message(&error))
    };

    view! {
        <Title text="Log in · Larder"/>
        <div class="login-page">
            <div class="login-card">
                <h1 class="logo">"Larder"</h1>
                <ActionForm action=log_in>
                    <label class="field">
                        <span>"Username"</span>
                        <input type="text" name="username" autocomplete="username" required autofocus/>
                    </label>
                    <label class="field">
                        <span>"Password"</span>
                        <input type="password" name="password" autocomplete="current-password" required/>
                    </label>
                    {move || error().map(|message| view! { <p class="form-error" role="alert">{message}</p> })}
                    <button type="submit" class="button wide" disabled=move || log_in.pending().get()>
                        "Log in"
                    </button>
                </ActionForm>
            </div>
        </div>
    }
}
