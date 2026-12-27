//! The dialog where a user makes, sees, changes or deletes their links to
//! a file or folder (D-035): a download link, which for folders may take
//! uploads too (D-060), and for folders an upload link (D-037).

use leptos::prelude::*;

use crate::auth::error_message;
use crate::format::utc_date_time;
use crate::libraries_page::ActionError;
use crate::links_api::CreateLink;
use crate::links_api::DeleteLink;
use crate::links_api::EditLink;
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
            <LinkSection library_id=library_id.clone() path=path.clone() kind="upload" is_folder origin/>
        }
    });
    view! {
        <Modal title=format!("Share links for {name}") on_close>
            {is_folder.then(|| view! { <h3 class="share-heading">"Download link"</h3> })}
            <LinkSection library_id=library_id.clone() path=path.clone() kind="download" is_folder origin/>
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
    is_folder: bool,
    origin: RwSignal<String>,
) -> impl IntoView {
    let create = ServerAction::<CreateLink>::new();
    let edit = ServerAction::<EditLink>::new();
    let delete = ServerAction::<DeleteLink>::new();
    let place = StoredValue::new((library_id, path));
    // The password typed last, and the link's password once that was saved:
    // known only here, right after, for "Copy link and password" (D-060).
    let typed = RwSignal::new(String::new());
    let password = RwSignal::new(None::<String>);
    // Each saved form is replaced by an empty one, so what was typed is
    // taken once: a later form must not hand it to another link.
    Effect::new(move |_| {
        if let Some(Ok(link)) = create.value().get() {
            let text = typed.get_untracked();
            typed.set(String::new());
            password.set((link.has_password && !text.is_empty()).then_some(text));
        }
    });
    Effect::new(move |_| {
        if let Some(Ok(link)) = edit.value().get() {
            let text = typed.get_untracked();
            typed.set(String::new());
            if !link.has_password {
                password.set(None);
            } else if !text.is_empty() {
                password.set(Some(text));
            }
        }
    });
    Effect::new(move |_| {
        if delete.version().get() > 0 {
            typed.set(String::new());
            password.set(None);
        }
    });
    let link = Resource::new(
        move || {
            (
                create.version().get(),
                edit.version().get(),
                delete.version().get(),
            )
        },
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
                    Ok(Some(link)) => view! { <ExistingLink link is_folder origin edit delete typed password/> }.into_any(),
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
                                            placeholder="8 characters or more"
                                            on:input=move |event| typed.set(event_target_value(&event))/>
                                    </label>
                                    <label class="field">
                                        <span>"Expires in days (optional)"</span>
                                        <input type="number" name="expire_days" min="1" max="3650" placeholder="Never"/>
                                    </label>
                                </div>
                                {(kind == "download" && is_folder).then(|| view! {
                                    <label class="check-field">
                                        <input type="checkbox" name="allow_upload"/>
                                        <span>"Visitors can also upload files"</span>
                                    </label>
                                })}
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
#[allow(clippy::too_many_arguments)]
fn ExistingLink(
    link: LinkInfo,
    is_folder: bool,
    origin: RwSignal<String>,
    edit: ServerAction<EditLink>,
    delete: ServerAction<DeleteLink>,
    typed: RwSignal<String>,
    password: RwSignal<Option<String>>,
) -> impl IntoView {
    let href = StoredValue::new(link.href());
    let url = move || format!("{}{}", origin.get(), href.get_value());
    let copied = RwSignal::new(false);
    let copied_both = RwSignal::new(false);
    let editing = RwSignal::new(false);
    let expiry = match link.expires_at {
        Some(at) => format!("Expires {}", utc_date_time(at)),
        None => "Never expires".to_owned(),
    };
    let protection = if link.has_password {
        "password protected"
    } else {
        "no password"
    };
    let counts = if link.kind == "upload" {
        format!("{} visits", link.views)
    } else {
        format!("{} views · {} downloads", link.views, link.downloads)
    };
    let uploads = link.allows_upload.then_some(" · uploads allowed");
    let can_take_uploads = link.kind == "download" && is_folder;
    let LinkInfo {
        token,
        has_password,
        expires_at,
        allows_upload,
        ..
    } = link;
    let delete_token = token.clone();
    let token = StoredValue::new(token);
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
            <button type="button" class="button subtle" aria-expanded=move || editing.get().to_string()
                on:click=move |_| editing.update(|open| *open = !*open)>"Edit"</button>
            <button type="button" class="button subtle"
                on:click=move |_| { delete.dispatch(DeleteLink { token: delete_token.clone() }); }>
                "Delete"
            </button>
        </div>
        {move || password.get().map(|secret| view! {
            <p class="link-password-copy">
                <button type="button" class="button subtle" on:click=move |_| {
                    let text = format!("{}\nPassword: {secret}", url());
                    let _ = window().navigator().clipboard().write_text(&text);
                    copied_both.set(true);
                }>{move || if copied_both.get() { "Copied link and password" } else { "Copy link and password" }}</button>
                <span class="muted">" The password can't be shown again later."</span>
            </p>
        })}
        <p class="muted link-facts">{expiry} " · " {protection} " · " {counts} {uploads}</p>
        <ActionError value=delete.value()/>
        <Show when=move || editing.get()>
            <ActionForm action=edit attr:class="link-form link-edit">
                <input type="hidden" name="token" value=token.get_value()/>
                <div class="link-options">
                    <label class="field">
                        <span>{if has_password { "New password" } else { "Password" }}</span>
                        <input type="password" name="password" autocomplete="new-password" minlength="8"
                            placeholder=if has_password { "Unchanged" } else { "None" }
                            on:input=move |event| typed.set(event_target_value(&event))/>
                    </label>
                    <label class="field">
                        <span>"Expires in days from now"</span>
                        <input type="number" name="expire_days" min="1" max="3650"
                            placeholder=if expires_at.is_some() { "Unchanged" } else { "Never" }/>
                    </label>
                </div>
                {has_password.then(|| view! {
                    <label class="check-field">
                        <input type="checkbox" name="remove_password"/>
                        <span>"Remove the password"</span>
                    </label>
                })}
                {expires_at.is_some().then(|| view! {
                    <label class="check-field">
                        <input type="checkbox" name="never_expires"/>
                        <span>"Never expires"</span>
                    </label>
                })}
                {can_take_uploads.then(|| view! {
                    <input type="hidden" name="upload_option" value="1"/>
                    <label class="check-field">
                        <input type="checkbox" name="allow_upload" checked=allows_upload/>
                        <span>"Visitors can also upload files"</span>
                    </label>
                })}
                <ActionError value=Signal::derive(move || edit.value().get().map(|result| result.map(|_| ())))/>
                <button type="submit" class="button" disabled=move || edit.pending().get()>"Save"</button>
            </ActionForm>
        </Show>
    }
}
