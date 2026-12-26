//! Account settings: the password and two-factor sign-in (D-063).

use leptos::prelude::*;
use leptos_meta::Title;

use crate::auth::ChangePassword;
use crate::auth::error_message;
use crate::two_factor::TwoFactorSection;

/// Password change form. Other sessions of the user end when it succeeds.
#[component]
pub fn SettingsPage() -> impl IntoView {
    let change = ServerAction::<ChangePassword>::new();
    let outcome = move || {
        change.value().get().map(|result| match result {
            Ok(()) => view! {
                <p class="form-success" role="status">
                    "Password changed. Your other sessions have been logged out."
                </p>
            }
            .into_any(),
            Err(error) => {
                view! { <p class="form-error" role="alert">{error_message(&error)}</p> }.into_any()
            }
        })
    };

    view! {
        <Title text="Settings · Larder"/>
        <div class="pane-title">
            <h1>"Settings"</h1>
        </div>
        <section class="settings-section">
            <h2>"Password"</h2>
            <ActionForm action=change attr:class="narrow-form">
                <label class="field">
                    <span>"Current password"</span>
                    <input type="password" name="current_password" autocomplete="current-password" required/>
                </label>
                <label class="field">
                    <span>"New password"</span>
                    <input type="password" name="new_password" autocomplete="new-password" required minlength="8"/>
                </label>
                <label class="field">
                    <span>"Repeat new password"</span>
                    <input type="password" name="repeat_password" autocomplete="new-password" required minlength="8"/>
                </label>
                {outcome}
                <button type="submit" class="button" disabled=move || change.pending().get()>
                    "Change password"
                </button>
            </ActionForm>
        </section>
        <TwoFactorSection/>
    }
}
