//! The dialog where a user makes, sees or deletes their links to a file or
//! folder (D-035): a download link, and for folders an upload link (D-037).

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
    is_folder: bool,
    on_close: Callback<()>,
) -> impl IntoView {
    // The page's own address, for the full link; known in the browser only.
    let origin = RwSignal::new(String::new());
    Effect::new(move |_| {
        origin.set(window().location().origin().unwrap_or_default());
    });
    let upload = is_folder.then(|| {
        view! {
            <h3 class="share-heading">"Upload link"</h3>
            <LinkSection library_id=library_id.clone() path=path.clone() kind="upload" origin/>
        }
    });
    view! {
        <Modal title=format!("Share links for {name}") on_close>
            {is_folder.then(|| view! { <h3 class="share-heading">"Download link"</h3> })}
            <LinkSection library_id=library_id.clone() path=path.clone() kind="download" origin/>
            {upload}
            <div class="dialog-buttons">
                <button type="button" class="button subtle" on:click=move |_| on_close.run(())>"Done"</button>
            </div>
        </Modal>
    }
}

/// One kind of link: the existing one, or a form to make it.
#[component]
fn LinkSection(
    library_id: String,
    path: String,
    kind: &'static str,
    origin: RwSignal<String>,
) -> impl IntoView {
    let create = ServerAction::<CreateLink>::new();
    let delete = ServerAction::<DeleteLink>::new();
    let place = StoredValue::new((library_id, path));
    let link = Resource::new(
        move || (create.version().get(), delete.version().get()),
        move |_| {
            let (library_id, path) = place.get_value();
            item_link(library_id, path, kind.to_owned())
        },
    );
    let explanation = if kind == "upload" {
        "Anyone with the link can add files to this folder, without seeing what is in it."
    } else {
        "Anyone with the link can view and download it."
    };
    view! {
        <div class=format!("link-section link-{kind}")>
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
                                <input type="hidden" name="kind" value=kind/>
                                <p class="muted">{explanation}</p>
                                <div class="link-options">
                                    <label class="field">
                                        <span>"Password (optional)"</span>
                                        <input type="password" name="password" autocomplete="new-password" minlength="8"
                                            placeholder="8 characters or more"/>
                                    </label>
                                    <label class="field">
                                        <span>"Expires in days (optional)"</span>
                                        <input type="number" name="expire_days" min="1" max="3650" placeholder="Never"/>
                                    </label>
                                </div>
                                <ActionError value=Signal::derive(move || create.value().get().map(|result| result.map(|_| ())))/>
                                <button type="submit" class="button" disabled=move || create.pending().get()>
                                    {if kind == "upload" { "Create upload link" } else { "Create link" }}
                                </button>
                            </ActionForm>
                        }
                        .into_any()
                    }
                })}
            </Transition>
        </div>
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
    let counts = if link.kind == "upload" {
        format!("{} visits", link.views)
    } else {
        format!("{} views · {} downloads", link.views, link.downloads)
    };
    let token = link.token;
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
            <button type="button" class="button subtle"
                on:click=move |_| { delete.dispatch(DeleteLink { token: token.clone() }); }>
                "Delete"
            </button>
        </div>
        <p class="muted link-facts">{expiry} " · " {password} " · " {counts}</p>
        <ActionError value=delete.value()/>
    }
}
