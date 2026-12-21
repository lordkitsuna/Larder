//! A share link's page (D-035): `/d/<token>`, for anyone with the link.
//! It shows the file with its preview and a download button, or a folder
//! to browse (`?p=` is the path inside it), or asks for the link's
//! password first.

use leptos::prelude::*;
use leptos_meta::Title;
use leptos_router::hooks::use_params_map;
use leptos_router::hooks::use_query_map;

use crate::auth::error_message;
use crate::file_page::preview_body;
use crate::format::format_size;
use crate::format::join_path;
use crate::format::link_file_href;
use crate::format::link_page_href;
use crate::format::link_zip_href;
use crate::format::relative_time;
use crate::format::utc_date_time;
use crate::icons::FileIcon;
use crate::icons::FolderIcon;
use crate::library_page::crumbs;
use crate::links_api::LinkShown;
use crate::links_api::LinkedFile;
use crate::links_api::LinkedFolder;
use crate::links_api::UnlockLink;
use crate::links_api::open_link;

#[component]
pub fn LinkPage() -> impl IntoView {
    let params = use_params_map();
    let query = use_query_map();
    let token = move || params.read().get("token").unwrap_or_default();
    let path = move || query.read().get("p").unwrap_or_else(|| "/".to_owned());
    let unlock = ServerAction::<UnlockLink>::new();
    let shown = Resource::new(
        move || (token(), path(), unlock.version().get()),
        |(token, path, _)| open_link(token, path),
    );
    view! {
        <div class="link-page">
            <header class="link-header">
                <a class="logo" href="/">"Larder"</a>
            </header>
            <main class="link-main">
                <Transition fallback=|| view! { <p class="empty">"Loading…"</p> }>
                    {move || shown.get().map(|result| match result {
                        Err(error) => view! {
                            <Title text="Larder"/>
                            <p class="form-error">{error_message(&error)}</p>
                        }
                        .into_any(),
                        Ok(LinkShown::File(file)) => view! { <LinkedFileView token=token() file/> }.into_any(),
                        Ok(LinkShown::Folder(folder)) => view! { <LinkedFolderView token=token() folder/> }.into_any(),
                        Ok(LinkShown::Locked) => view! {
                            <Title text="Password needed · Larder"/>
                            <div class="login-card link-card">
                                <h1>"This link needs a password"</h1>
                                <ActionForm action=unlock>
                                    <input type="hidden" name="token" value=token()/>
                                    <label class="field">
                                        <span>"Password"</span>
                                        <input type="password" name="password" required autofocus autocomplete="off"/>
                                    </label>
                                    {move || unlock.value().get().and_then(Result::err).map(|error| view! {
                                        <p class="form-error" role="alert">{error_message(&error)}</p>
                                    })}
                                    <button type="submit" class="button wide" disabled=move || unlock.pending().get()>"Open"</button>
                                </ActionForm>
                            </div>
                        }
                        .into_any(),
                        Ok(LinkShown::Expired) => view! {
                            <Title text="Link expired · Larder"/>
                            <div class="empty-state">
                                <p>"This link has expired."</p>
                                <p class="muted">"Ask whoever sent it for a new one."</p>
                            </div>
                        }
                        .into_any(),
                        Ok(LinkShown::Gone) => view! {
                            <Title text="Link not found · Larder"/>
                            <div class="empty-state">
                                <p>"This link doesn't exist or was removed."</p>
                                <p class="muted">"Ask whoever sent it for a new one."</p>
                            </div>
                        }
                        .into_any(),
                    })}
                </Transition>
            </main>
        </div>
    }
}

