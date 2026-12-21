//! The views of encrypted libraries (D-039): unlocking one, making one, and
//! changing its password. All the cryptography runs in the browser.

use leptos::html::Input;
use leptos::prelude::*;
use leptos_meta::Title;

use crate::auth::error_message;
use crate::encryption::ChangeLibraryPassword;
use crate::encryption::CreateEncryptedLibrary;
use crate::encryption::forget_key;
use crate::encryption::library_key;
use crate::encryption::new_library_key;
use crate::encryption::open_library_key;
use crate::encryption::rewrap_library_key;
use crate::encryption::store_key;
use crate::encryption::stored_key;
use crate::encryption::yield_to_browser;
use crate::files_api::CreateLibrary;
use crate::files_api::LibraryInfo;
use crate::icons::LockIcon;
use crate::libraries_page::ActionError;
use crate::libraries_page::DialogButtons;
use crate::modal::Modal;

/// Shortest library password accepted.
const MIN_PASSWORD: usize = 8;

/// An encrypted library's page: a form to unlock it, or (once unlocked) its
/// contents.
#[component]
pub fn EncryptedLibrary(library: LibraryInfo) -> impl IntoView {
    let id = StoredValue::new(library.id.clone());
    // Known only in the browser: `None` until checked there.
    let unlocked = RwSignal::new(None::<bool>);
    Effect::new(move |_| unlocked.set(Some(stored_key(&id.get_value()).is_some())));
    let name = library.name;
    view! {
        <Title text=format!("{name} · Larder")/>
        <div class="pane-title">
            <h1 class="encrypted-title"><LockIcon/> {name.clone()}</h1>
            <div class="toolbar">
                {move || (unlocked.get() == Some(true)).then(|| view! {
                    <button type="button" class="button subtle" on:click=move |_| {
                        forget_key(&id.get_value());
                        unlocked.set(Some(false));
                    }>"Lock"</button>
                })}
            </div>
        </div>
        {move || match unlocked.get() {
            None => view! { <p class="empty">"Loading…"</p> }.into_any(),
            Some(false) => view! { <UnlockForm id=id.get_value() name=name.clone() unlocked/> }.into_any(),
            Some(true) => view! {
                <div class="empty-state">
                    <LockIcon/>
                    <p>"This library is unlocked in this browser."</p>
                    <p class="muted">"Its files are encrypted and decrypted here; the server never sees them."</p>
                </div>
            }
            .into_any(),
        }}
    }
}

#[component]
fn UnlockForm(id: String, name: String, unlocked: RwSignal<Option<bool>>) -> impl IntoView {
    let id = StoredValue::new(id);
    let password = NodeRef::<Input>::new();
    let remember = NodeRef::<Input>::new();
    let working = RwSignal::new(false);
    let error = RwSignal::new(None::<String>);
    let submit = move |event: leptos::ev::SubmitEvent| {
        event.prevent_default();
        let (Some(password), Some(remember)) = (password.get(), remember.get()) else {
            return;
        };
        let (typed, keep) = (password.value(), remember.checked());
        working.set(true);
        error.set(None);
        leptos::task::spawn_local(async move {
            let result = match library_key(id.get_value()).await {
                Err(failure) => Err(error_message(&failure)),
                Ok(info) => {
                    yield_to_browser().await;
                    open_library_key(&info, &typed).map_err(|_| "Wrong password.".to_owned())
                }
            };
            working.set(false);
            match result {
                Ok(key) => {
                    store_key(&id.get_value(), &key, keep);
                    unlocked.set(Some(true));
                }
                Err(message) => error.set(Some(message)),
            }
        });
    };
    view! {
        <form class="unlock-form" on:submit=submit>
            <p>{format!("{name} is encrypted. Enter its password to open it.")}</p>
            <label class="field">
                <span>"Password"</span>
                <input type="password" node_ref=password required autofocus autocomplete="current-password"/>
            </label>
            <label class="check">
                <input type="checkbox" node_ref=remember/>
                " Remember this device until I log out"
            </label>
            {move || error.get().map(|message| view! { <p class="form-error">{message}</p> })}
            <button type="submit" class="button" disabled=move || working.get()>
                {move || if working.get() { "Unlocking…" } else { "Unlock" }}
            </button>
        </form>
    }
}

