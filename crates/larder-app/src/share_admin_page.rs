//! "Share Admin": everything the user has shared, changed or removed in
//! place (D-034), and their share links (D-038).

use leptos::prelude::*;
use leptos_meta::Title;

use crate::auth::error_message;
use crate::format::file_href;
use crate::format::folder_href;
use crate::format::utc_date_time;
use crate::icons::FileIcon;
use crate::icons::FolderIcon;
use crate::icons::LibraryIcon;
use crate::libraries_page::ActionError;
use crate::links_api::DeleteLink;
use crate::links_api::MadeLinkInfo;
use crate::links_api::my_links;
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
        <h2 class="section-heading">"Shares"</h2>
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
        <h2 class="section-heading">"Links"</h2>
        <LinkList/>
    }
}

/// The user's download and upload links: where they lead, copied or
/// deleted in place (D-038).
#[component]
fn LinkList() -> impl IntoView {
    let delete = ServerAction::<DeleteLink>::new();
    let links = Resource::new(move || delete.version().get(), |_| my_links());
    // The page's own address, for full links; known in the browser only.
    let origin = RwSignal::new(String::new());
    Effect::new(move |_| {
        origin.set(window().location().origin().unwrap_or_default());
    });
    view! {
        <ActionError value=delete.value()/>
        <Transition fallback=|| view! { <p class="empty">"Loading…"</p> }>
            {move || links.get().map(|result| match result {
                Err(error) => view! { <p class="form-error">{error_message(&error)}</p> }.into_any(),
                Ok(list) if list.is_empty() => view! {
                    <p class="muted links-empty">"You haven't made any links yet. Make one with \"Share link\" in a file's or folder's menu."</p>
                }
                .into_any(),
                Ok(list) => view! {
                    <table class="item-table links-table">
                        <thead>
                            <tr>
                                <th class="icon-cell"></th>
                                <th>"File or folder"</th>
                                <th>"Kind"</th>
                                <th>"Expires"</th>
                                <th>"Used"</th>
                                <th class="actions-cell"></th>
                            </tr>
                        </thead>
                        <tbody>
                            {list.into_iter().map(|made| view! { <LinkRow made origin delete/> }).collect_view()}
                        </tbody>
                    </table>
                }
                .into_any(),
            })}
        </Transition>
    }
}

#[component]
fn LinkRow(
    made: MadeLinkInfo,
    origin: RwSignal<String>,
    delete: ServerAction<DeleteLink>,
) -> impl IntoView {
    let MadeLinkInfo { link, place } = made;
    let upload = link.kind == "upload";
    let is_folder = place.as_ref().is_none_or(|place| place.is_folder);
    let (name, href) = match &place {
        Some(place) => {
            let name = match place.path.as_str() {
                "/" => place.scope_name.clone(),
                path => format!("{}{path}", place.scope_name),
            };
            let href = if place.is_folder {
                folder_href(&place.scope_id, &place.path)
            } else {
                file_href(&place.scope_id, &place.path)
            };
            (name, Some(href))
        }
        None => ("A deleted or unreachable item".to_owned(), None),
    };
    let expires = match link.expires_at {
        Some(at) => utc_date_time(at),
        None => "Never".to_owned(),
    };
    let used = if upload {
        count(link.views, "visit")
    } else {
        format!(
            "{} · {}",
            count(link.views, "view"),
            count(link.downloads, "download")
        )
    };
    let page = StoredValue::new(link.href());
    let token = StoredValue::new(link.token);
    let copied = RwSignal::new(false);
    view! {
        <tr>
            <td class="icon-cell">
                {if is_folder { view! { <FolderIcon/> }.into_any() } else { view! { <FileIcon name=name.clone()/> }.into_any() }}
            </td>
            <td>
                {match href {
                    Some(href) => view! { <a class="item-name" href=href>{name}</a> }.into_any(),
                    None => view! { <span class="item-name muted">{name}</span> }.into_any(),
                }}
                {link.has_password.then(|| view! { <span class="muted">" · password"</span> })}
            </td>
            <td>{if upload { "Upload" } else if link.allows_upload { "Download and upload" } else { "Download" }}</td>
            <td>{expires}</td>
            <td class="muted link-used">{used}</td>
            <td class="actions-cell">
                <button type="button" class="row-action"
                    on:click=move |_| {
                        let url = format!("{}{}", origin.get_untracked(), page.get_value());
                        let _ = window().navigator().clipboard().write_text(&url);
                        copied.set(true);
                    }>
                    {move || if copied.get() { "Copied" } else { "Copy" }}
                </button>
                <button type="button" class="row-action"
                    on:click=move |_| { delete.dispatch(DeleteLink { token: token.get_value() }); }>
                    "Delete"
                </button>
            </td>
        </tr>
    }
}

/// "1 view", "2 views".
fn count(number: i64, noun: &str) -> String {
    if number == 1 {
        format!("1 {noun}")
    } else {
        format!("{number} {noun}s")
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
    let name = if share.encrypted {
        view! { <crate::encrypted_library::SealedText library_id=share.library_id.clone() text=name/> }
            .into_any()
    } else {
        name.into_any()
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
