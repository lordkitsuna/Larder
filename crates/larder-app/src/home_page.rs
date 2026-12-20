//! Placeholder start page until the library list exists (PLAN.md phase 3).

use leptos::prelude::*;

/// Start page. The counter only proves that hydration works.
#[component]
pub fn HomePage() -> impl IntoView {
    let (clicks, set_clicks) = signal(0_u32);

    view! {
        <div class="pane-title">
            <h1>"My Libraries"</h1>
        </div>
        <p class="empty">"No libraries yet."</p>
        <button class="button" on:click=move |_| *set_clicks.write() += 1>
            "Hydration check: " {clicks}
        </button>
    }
}
