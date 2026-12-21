//! The Share dialog of a library or a folder in it (D-031 to D-033): add
//! people by name or groups with read-only or read-write access, change it,
//! or remove it.

use leptos::prelude::*;

use crate::auth::error_message;
use crate::files_api::LibraryInfo;
use crate::groups_api::my_groups;
use crate::libraries_page::ActionError;
use crate::modal::Modal;
use crate::sharing_api::ShareLibrary;
use crate::sharing_api::ShareLibraryWithGroup;
use crate::sharing_api::ShareWithAll;
use crate::sharing_api::UnshareLibrary;
use crate::sharing_api::UnshareLibraryGroup;
use crate::sharing_api::find_users;
use crate::sharing_api::library_group_shares;
use crate::sharing_api::library_shares;
use crate::sharing_api::public_share;

/// The label of a permission.
pub fn permission_label(permission: &str) -> &'static str {
    match permission {
        "rw" => "Read-write",
        "owner" => "Owner",
        _ => "Read-only",
    }
}

/// Shares `library`, or with `path` the folder there.
#[component]
pub fn ShareDialog(
    library: LibraryInfo,
    #[prop(optional, into)] path: Option<String>,
    /// The folder's name, when the path doesn't show it (encrypted
    /// libraries name entries by hashes).
    #[prop(optional, into)]
    name: Option<String>,
    on_close: Callback<()>,
) -> impl IntoView {
    let path = StoredValue::new(path.unwrap_or_else(|| "/".to_owned()));
    let is_folder = path.with_value(|path| !path.trim_matches('/').is_empty());
    let title = if let Some(name) = name.filter(|_| is_folder) {
        format!("Share {name}")
    } else if is_folder {
        let name = path.with_value(|path| {
            path.rsplit('/')
                .find(|piece| !piece.is_empty())
                .unwrap_or_default()
                .to_owned()
        });
        format!("Share {name}")
    } else {
        format!("Share {}", library.name)
    };
    let nobody = if is_folder {
        "Only you can see this folder."
    } else {
        "Only you can see this library."
    };
    let share = ServerAction::<ShareLibrary>::new();
    let unshare = ServerAction::<UnshareLibrary>::new();
    let id = StoredValue::new(library.id.clone());
    let shares = Resource::new(
        move || (share.version().get(), unshare.version().get()),
        move |_| library_shares(id.get_value(), path.get_value()),
    );
    let typed = RwSignal::new(String::new());
    let share_group = ServerAction::<ShareLibraryWithGroup>::new();
    let unshare_group = ServerAction::<UnshareLibraryGroup>::new();
    let group_shares = Resource::new(
        move || (share_group.version().get(), unshare_group.version().get()),
        move |_| library_group_shares(id.get_value(), path.get_value()),
    );
    let groups = Resource::new(|| (), |()| my_groups());
    // Everyone: whole libraries only (D-034).
    let with_all = ServerAction::<ShareWithAll>::new();
    let everyone = Resource::new(
        move || with_all.version().get(),
        move |_| async move {
            if is_folder {
                Ok(None)
            } else {
                public_share(id.get_value()).await
            }
        },
    );
    let name_field = NodeRef::<leptos::html::Input>::new();
    // A new share empties the name field.
    Effect::new(move |_| {
        if share.value().with(|value| matches!(value, Some(Ok(())))) {
            typed.set(String::new());
            if let Some(field) = name_field.get() {
                field.set_value("");
            }
        }
    });

    view! {
        <Modal title on_close>
            <ActionForm action=share attr:class="share-form">
                <input type="hidden" name="id" value=library.id.clone()/>
                <input type="hidden" name="path" value=path.get_value()/>
                <label class="field share-name">
                    <span>"User"</span>
                    <input type="text" name="username" required autofocus autocomplete="off"
                        list="share-users" placeholder="Name or username" node_ref=name_field
                        on:input=move |event| typed.set(event_target_value(&event))/>
                </label>
                <UserSuggestions id="share-users" typed/>
                <label class="field share-permission">
                    <span>"Permission"</span>
                    <select name="permission">
                        <option value="r">"Read-only"</option>
                        <option value="rw">"Read-write"</option>
                    </select>
                </label>
                <button type="submit" class="button" disabled=move || share.pending().get()>"Share"</button>
            </ActionForm>
            <ActionError value=share.value()/>
            <ActionError value=unshare.value()/>
            <Transition>
                {move || groups.get().and_then(Result::ok).map(|groups| {
                    if groups.is_empty() {
                        return view! {
                            <p class="muted share-groups-none">
                                "To share with many people at once, " <a href="/groups">"make a group"</a> "."
                            </p>
                        }
                        .into_any();
                    }
                    view! {
                        <ActionForm action=share_group attr:class="share-form share-group-form">
                            <input type="hidden" name="id" value=id.get_value()/>
                            <input type="hidden" name="path" value=path.get_value()/>
                            <label class="field share-name">
                                <span>"Group"</span>
                                <select name="group_id">
                                    {groups.into_iter().map(|group| view! {
                                        <option value=group.id.to_string()>{group.name}</option>
                                    }).collect_view()}
                                </select>
                            </label>
                            <label class="field share-permission">
                                <span>"Permission"</span>
                                <select name="permission">
                                    <option value="r">"Read-only"</option>
                                    <option value="rw">"Read-write"</option>
                                </select>
                            </label>
                            <button type="submit" class="button" disabled=move || share_group.pending().get()>"Share"</button>
                        </ActionForm>
                    }
                    .into_any()
                })}
            </Transition>
            <ActionError value=share_group.value()/>
            <ActionError value=unshare_group.value()/>
            {(!is_folder).then(|| view! {
                <Transition>
                    {move || everyone.get().and_then(Result::ok).map(|current| {
                        let current = current.unwrap_or_default();
                        view! {
                            <label class="field share-everyone">
                                <span>"Everyone on this server"</span>
                                <select name="everyone" on:change=move |event| {
                                    with_all.dispatch(ShareWithAll {
                                        id: id.get_value(),
                                        permission: event_target_value(&event),
                                    });
                                }>
                                    <option value="" selected=current.is_empty()>"Not shared"</option>
                                    <option value="r" selected=current == "r">"Read-only"</option>
                                    <option value="rw" selected=current == "rw">"Read-write"</option>
                                </select>
                            </label>
                        }
                    })}
                </Transition>
                <ActionError value=with_all.value()/>
            })}
            <h3 class="share-heading">"Shared with"</h3>
            <Transition>
                {move || group_shares.get().and_then(Result::ok).map(|list| view! {
                    <ul class="share-list">
                        {list.into_iter().map(|entry| {
                            let group_id = entry.group_id;
                            let read_write = entry.permission == "rw";
                            let name = entry.name;
                            view! {
                                <li class="share-row">
                                    <span class="share-user"><span class="muted">"Group "</span>{name.clone()}</span>
                                    <select aria-label=format!("Permission of the group {name}")
                                        on:change=move |event| {
                                            share_group.dispatch(ShareLibraryWithGroup {
                                                id: id.get_value(),
                                                path: path.get_value(),
                                                group_id,
                                                permission: event_target_value(&event),
                                            });
                                        }>
                                        <option value="r" selected=!read_write>"Read-only"</option>
                                        <option value="rw" selected=read_write>"Read-write"</option>
                                    </select>
                                    <button type="button" class="row-action" title=format!("Stop sharing with the group {name}")
                                        on:click=move |_| {
                                            unshare_group.dispatch(UnshareLibraryGroup { id: id.get_value(), path: path.get_value(), group_id });
                                        }>
                                        "Remove"
                                    </button>
                                </li>
                            }
                        }).collect_view()}
                    </ul>
                })}
            </Transition>
            <Transition fallback=|| view! { <p class="muted">"Loading…"</p> }>
                {move || shares.get().map(|result| match result {
                    Err(error) => view! { <p class="form-error">{error_message(&error)}</p> }.into_any(),
                    Ok(list) if list.is_empty() => {
                        let no_groups = group_shares
                            .get()
                            .and_then(Result::ok)
                            .is_some_and(|groups| groups.is_empty())
                            && everyone.get().and_then(Result::ok).flatten().is_none();
                        no_groups
                            .then(|| view! { <p class="muted share-none">{nobody}</p> })
                            .into_any()
                    }
                    Ok(list) => view! {
                        <ul class="share-list">
                            {list
                                .into_iter()
                                .map(|entry| {
                                    let name = if entry.display_name.is_empty() {
                                        entry.username.clone()
                                    } else {
                                        format!("{} ({})", entry.display_name, entry.username)
                                    };
                                    let username = entry.username.clone();
                                    let user_id = entry.user_id;
                                    let read_write = entry.permission == "rw";
                                    view! {
                                        <li class="share-row">
                                            <span class="share-user">{name.clone()}</span>
                                            <select aria-label=format!("Permission of {name}")
                                                on:change=move |event| {
                                                    share.dispatch(ShareLibrary {
                                                        id: id.get_value(),
                                                        path: path.get_value(),
                                                        username: username.clone(),
                                                        permission: event_target_value(&event),
                                                    });
                                                }>
                                                <option value="r" selected=!read_write>"Read-only"</option>
                                                <option value="rw" selected=read_write>"Read-write"</option>
                                            </select>
                                            <button type="button" class="row-action" title=format!("Stop sharing with {name}")
                                                on:click=move |_| {
                                                    unshare.dispatch(UnshareLibrary { id: id.get_value(), path: path.get_value(), user_id });
                                                }>
                                                "Remove"
                                            </button>
                                        </li>
                                    }
                                })
                                .collect_view()}
                        </ul>
                    }
                    .into_any(),
                })}
            </Transition>
            <div class="dialog-buttons">
                <button type="button" class="button subtle" on:click=move |_| on_close.run(())>"Done"</button>
            </div>
        </Modal>
    }
}

/// Suggestions for a user-name field (its `list` is `id`) as the user
/// types `typed`.
#[component]
pub fn UserSuggestions(id: &'static str, typed: RwSignal<String>) -> impl IntoView {
    let found = Resource::new(move || typed.get(), find_users);
    view! {
        <datalist id=id>
            <Transition>
                {move || found.get().and_then(Result::ok).map(|users| {
                    users
                        .into_iter()
                        .map(|user| {
                            let label = if user.display_name.is_empty() {
                                user.username.clone()
                            } else {
                                format!("{} ({})", user.display_name, user.username)
                            };
                            view! { <option value=user.username>{label}</option> }
                        })
                        .collect_view()
                })}
            </Transition>
        </datalist>
    }
}
