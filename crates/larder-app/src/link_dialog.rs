//! The dialog where a user makes, sees or deletes their download link to a
//! file or folder (D-035).

use leptos::prelude::*;

use crate::auth::error_message;
use crate::format::utc_date_time;
use crate::libraries_page::ActionError;
use crate::links_api::CreateLink;
use crate::links_api::DeleteLink;
use crate::links_api::LinkInfo;
use crate::links_api::item_link;
use crate::modal::Modal;

#[component]
pub fn LinkDialog(
    library_id: String,
    path: String,
    name: String,
    on_close: Callback<()>,
) -> impl IntoView {
    let create = ServerAction::<CreateLink>::new();
    let delete = ServerAction::<DeleteLink>::new();
    let place = StoredValue::new((library_id, path));
    let link = Resource::new(
        move || (create.version().get(), delete.version().get()),
        move |_| {
            let (library_id, path) = place.get_value();
            item_link(library_id, path)
        },
    );
    // The page's own address, for the full link; known in the browser only.
    let origin = RwSignal::new(String::new());
    Effect::new(move |_| {
        origin.set(window().location().origin().unwrap_or_default());
    });
    view! {
        <Modal title=format!("Share link for {name}") on_close>
            <Transition fallback=|| view! { <p class="muted">"Loading…"</p> }>
                {move || link.get().map(|result| match result {
                    Err(error) => view! { <p class="form-error">{error_message(&error)}</p> }.into_any(),
                    Ok(Some(link)) => view! { <ExistingLink link origin delete/> }.into_any(),
                    Ok(None) => {
                        let (library_id, path) = place.get_value();
                        view! {
                            <ActionForm action=create attr:class="link-form">
                                <input type="hidden" name="library_id" value=library_id/>
                                <input type="hidden" name="path" value=path/>
                                <p class="muted">"Anyone with the link can view and download it."</p>
                                <label class="field">
                                    <span>"Password (optional, at least 8 characters)"</span>
                                    <input type="password" name="password" autocomplete="new-password" minlength="8"/>
                                </label>
                                <label class="field">
                                    <span>"Expires after days (optional)"</span>
                                    <input type="number" name="expire_days" min="1" max="3650" placeholder="Never"/>
                                </label>
                                <ActionError value=Signal::derive(move || create.value().get().map(|result| result.map(|_| ())))/>
                                <div class="dialog-buttons">
                                    <button type="button" class="button subtle" on:click=move |_| on_close.run(())>"Cancel"</button>
                                    <button type="submit" class="button" disabled=move || create.pending().get()>"Create link"</button>
                                </div>
                            </ActionForm>
                        }
                        .into_any()
                    }
                })}
            </Transition>
        </Modal>
    }
}

#[component]
fn ExistingLink(
    link: LinkInfo,
    origin: RwSignal<String>,
    delete: ServerAction<DeleteLink>,
) -> impl IntoView {
    let href = StoredValue::new(link.href());
    let url = move || format!("{}{}", origin.get(), href.get_value());
    let copied = RwSignal::new(false);
    let expiry = match link.expires_at {
        Some(at) => format!("Expires {}", utc_date_time(at)),
        None => "Never expires".to_owned(),
    };
    let password = if link.has_password {
        "password protected"
    } else {
        "no password"
    };
    let token = link.token.clone();
    view! {
        <div class="link-url">
            <input type="text" class="link-url-field" readonly aria-label="Link" prop:value=url
                on:focus=move |event| {
                    use wasm_bindgen::JsCast;
                    if let Some(input) = event
                        .target()
                        .and_then(|target| target.dyn_into::<web_sys::HtmlInputElement>().ok())
                    {
                        input.select();
                    }
                }/>
            <button type="button" class="button" on:click=move |_| {
                let _ = window().navigator().clipboard().write_text(&url());
                copied.set(true);
            }>{move || if copied.get() { "Copied" } else { "Copy" }}</button>
        </div>
        <p class="muted link-facts">
            {expiry} " · " {password} " · "
            {link.views} " views · " {link.downloads} " downloads"
        </p>
        <ActionError value=delete.value()/>
        <div class="dialog-buttons">
            <button type="button" class="button subtle"
                on:click=move |_| { delete.dispatch(DeleteLink { token: token.clone() }); }>
                "Delete link"
            </button>
        </div>
    }
}
