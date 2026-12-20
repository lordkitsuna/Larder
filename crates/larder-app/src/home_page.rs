//! Placeholder start page until the library list exists (PLAN.md phase 3).

use leptos::prelude::*;

/// Start page: the user's libraries (none yet).
#[component]
pub fn HomePage() -> impl IntoView {
    view! {
        <div class="pane-title">
            <h1>"My Libraries"</h1>
        </div>
        <p class="empty">"No libraries yet."</p>
    }
}