#[component]
fn LinkedFileView(token: String, file: LinkedFile) -> impl IntoView {
    let LinkedFile {
        folder,
        name,
        size,
        changed_at,
        owner,
        viewer,
        text,
        html,
        truncated,
    } = file;
    let inner = folder
        .as_ref()
        .map_or("/", |(_, path)| path.as_str())
        .to_owned();
    let download = link_file_href(&token, &inner, "download");
    let body = preview_body(
        viewer,
        &name,
        link_file_href(&token, &inner, "view"),
        download.clone(),
        text,
        html,
    );
    let trail = folder.map(|(root, path)| {
        let token = token.clone();
        view! {
            <nav class="breadcrumbs link-trail" aria-label="Path">
                {crumbs(&root, &path, move |folder| link_page_href(&token, folder))}
            </nav>
        }
    });
    view! {
        <Title text=format!("{name} · Larder")/>
        {trail}
        <div class="pane-title">
            <div class="link-title">
                <h1>{name}</h1>
                <p class="muted">
                    {format_size(size)} " · shared by " {owner} " · modified "
                    <span title=utc_date_time(changed_at)>{utc_date_time(changed_at)}</span>
                </p>
            </div>
            <div class="toolbar">
                <a class="button" href=download download rel="external">"Download"</a>
            </div>
        </div>
        {body}
        {truncated.then(|| view! {
            <p class="muted preview-truncated">"Showing the first 1 MiB. Download the file to see all of it."</p>
        })}
    }
}

#[component]
fn LinkedFolderView(token: String, folder: LinkedFolder) -> impl IntoView {
    let LinkedFolder {
        now,
        name,
        owner,
        path,
        mut entries,
    } = folder;
    entries.sort_by(|a, b| {
        b.is_folder
            .cmp(&a.is_folder)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    let title = match path.rsplit('/').find(|piece| !piece.is_empty()) {
        Some(current) => format!("{current} · {name} · Larder"),
        None => format!("{name} · Larder"),
    };
    let zip = link_zip_href(&token, &path);
    let trail = {
        let token = token.clone();
        crumbs(&name, &path, move |folder| link_page_href(&token, folder))
    };
    let is_empty = entries.is_empty();
    let rows = entries
        .into_iter()
        .map(|entry| {
            let entry_path = join_path(&path, &entry.name);
            let open = link_page_href(&token, &entry_path);
            let download = if entry.is_folder {
                link_zip_href(&token, &entry_path)
            } else {
                link_file_href(&token, &entry_path, "download")
            };
            view! {
                <tr>
                    <td class="icon-cell">
                        {if entry.is_folder { view! { <FolderIcon/> }.into_any() } else { view! { <FileIcon/> }.into_any() }}
                    </td>
                    <td><a class="item-name" href=open>{entry.name.clone()}</a></td>
                    <td class="actions-cell">
                        <a class="row-action" href=download download rel="external"
                            title=if entry.is_folder { "Download as zip" } else { "Download" }>
                            "Download"
                        </a>
                    </td>
                    <td class="size-cell">{entry.size.map(format_size)}</td>
                    <td class="time-cell" title=utc_date_time(entry.changed_at)>{relative_time(now, entry.changed_at)}</td>
                </tr>
            }
        })
        .collect_view();
    view! {
        <Title text=title/>
        <div class="pane-title">
            <div class="link-title">
                <nav class="breadcrumbs" aria-label="Path">{trail}</nav>
                <p class="muted">"Shared by " {owner}</p>
            </div>
            <div class="toolbar">
                {(!is_empty).then(|| view! { <a class="button" href=zip download rel="external">"Download all"</a> })}
            </div>
        </div>
        {if is_empty {
            view! {
                <div class="empty-state">
                    <FolderIcon/>
                    <p>"This folder is empty."</p>
                </div>
            }
            .into_any()
        } else {
            view! {
                <table class="item-table link-table">
                    <thead>
                        <tr>
                            <th class="icon-cell"></th>
                            <th>"Name"</th>
                            <th class="actions-cell"></th>
                            <th class="size-cell">"Size"</th>
                            <th class="time-cell">"Modified"</th>
                        </tr>
                    </thead>
                    <tbody>{rows}</tbody>
                </table>
            }
            .into_any()
        }}
    }
}