/// "New Library", plain or encrypted.
#[component]
pub fn CreateLibraryDialog(
    create: ServerAction<CreateLibrary>,
    create_encrypted: ServerAction<CreateEncryptedLibrary>,
    on_close: Callback<()>,
) -> impl IntoView {
    let encrypt = RwSignal::new(false);
    let name = NodeRef::<Input>::new();
    let password = NodeRef::<Input>::new();
    let confirm = NodeRef::<Input>::new();
    let working = RwSignal::new(false);
    let error = RwSignal::new(None::<String>);
    // The new library's key, kept for this tab once the library exists.
    let made_key = StoredValue::new(None::<larder_crypto::Key>);
    Effect::new(move |_| {
        if let Some(Ok(library)) = create_encrypted.value().get()
            && let Some(key) = made_key.get_value()
        {
            store_key(&library.id, &key, false);
            made_key.set_value(None);
        }
    });
    let submit = move |event: leptos::ev::SubmitEvent| {
        event.prevent_default();
        let Some(name) = name.get().map(|input| input.value()) else {
            return;
        };
        error.set(None);
        if !encrypt.get_untracked() {
            create.dispatch(CreateLibrary { name });
            return;
        }
        let (Some(password), Some(confirm)) = (password.get(), confirm.get()) else {
            return;
        };
        let typed = password.value();
        if typed.chars().count() < MIN_PASSWORD {
            error.set(Some(format!(
                "The password needs at least {MIN_PASSWORD} characters."
            )));
            return;
        }
        if typed != confirm.value() {
            error.set(Some("The passwords don't match.".to_owned()));
            return;
        }
        working.set(true);
        leptos::task::spawn_local(async move {
            yield_to_browser().await;
            let (key, info) = new_library_key(&typed);
            made_key.set_value(Some(key));
            working.set(false);
            create_encrypted.dispatch(CreateEncryptedLibrary { name, key: info });
        });
    };
    let pending = Signal::derive(move || {
        working.get() || create.pending().get() || create_encrypted.pending().get()
    });
    // Without JavaScript the form posts a plain library to the server
    // function; with it, `submit` takes over.
    let plain_url = <CreateLibrary as leptos::server_fn::ServerFn>::url();
    view! {
        <Modal title="New Library".to_owned() on_close>
            <form method="post" action=plain_url on:submit=submit>
                <label class="field">
                    <span>"Name"</span>
                    <input type="text" name="name" node_ref=name required autofocus/>
                </label>
                <label class="check">
                    <input type="checkbox" prop:checked=move || encrypt.get()
                        on:change=move |event| encrypt.set(event_target_checked(&event))/>
                    " Encrypt"
                </label>
                <Show when=move || encrypt.get()>
                    <p class="muted encrypt-note">
                        "Files and names are encrypted in your browser with this password. "
                        <strong>"If it is forgotten, nobody can recover the library."</strong>
                    </p>
                    <label class="field">
                        <span>"Password"</span>
                        <input type="password" node_ref=password required autocomplete="new-password"/>
                    </label>
                    <label class="field">
                        <span>"Password again"</span>
                        <input type="password" node_ref=confirm required autocomplete="new-password"/>
                    </label>
                </Show>
                {move || error.get().map(|message| view! { <p class="form-error">{message}</p> })}
                <ActionError value=Signal::derive(move || create.value().get().map(|result| result.map(|_| ())))/>
                <ActionError value=Signal::derive(move || create_encrypted.value().get().map(|result| result.map(|_| ())))/>
                <DialogButtons submit="Create" on_cancel=on_close pending/>
            </form>
        </Modal>
    }
}

/// The owner sets a new password: the same key, wrapped anew.
#[component]
pub fn ChangePasswordDialog(
    library: LibraryInfo,
    action: ServerAction<ChangeLibraryPassword>,
    on_close: Callback<()>,
) -> impl IntoView {
    let id = StoredValue::new(library.id.clone());
    let current = NodeRef::<Input>::new();
    let password = NodeRef::<Input>::new();
    let confirm = NodeRef::<Input>::new();
    let working = RwSignal::new(false);
    let error = RwSignal::new(None::<String>);
    let submit = move |event: leptos::ev::SubmitEvent| {
        event.prevent_default();
        let (Some(current), Some(password), Some(confirm)) =
            (current.get(), password.get(), confirm.get())
        else {
            return;
        };
        let (old, new) = (current.value(), password.value());
        error.set(None);
        if new.chars().count() < MIN_PASSWORD {
            error.set(Some(format!(
                "The password needs at least {MIN_PASSWORD} characters."
            )));
            return;
        }
        if new != confirm.value() {
            error.set(Some("The new passwords don't match.".to_owned()));
            return;
        }
        working.set(true);
        leptos::task::spawn_local(async move {
            let rewrapped = match library_key(id.get_value()).await {
                Err(failure) => Err(error_message(&failure)),
                Ok(info) => {
                    yield_to_browser().await;
                    match open_library_key(&info, &old) {
                        Err(_) => Err("The current password is wrong.".to_owned()),
                        Ok(key) => {
                            yield_to_browser().await;
                            Ok(rewrap_library_key(&key, &new))
                        }
                    }
                }
            };
            working.set(false);
            match rewrapped {
                Ok(key) => {
                    action.dispatch(ChangeLibraryPassword {
                        library_id: id.get_value(),
                        key,
                    });
                }
                Err(message) => error.set(Some(message)),
            }
        });
    };
    let pending = Signal::derive(move || working.get() || action.pending().get());
    view! {
        <Modal title=format!("Change Password of {}", library.name) on_close>
            <form on:submit=submit>
                <label class="field">
                    <span>"Current password"</span>
                    <input type="password" node_ref=current required autofocus autocomplete="current-password"/>
                </label>
                <label class="field">
                    <span>"New password"</span>
                    <input type="password" node_ref=password required autocomplete="new-password"/>
                </label>
                <label class="field">
                    <span>"New password again"</span>
                    <input type="password" node_ref=confirm required autocomplete="new-password"/>
                </label>
                {move || error.get().map(|message| view! { <p class="form-error">{message}</p> })}
                <ActionError value=action.value()/>
                <DialogButtons submit="Change" on_cancel=on_close pending/>
            </form>
        </Modal>
    }
}
