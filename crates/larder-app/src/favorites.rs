//! Favorites (D-050): a star beside each file, folder and library, and a
//! page listing what the user starred.

use leptos::prelude::*;
use leptos_meta::Title;
use serde::Deserialize;
use serde::Serialize;

use crate::auth::error_message;
use crate::encrypted_library::shown_text;
use crate::format::file_href;
use crate::format::folder_href;
use crate::format::relative_time;
use crate::format::utc_date_time;
use crate::icons::FileIcon;
use crate::icons::FolderIcon;
use crate::icons::LibraryIcon;

/// A starred item on the Favorites page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FavoriteInfo {
    /// The library or folder share it was starred through.
    pub scope: String,
    pub scope_name: String,
    /// Its path inside the scope; `/` for the library itself.
    pub path: String,
    pub is_folder: bool,
    /// Names in the path are hashes (D-039).
    pub encrypted: bool,
    /// Seconds since 1970.
    pub starred_at: i64,
}

/// What the user starred, newest first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FavoriteList {
    pub now: i64,
    pub items: Vec<FavoriteInfo>,
}

/// Stars (`starred`) or unstars the item at `path` of the library or folder
/// share `library_id`.
#[server(endpoint = "set_favorite")]
pub async fn set_favorite(
    library_id: String,
    path: String,
    starred: bool,
) -> Result<(), ServerFnError> {
    use crate::files_api::server;
    let (services, user) = crate::auth::signed_in()?;
    let id = server::library_id(&library_id)?;
    let path = server::entry_path(&path)?;
    larder_service::set_favorite(&services.database, &user, id, &path, starred)
        .await
        .map_err(server::files_error)
}

/// Everything the user starred and can still reach.
#[server(endpoint = "list_favorites")]
pub async fn list_favorites() -> Result<FavoriteList, ServerFnError> {
    use crate::files_api::server;
    let (services, user) = crate::auth::signed_in()?;
    let favorites = larder_service::favorites(&services.database, &user)
        .await
        .map_err(server::files_error)?;
    Ok(FavoriteList {
        now: server::now(),
        items: favorites
            .into_iter()
            .map(|favorite| FavoriteInfo {
                scope: favorite.scope.to_string(),
                scope_name: favorite.scope_name,
                path: favorite.path.to_string(),
                is_folder: favorite.is_folder,
                encrypted: favorite.encrypted,
                starred_at: favorite.starred_at,
            })
            .collect(),
    })
}

/// A star that adds the item at `path` of `library_id` to the favorites or
/// removes it; it changes at once and goes back if saving fails.
#[component]
pub fn Star(library_id: String, path: String, starred: bool) -> impl IntoView {
    let on = RwSignal::new(starred);
    let busy = RwSignal::new(false);
    let target = StoredValue::new((library_id, path));
    let toggle = move |event: leptos::ev::MouseEvent| {
        event.stop_propagation();
        if busy.get_untracked() {
            return;
        }
        let next = !on.get_untracked();
        on.set(next);
        busy.set(true);
        let (library_id, path) = target.get_value();
        leptos::task::spawn_local(async move {
            if set_favorite(library_id, path, next).await.is_err() {
                on.set(!next);
            }
            busy.set(false);
        });
    };
    view! {
        <button type="button" class="star" class:starred=move || on.get()
            aria-pressed=move || on.get().to_string()
            aria-busy=move || busy.get().to_string()
            title=move || if on.get() { "Remove from favorites" } else { "Add to favorites" }
            on:click=toggle>
            {move || if on.get() { "★" } else { "☆" }}
        </button>
    }
}

/// The last name of `path`, or `None` at the root.
fn last_name(path: &str) -> Option<&str> {
    path.rsplit('/').next().filter(|name| !name.is_empty())
}

/// The folder holding `path`.
fn parent_of(path: &str) -> String {
    match path.rfind('/') {
        Some(0) | None => "/".to_owned(),
        Some(index) => path[..index].to_owned(),
    }
}

/// The Favorites page.
#[component]
pub fn FavoritesPage() -> impl IntoView {
    let favorites = Resource::new(|| (), |()| list_favorites());
    view! {
        <Title text="Favorites · Larder"/>
        <div class="pane-title">
            <h1>"Favorites"</h1>
        </div>
        <Transition fallback=|| view! { <p class="empty">"Loading…"</p> }>
            {move || favorites.get().map(|result| match result {
                Err(error) => view! { <p class="form-error">{error_message(&error)}</p> }.into_any(),
                Ok(list) if list.items.is_empty() => view! {
                    <div class="empty-state">
                        <p>"Nothing starred yet."</p>
                        <p class="muted">"Star files, folders and libraries with ☆ to find them here."</p>
                    </div>
                }
                .into_any(),
                Ok(list) => {
                    let now = list.now;
                    let rows = list.items.into_iter().map(|item| view! { <FavoriteRow item now/> }).collect_view();
                    view! {
                        <table class="item-table favorites">
                            <thead>
                                <tr>
                                    <th class="icon-cell"></th>
                                    <th>"Name"</th>
                                    <th>"Location"</th>
                                    <th class="time-cell">"Starred"</th>
                                </tr>
                            </thead>
                            <tbody>{rows}</tbody>
                        </table>
                    }
                    .into_any()
                }
            })}
        </Transition>
    }
}

#[component]
fn FavoriteRow(item: FavoriteInfo, now: i64) -> impl IntoView {
    let name = last_name(&item.path).map(ToOwned::to_owned);
    let href = if item.is_folder {
        folder_href(&item.scope, &item.path)
    } else if item.encrypted {
        // Encrypted files open from their folder, which can decrypt them.
        folder_href(&item.scope, &parent_of(&item.path))
    } else {
        file_href(&item.scope, &item.path)
    };
    let icon = match (&name, item.is_folder) {
        (None, _) => view! { <LibraryIcon/> }.into_any(),
        (Some(_), true) => view! { <FolderIcon/> }.into_any(),
        (Some(name), false) => view! { <FileIcon name=name.clone()/> }.into_any(),
    };
    let location = match &name {
        None => String::new(),
        Some(_) => {
            let folder = parent_of(&item.path);
            if folder == "/" {
                item.scope_name.clone()
            } else {
                format!("{}{folder}", item.scope_name)
            }
        }
    };
    let shown = match name {
        Some(name) => shown_text(&item.scope, item.encrypted, name),
        None => item.scope_name.clone().into_any(),
    };
    view! {
        <tr>
            <td class="icon-cell">{icon}</td>
            <td>
                <a class="item-name" href=href>{shown}</a>
                <Star library_id=item.scope.clone() path=item.path.clone() starred=true/>
            </td>
            <td class="muted">{shown_text(&item.scope, item.encrypted, location)}</td>
            <td class="time-cell" title=utc_date_time(item.starred_at)>{relative_time(now, item.starred_at)}</td>
        </tr>
    }
}
