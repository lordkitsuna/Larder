//! "Share Admin": everything the user has shared, changed or removed in
//! place (D-034).

use leptos::prelude::*;
use leptos_meta::Title;

use crate::auth::error_message;
use crate::format::folder_href;
use crate::icons::FolderIcon;
use crate::icons::LibraryIcon;
use crate::libraries_page::ActionError;
use crate::sharing_api::MadeShareInfo;
use crate::sharing_api::ShareLibrary;
use crate::sharing_api::ShareLibraryWithGroup;
use crate::sharing_api::ShareWithAll;
use crate::sharing_api::UnshareFolder;
use crate::sharing_api::UnshareLibrary;
use crate::sharing_api::UnshareLibraryGroup;
use crate::sharing_api::my_shares;

/// The actions a row can dispatch.
#[derive(Clone, Copy)]
struct Actions {
    user: ServerAction<ShareLibrary>,
    unshare_user: ServerAction<UnshareLibrary>,
    group: ServerAction<ShareLibraryWithGroup>,
    unshare_group: ServerAction<UnshareLibraryGroup>,
    all: ServerAction<ShareWithAll>,
    unshare_folder: ServerAction<UnshareFolder>,
}

impl Actions {
    /// Gives the share `permission` (`"r"` or `"rw"`).
    fn change(self, share: &MadeShareInfo, path: String, permission: String) {
        let id = share.library_id.clone();
        match share.kind.as_str() {
            "user" => {
                self.user.dispatch(ShareLibrary {
                    id,
                    path,
                    username: share.target_key.clone(),
                    permission,
                });
            }
            "group" => {
                self.group.dispatch(ShareLibraryWithGroup {
                    id,
                    path,
                    group_id: share.target_id,
                    permission,
                });
            }
            _ => {
                self.all.dispatch(ShareWithAll { id, permission });
            }
        }
    }

    /// Ends the share.
    fn remove(self, share: &MadeShareInfo) {
        let id = share.library_id.clone();
        if let Some(share_id) = share.share_id.clone() {
            self.unshare_folder.dispatch(UnshareFolder { id, share_id });
            return;
        }
        let path = "/".to_owned();
        match share.kind.as_str() {
            "user" => {
                self.unshare_user.dispatch(UnshareLibrary {
                    id,
                    path,
                    user_id: share.target_id,
                });
            }
            "group" => {
                self.unshare_group.dispatch(UnshareLibraryGroup {
                    id,
                    path,
                    group_id: share.target_id,
                });
            }
            _ => {
                self.all.dispatch(ShareWithAll {
                    id,
                    permission: String::new(),
                });
            }
        }
    }

    fn version(self) -> usize {
        self.user.version().get()
            + self.unshare_user.version().get()
            + self.group.version().get()
            + self.unshare_group.version().get()
            + self.all.version().get()
            + self.unshare_folder.version().get()
    }
}

#[component]
pub fn ShareAdminPage() -> impl IntoView {
    let actions = Actions {
        user: ServerAction::new(),
        unshare_user: ServerAction::new(),
        group: ServerAction::new(),
        unshare_group: ServerAction::new(),
        all: ServerAction::new(),
        unshare_folder: ServerAction::new(),
    };
    let shares = Resource::new(move || actions.version(), |_| my_shares());
    view! {
        <Title text="Share Admin · Larder"/>
        <div class="pane-title">
            <h1>"Share Admin"</h1>
        </div>
        <ActionError value=actions.user.value()/>
        <ActionError value=actions.unshare_user.value()/>
        <ActionError value=actions.group.value()/>
        <ActionError value=actions.unshare_group.value()/>
        <ActionError value=actions.all.value()/>
        <ActionError value=actions.unshare_folder.value()/>
        <Transition fallback=|| view! { <p class="empty">"Loading…"</p> }>
            {move || shares.get().map(|result| match result {
                Err(error) => view! { <p class="form-error">{error_message(&error)}</p> }.into_any(),
                Ok(list) if list.is_empty() => view! {
                    <div class="empty-state">
                        <LibraryIcon/>
                        <p>"You haven't shared anything yet."</p>
                        <p class="muted">"Share a library from My Libraries, or a folder from its menu."</p>
                    </div>
                }
                .into_any(),
                Ok(list) => view! {
                    <table class="item-table share-admin-table">
                        <thead>
                            <tr>
                                <th class="icon-cell"></th>
                                <th>"Library or folder"</th>
                                <th>"Shared with"</th>
                                <th>"Permission"</th>
                                <th class="actions-cell"></th>
                            </tr>
                        </thead>
                        <tbody>
                            {list.into_iter().map(|share| view! { <ShareRow share actions/> }).collect_view()}
                        </tbody>
                    </table>
                }
                .into_any(),
            })}
        </Transition>
    }
}

#[component]
fn ShareRow(share: MadeShareInfo, actions: Actions) -> impl IntoView {
    let is_folder = share.share_id.is_some();
    let name = match share.path.as_deref() {
        Some("/") => share.library_name.clone(),
        Some(path) => format!("{}{path}", share.library_name),
        None => format!("{} (a deleted folder)", share.library_name),
    };
    let link = share
        .path
        .as_deref()
        .map(|path| folder_href(&share.library_id, path));
    let read_write = share.permission == "rw";
    let label = share.target_label.clone();
    let share = StoredValue::new(share);
    let changeable = share.with_value(|share| share.path.clone());
    view! {
        <tr>
            <td class="icon-cell">
                {if is_folder { view! { <FolderIcon/> }.into_any() } else { view! { <LibraryIcon/> }.into_any() }}
            </td>
            <td>
                {match link {
                    Some(href) => view! { <a class="item-name" href=href>{name}</a> }.into_any(),
                    None => view! { <span class="item-name muted">{name}</span> }.into_any(),
                }}
            </td>
            <td>{label.clone()}</td>
            <td>
                {match changeable {
                    Some(path) => view! {
                        <select aria-label=format!("Permission of {label}")
                            on:change=move |event| {
                                share.with_value(|share| actions.change(share, path.clone(), event_target_value(&event)));
                            }>
                            <option value="r" selected=!read_write>"Read-only"</option>
                            <option value="rw" selected=read_write>"Read-write"</option>
                        </select>
                    }
                    .into_any(),
                    None => view! { <span class="muted">{if read_write { "Read-write" } else { "Read-only" }}</span> }.into_any(),
                }}
            </td>
            <td class="actions-cell">
                <button type="button" class="row-action" title=format!("Stop sharing with {label}")
                    on:click=move |_| share.with_value(|share| actions.remove(share))>
                    "Remove"
                </button>
            </td>
        </tr>
    }
}
