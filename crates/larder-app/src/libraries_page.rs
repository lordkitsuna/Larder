//! "My Libraries": the user's libraries, with create, rename and delete.

use leptos::prelude::*;
use leptos_meta::Title;

use crate::auth::error_message;
use crate::files_api::CreateLibrary;
use crate::files_api::DeleteLibrary;
use crate::files_api::LibraryInfo;
use crate::files_api::RenameLibrary;
use crate::files_api::list_libraries;
use crate::format::folder_href;
use crate::format::relative_time;
use crate::format::utc_date_time;
use crate::icons::LibraryIcon;
use crate::modal::Modal;

/// Which dialog is open.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Dialog {
    Create,
    Rename(LibraryInfo),
    Delete(LibraryInfo),
}

/// The start page.
#[component]
pub fn LibrariesPage() -> impl IntoView {
    let create = ServerAction::<CreateLibrary>::new();
    let rename = ServerAction::<RenameLibrary>::new();
    let delete = ServerAction::<DeleteLibrary>::new();
    let libraries = Resource::new(
        move || {
            (
                create.version().get(),
                rename.version().get(),
                delete.version().get(),
            )
        },
        |_| list_libraries(),
    );
    let dialog = RwSignal::new(None::<Dialog>);
    let selected = RwSignal::new(None::<String>);

    // Close the dialog when its action succeeds.
    Effect::new(move |_| {
        let succeeded = create.value().with(|value| matches!(value, Some(Ok(_))))
            || rename.value().with(|value| matches!(value, Some(Ok(()))))
            || delete.value().with(|value| matches!(value, Some(Ok(()))));
        if succeeded {
            dialog.set(None);
        }
    });
    let open = move |next: Dialog| {
        create.value().set(None);
        rename.value().set(None);
        delete.value().set(None);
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
                                                view! {
                                                    <tr
                                                        class:selected=is_selected
                                                        on:click=move |_| selected.set(Some(id.clone()))
                                                    >
                                                        <td class="icon-cell"><LibraryIcon/></td>
                                                        <td>
                                                            <a class="item-name" href=folder_href(&library.id, "/")>
                                                                {library.name.clone()}
                                                            </a>
                                                        </td>
                                                        <td class="actions-cell">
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
                                                        </td>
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
                                    Some(view! {
                                        <aside class="details-panel" aria-label="Details">
                                            <div class="details-header">
                                                <LibraryIcon/>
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
                                                    on:click=move |_| open(Dialog::Rename(rename_target.clone()))>
                                                    "Rename"
                                                </button>
                                                <button type="button" class="button subtle"
                                                    on:click=move |_| open(Dialog::Delete(delete_target.clone()))>
                                                    "Delete"
                                                </button>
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
                    <Modal title="New Library".to_owned() on_close=close>
                        <ActionForm action=create>
                            <label class="field">
                                <span>"Name"</span>
                                <input type="text" name="name" required autofocus/>
                            </label>
                            <ActionError value=Signal::derive(move || create.value().get().map(|result| result.map(|_| ())))/>
                            <DialogButtons submit="Create" on_cancel=close pending=create.pending()/>
                        </ActionForm>
                    </Modal>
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
                            <ActionError value=delete.value()/>
                            <DialogButtons submit="Delete" on_cancel=close pending=delete.pending()/>
                        </ActionForm>
                    </Modal>
                }
                .into_any(),
            }
        })}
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
) -> impl IntoView {
    view! {
        <div class="dialog-buttons">
            <button type="button" class="button subtle" on:click=move |_| on_cancel.run(())>"Cancel"</button>
            <button type="submit" class="button" disabled=move || pending.get()>{submit}</button>
        </div>
    }
}
