//! The login page, shown without the app frame.

use leptos::prelude::*;
use leptos_meta::Title;
use leptos_router::hooks::use_query_map;

use crate::auth::LogIn;
use crate::auth::LogInCode;
use crate::auth::RestartLogIn;
use crate::libraries_page::ActionError;
use crate::security_keys::KeySignIn;

/// Username and password form, then, with two-factor sign-in on, the code
/// form (`?step=code`, D-063). Works without JavaScript too: the forms post
/// to the server functions, which redirect.
#[component]
pub fn LoginPage() -> impl IntoView {
    let query = use_query_map();
    let code_step = move || query.read().get("step").as_deref() == Some("code");
    view! {
        <Title text="Log in · Larder"/>
        <div class="login-page">
            <div class="login-card">
                <h1 class="logo">"Larder"</h1>
                {move || if code_step() { view! { <CodeForm/> }.into_any() } else { view! { <PasswordForm/> }.into_any() }}
            </div>
        </div>
    }
}

/// The first step: username and password.
#[component]
fn PasswordForm() -> impl IntoView {
    let log_in = ServerAction::<LogIn>::new();
    view! {
        <ActionForm action=log_in>
            <label class="field">
                <span>"Username"</span>
                <input type="text" name="username" autocomplete="username" required autofocus/>
            </label>
            <label class="field">
                <span>"Password"</span>
                <input type="password" name="password" autocomplete="current-password" required/>
            </label>
            <ActionError value=log_in.value()/>
            <button type="submit" class="button wide" disabled=move || log_in.pending().get()>
                "Log in"
            </button>
        </ActionForm>
    }
}

/// The second step: a code from the authenticator app or a recovery code.
#[component]
fn CodeForm() -> impl IntoView {
    let log_in = ServerAction::<LogInCode>::new();
    let restart = ServerAction::<RestartLogIn>::new();
    view! {
        <ActionForm action=log_in attr:class="code-form">
            <p class="muted">"Two-factor sign-in is on for this account."</p>
            <label class="field">
                <span>"Code from your authenticator app"</span>
                <input type="text" name="code" autocomplete="one-time-code" required autofocus
                    spellcheck="false" autocapitalize="off"/>
            </label>
            <p class="muted">"No phone? Enter one of your recovery codes instead."</p>
            <ActionError value=log_in.value()/>
            <button type="submit" class="button wide" disabled=move || log_in.pending().get()>
                "Verify"
            </button>
        </ActionForm>
        <KeySignIn/>
        <ActionForm action=restart attr:class="restart-form">
            <button type="submit" class="link-button">"Start again"</button>
        </ActionForm>
    }
}
