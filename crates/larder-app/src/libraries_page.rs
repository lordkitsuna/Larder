//! "My Libraries": the user's libraries, with create, share, rename and
//! delete.

use leptos::prelude::*;
use leptos_meta::Title;

use crate::auth::error_message;
use crate::encrypted_library::ChangePasswordDialog;
use crate::encrypted_library::CreateLibraryDialog;
use crate::encryption::ChangeLibraryPassword;
use crate::encryption::CreateEncryptedLibrary;
use crate::files_api::CreateLibrary;
use crate::files_api::DeleteLibrary;
use crate::files_api::LibraryInfo;
use crate::files_api::RenameLibrary;
use crate::files_api::SetLibraryHistory;
use crate::files_api::library_settings;
use crate::files_api::list_libraries;
use crate::format::folder_href;
use crate::format::format_size;
use crate::format::relative_time;
use crate::format::utc_date_time;
use crate::icons::LibraryIcon;
use crate::icons::LockIcon;
use crate::modal::Modal;
use crate::share_dialog::ShareDialog;

/// Which dialog is open.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Dialog {
    Create,
    Rename(LibraryInfo),
    Delete(LibraryInfo),
    History(LibraryInfo),
    Share(LibraryInfo),
    Password(LibraryInfo),
}

/// The start page.
#[component]
pub fn LibrariesPage() -> impl IntoView {
    let create = ServerAction::<CreateLibrary>::new();
    let create_encrypted = ServerAction::<CreateEncryptedLibrary>::new();
    let change_password = ServerAction::<ChangeLibraryPassword>::new();
    let rename = ServerAction::<RenameLibrary>::new();
    let delete = ServerAction::<DeleteLibrary>::new();
    let set_history = ServerAction::<SetLibraryHistory>::new();
    let libraries = Resource::new(
        move || {
            (
                create.version().get(),
                create_encrypted.version().get(),
                rename.version().get(),
                delete.version().get(),
                set_history.version().get(),
            )
        },
        |_| list_libraries(),
    );
    let dialog = RwSignal::new(None::<Dialog>);
    let selected = RwSignal::new(None::<String>);

    // Close the dialog when its action succeeds.
    Effect::new(move |_| {
        let succeeded = create.value().with(|value| matches!(value, Some(Ok(_))))
            || create_encrypted
                .value()
                .with(|value| matches!(value, Some(Ok(_))))
            || change_password
                .value()
                .with(|value| matches!(value, Some(Ok(()))))
            || rename.value().with(|value| matches!(value, Some(Ok(()))))
            || delete.value().with(|value| matches!(value, Some(Ok(()))))
            || set_history
                .value()
                .with(|value| matches!(value, Some(Ok(()))));
        if succeeded {
            dialog.set(None);
        }
    });
    let open = move |next: Dialog| {
        create.value().set(None);
        create_encrypted.value().set(None);
        change_password.value().set(None);
        rename.value().set(None);
        delete.value().set(None);
        set_history.value().set(None);
        dialog.set(Some(next));
    };

    view! {
        <Title text="My Libraries · Larder"/>
        <div class="pane-title">
            <h1>"My Libraries"</h1>
            <div class="toolbar">
                <button type="button" class="button" on:click=move |_| open(Dialog::Create)>
                    "+ New Library"
                </button>
            </div>
        </div>
        <Transition fallback=|| view! { <p class="empty">"Loading…"</p> }>
            {move || {
                libraries.get().map(|result| match result {
                    Err(error) => view! { <p class="form-error">{error_message(&error)}</p> }.into_any(),
                    Ok(list) if list.libraries.is_empty() => view! {
                        <div class="empty-state">
                            <LibraryIcon/>
                            <p>"You have no libraries yet."</p>
                            <p class="muted">"A library is a top-level folder you can upload files to and share."</p>
                        </div>
                    }
                    .into_any(),
                    Ok(list) => {
                        let now = list.now;
                        let details = list.libraries.clone();
                        view! {
                            <div class="with-details">
                                <table class="item-table">
                                    <thead>
                                        <tr>
                                            <th class="icon-cell"></th>
                                            <th>"Name"</th>
                                            <th class="actions-cell"></th>
                                            <th class="size-cell">"Size"</th>
                                            <th class="time-cell">"Modified"</th>
                                        </tr>
                                    </thead>
                                    <tbody>
                                        {list
                                            .libraries
                                            .into_iter()
                                            .map(|library| {
                                                let id = library.id.clone();
                                                let is_selected = {
                                                    let id = id.clone();
                                                    move || selected.get().as_deref() == Some(id.as_str())
                                                };
                                                let rename_target = library.clone();
                                                let delete_target = library.clone();
                                                let history_target = library.clone();
                                                let share_target = library.clone();
                                                let password_target = library.encrypted.then(|| library.clone());
                                                view! {
                                                    <tr
                                                        class:selected=is_selected
                                                        on:click=move |_| selected.set(Some(id.clone()))
                                                    >
                                                        <td class="icon-cell">
                                                            {if library.encrypted {
                                                                view! { <span title="Encrypted"><LockIcon/></span> }.into_any()
                                                            } else {
                                                                view! { <LibraryIcon/> }.into_any()
                                                            }}
                                                        </td>
                                                        <td>
                                                            <a class="item-name" href=folder_href(&library.id, "/")>
                                                                {library.name.clone()}
                                                            </a>
                                                            <crate::favorites::Star library_id=library.id.clone() path="/".to_owned() starred=library.starred/>
                                                        </td>
                                                        <td class="actions-cell">
                                                            <button
                                                                type="button"
                                                                class="row-action"
                                                                title="Share"
                                                                on:click=move |event| {
                                                                    event.stop_propagation();
                                                                    open(Dialog::Share(share_target.clone()));
                                                                }
                                                            >
                                                                "Share"
                                                            </button>
                                                            <button
                                                                type="button"
                                                                class="row-action"
                                                                title="Rename"
                                                                on:click=move |event| {
                                                                    event.stop_propagation();
                                                                    open(Dialog::Rename(rename_target.clone()));
                                                                }
                                                            >
                                                                "Rename"
                                                            </button>
                                                            <button
                                                                type="button"
                                                                class="row-action"
                                                                title="Delete"
                                                                on:click=move |event| {
                                                                    event.stop_propagation();
                                                                    open(Dialog::Delete(delete_target.clone()));
                                                                }
                                                            >
                                                                "Delete"
                                                            </button>
                                                            <button
                                                                type="button"
                                                                class="row-action"
                                                                title="History settings"
                                                                on:click=move |event| {
                                                                    event.stop_propagation();
                                                                    open(Dialog::History(history_target.clone()));
                                                                }
                                                            >
                                                                "Settings"
                                                            </button>
                                                            {password_target.map(|target| view! {
                                                                <button
                                                                    type="button"
                                                                    class="row-action"
                                                                    title="Change password"
                                                                    on:click=move |event| {
                                                                        event.stop_propagation();
                                                                        open(Dialog::Password(target.clone()));
                                                                    }
                                                                >
                                                                    "Password"
                                                                </button>
                                                            })}
                                                        </td>
                                                        <td class="size-cell">{library.size.map(format_size)}</td>
                                                        <td class="time-cell" title=utc_date_time(library.updated_at)>
                                                            {relative_time(now, library.updated_at)}
                                                        </td>
                                                    </tr>
                                                }
                                            })
                                            .collect_view()}
                                    </tbody>
                                </table>
                                {move || {
                                    let id = selected.get()?;
                                    let library = details.iter().find(|library| library.id == id)?.clone();
                                    let rename_target = library.clone();
                                    let delete_target = library.clone();
                                    let history_target = library.clone();
                                    let share_target = library.clone();
                                    let password_target = library.encrypted.then(|| library.clone());
                                    Some(view! {
                                        <aside class="details-panel" aria-label="Details">
                                            <div class="details-header">
                                                {if library.encrypted {
                                                    view! { <LockIcon/> }.into_any()
                                                } else {
                                                    view! { <LibraryIcon/> }.into_any()
                                                }}
                                                <h2>{library.name}</h2>
                                                <button type="button" class="modal-close" aria-label="Close details"
                                                    on:click=move |_| selected.set(None)>"×"</button>
                                            </div>
                                            <dl>
                                                <dt>"Modified"</dt>
                                                <dd>{utc_date_time(library.updated_at)}</dd>
                                            </dl>
                                            <div class="details-actions">
                                                <button type="button" class="button subtle"
                                                    on:click=move |_| open(Dialog::Share(share_target.clone()))>
                                                    "Share"
                                                </button>
                                                <button type="button" class="button subtle"
                                                    on:click=move |_| open(Dialog::Rename(rename_target.clone()))>
                                                    "Rename"
                                                </button>
                                                <button type="button" class="button subtle"
                                                    on:click=move |_| open(Dialog::Delete(delete_target.clone()))>
                                                    "Delete"
                                                </button>
                                                <button type="button" class="button subtle"
                                                    on:click=move |_| open(Dialog::History(history_target.clone()))>
                                                    "History settings"
                                                </button>
                                                {password_target.map(|target| view! {
                                                    <button type="button" class="button subtle"
                                                        on:click=move |_| open(Dialog::Password(target.clone()))>
                                                        "Change password"
                                                    </button>
                                                })}
                                            </div>
                                        </aside>
                                    })
                                }}
                            </div>
                        }
                        .into_any()
                    }
                })
            }}
        </Transition>
        {move || dialog.get().map(|current| {
            let close = Callback::new(move |()| dialog.set(None));
            match current {
                Dialog::Create => view! {
                    <CreateLibraryDialog create create_encrypted on_close=close/>
                }
                .into_any(),
                Dialog::Password(library) => view! {
                    <ChangePasswordDialog library action=change_password on_close=close/>
                }
                .into_any(),
                Dialog::Rename(library) => view! {
                    <Modal title="Rename Library".to_owned() on_close=close>
                        <ActionForm action=rename>
                            <input type="hidden" name="id" value=library.id/>
                            <label class="field">
                                <span>"New name"</span>
                                <input type="text" name="name" required autofocus value=library.name/>
                            </label>
                            <ActionError value=rename.value()/>
                            <DialogButtons submit="Rename" on_cancel=close pending=rename.pending()/>
                        </ActionForm>
                    </Modal>
                }
                .into_any(),
                Dialog::Delete(library) => view! {
                    <Modal title="Delete Library".to_owned() on_close=close>
                        <ActionForm action=delete>
                            <input type="hidden" name="id" value=library.id/>
                            <p>"Delete the library " <strong>{library.name}</strong> " and everything in it?"</p>
                            <p class="muted">"This can't be undone."</p>
                            <ActionError value=delete.value()/>
                            <DialogButtons submit="Delete" danger=true on_cancel=close pending=delete.pending()/>
                        </ActionForm>
                    </Modal>
                }
                .into_any(),
                Dialog::History(library) => view! {
                    <HistoryDialog library action=set_history on_close=close/>
                }
                .into_any(),
                Dialog::Share(library) => view! { <ShareDialog library on_close=close/> }.into_any(),
            }
        })}
    }
}

