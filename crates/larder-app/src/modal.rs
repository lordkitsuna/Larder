//! A modal dialog box.

use leptos::prelude::*;

/// Dialog with a title and a close button, over a dimmed page. Clicking the
/// backdrop or pressing Escape closes it.
#[component]
pub fn Modal(
    title: String,
    #[prop(into)] on_close: Callback<()>,
    children: Children,
) -> impl IntoView {
    let label = title.clone();
    view! {
        <div
            class="modal-backdrop"
            on:click=move |_| on_close.run(())
            on:keydown=move |event| {
                if event.key() == "Escape" {
                    on_close.run(());
                }
            }
        >
            <div
                class="modal"
                role="dialog"
                aria-modal="true"
                aria-label=label
                on:click=|event| event.stop_propagation()
            >
                <div class="modal-header">
                    <h2>{title}</h2>
                    <button type="button" class="modal-close" aria-label="Close" on:click=move |_| on_close.run(())>
                        "×"
                    </button>
                </div>
                {children()}
            </div>
        </div>
    }
}