/// How long the library keeps history, and the space it takes (D-027).
#[component]
fn HistoryDialog(
    library: LibraryInfo,
    action: ServerAction<SetLibraryHistory>,
    on_close: Callback<()>,
) -> impl IntoView {
    let id = library.id.clone();
    let settings = Resource::new(move || id.clone(), library_settings);
    // The list the dialog was opened from may not show a change just saved:
    // the setting fetched with the space used is the current one.
    let listed = library.history_days.is_none();
    let keep_all = move || {
        settings
            .get()
            .and_then(Result::ok)
            .map_or(listed, |settings| settings.library.history_days.is_none())
    };
    view! {
        <Modal title="History Settings".to_owned() on_close=on_close>
            <ActionForm action>
                <input type="hidden" name="id" value=library.id.clone()/>
                <p>"How long " <strong>{library.name.clone()}</strong> " keeps earlier versions and deleted items:"</p>
                <label class="choice">
                    <input type="radio" name="keep" value="year" prop:checked=move || !keep_all()/>
                    <span>
                        "One year"
                        <span class="choice-note">
                            "Earlier versions and snapshots for a year (the version before the current one always), deleted items for 30 days."
                        </span>
                    </span>
                </label>
                <label class="choice">
                    <input type="radio" name="keep" value="all" prop:checked=keep_all/>
                    <span>
                        "Keep everything"
                        <span class="choice-note">"Every version, snapshot and deleted item, until the library is deleted."</span>
                    </span>
                </label>
                <Transition fallback=|| view! { <p class="muted space-used">"Measuring space…"</p> }>
                    {move || settings.get().map(|result| match result {
                        Ok(settings) => view! {
                            <p class="muted space-used">
                                "Space used: " {format_size(settings.current_bytes)} " by current files, "
                                {format_size(settings.history_bytes)} " more by history."
                            </p>
                        }
                        .into_any(),
                        Err(error) => view! { <p class="form-error">{error_message(&error)}</p> }.into_any(),
                    })}
                </Transition>
                <ActionError value=action.value()/>
                <DialogButtons submit="Save" on_cancel=on_close pending=action.pending()/>
            </ActionForm>
        </Modal>
    }
}

/// The error of the last attempt, if it failed.
#[component]
pub fn ActionError<T>(
    #[prop(into)] value: Signal<Option<Result<T, ServerFnError>>>,
) -> impl IntoView
where
    T: Clone + Send + Sync + 'static,
{
    move || {
        value
            .get()
            .and_then(Result::err)
            .map(|error| view! { <p class="form-error" role="alert">{error_message(&error)}</p> })
    }
}

/// Cancel and submit buttons at the bottom of a dialog.
#[component]
pub fn DialogButtons(
    submit: &'static str,
    on_cancel: Callback<()>,
    #[prop(into)] pending: Signal<bool>,
    /// The submit button deletes something: shown in red (D-057).
    #[prop(optional)]
    danger: bool,
) -> impl IntoView {
    view! {
        <div class="dialog-buttons">
            <button type="button" class="button subtle" on:click=move |_| on_cancel.run(())>"Cancel"</button>
            <button type="submit" class="button" class:danger=danger disabled=move || pending.get()>{submit}</button>
        </div>
    }
}
