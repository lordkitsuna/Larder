//! A share link's page (D-035): `/d/<token>`, for anyone with the link.
//! It shows the file with its preview and a download button, or a folder
//! to browse (`?p=` is the path inside it), or, for an upload link
//! (`/u/<token>`), a place to drop files (D-037); it asks for the link's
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
use crate::format::link_upload_href;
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
    // Goes up when files were added through the link (D-060).
    let added = RwSignal::new(0u32);
    // What was sent from a folder of the link; kept across its reloads.
    let sent = RwSignal::new(Vec::<Sent>::new());
    let shown = Resource::new(
        move || (token(), path(), unlock.version().get(), added.get()),
        |(token, path, _, _)| open_link(token, path),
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
                        Ok(LinkShown::Folder(folder)) => view! { <LinkedFolderView token=token() folder added sent/> }.into_any(),
                        Ok(LinkShown::Upload { name, owner }) => view! { <LinkUploader token=token() name owner/> }.into_any(),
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
        truncated,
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
fn LinkedFolderView(
    token: String,
    folder: LinkedFolder,
    added: RwSignal<u32>,
    sent: RwSignal<Vec<Sent>>,
) -> impl IntoView {
    let LinkedFolder {
        now,
        name,
        owner,
        path,
        can_upload,
        mut entries,
    } = folder;
    let uploader = can_upload.then(|| {
        let (token, path) = (token.clone(), path.clone());
        view! {
            <label class="button link-upload-button">
                "Upload"
                <input type="file" multiple class="link-drop-input"
                    on:change=move |event| {
                        if let Some(files) = picked(&event) {
                            send_files(token.clone(), path.clone(), files, sent, Some(added));
                        }
                    }/>
            </label>
        }
    });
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
                        {if entry.is_folder { view! { <FolderIcon/> }.into_any() } else { view! { <FileIcon name=entry.name.clone()/> }.into_any() }}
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
                {uploader}
                {(!is_empty).then(|| view! { <a class="button" href=zip download rel="external">"Download all"</a> })}
            </div>
        </div>
        <SentList sent/>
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

/// One file sent through an upload link, and how it went.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Sent {
    name: String,
    /// `None` while it is on its way; then the name it got or the error.
    result: Option<Result<String, String>>,
}

#[component]
fn LinkUploader(token: String, name: String, owner: String) -> impl IntoView {
    let token = StoredValue::new(token);
    let sent = RwSignal::new(Vec::<Sent>::new());
    let dragging = RwSignal::new(false);
    let send = move |files| send_files(token.get_value(), "/".to_owned(), files, sent, None);
    view! {
        <Title text=format!("Upload to {name} · Larder")/>
        <div class="pane-title">
            <div class="link-title">
                <h1>"Upload to " {name}</h1>
                <p class="muted">"Shared by " {owner} ". You can add files; you can't see what is already there."</p>
            </div>
        </div>
        <label class="link-drop" class:dragging=move || dragging.get()
            on:dragover=move |event: leptos::ev::DragEvent| {
                event.prevent_default();
                dragging.set(true);
            }
            on:dragleave=move |_| dragging.set(false)
            on:drop=move |event: leptos::ev::DragEvent| {
                event.prevent_default();
                dragging.set(false);
                if let Some(list) = event.data_transfer().and_then(|transfer| transfer.files()) {
                    send(file_list(&list));
                }
            }>
            <input type="file" multiple class="link-drop-input"
                on:change=move |event| {
                    if let Some(files) = picked(&event) {
                        send(files);
                    }
                }/>
            <span class="button">"Choose files"</span>
            <span class="muted">" or drop them here"</span>
        </label>
        <SentList sent/>
    }
}

/// The files sent through the link, and how each went.
#[component]
fn SentList(sent: RwSignal<Vec<Sent>>) -> impl IntoView {
    view! {
        <ul class="link-sent">
            <For each=move || sent.get().into_iter().enumerate() key=|(index, item)| (*index, item.result.clone()) let:((_, item))>
                <li class="link-sent-item">
                    <span class="link-sent-name">{item.name.clone()}</span>
                    {match item.result.clone() {
                        None => view! { <span class="muted">"Uploading…"</span> }.into_any(),
                        Some(Ok(saved)) if saved == item.name => view! { <span class="upload-done">"Uploaded"</span> }.into_any(),
                        Some(Ok(saved)) => view! { <span class="upload-done">{format!("Uploaded as {saved}")}</span> }.into_any(),
                        Some(Err(error)) => view! { <span class="form-error">{error}</span> }.into_any(),
                    }}
                </li>
            </For>
        </ul>
    }
}

/// The files picked in a file input, which is then emptied for the next.
fn picked(event: &leptos::ev::Event) -> Option<Vec<web_sys::File>> {
    use wasm_bindgen::JsCast;
    let input = event
        .target()
        .and_then(|target| target.dyn_into::<web_sys::HtmlInputElement>().ok())?;
    let files = input.files().map(|list| file_list(&list));
    input.set_value("");
    files
}

/// Sends `files` through the link into the folder `path` inside it, one
/// after another in the order given, noting each in `sent`; then bumps
/// `added`, if given, so the listing shows them.
fn send_files(
    token: String,
    path: String,
    files: Vec<web_sys::File>,
    sent: RwSignal<Vec<Sent>>,
    added: Option<RwSignal<u32>>,
) {
    let first = sent.with_untracked(Vec::len);
    sent.update(|list| {
        list.extend(files.iter().map(|file| Sent {
            name: file.name(),
            result: None,
        }));
    });
    leptos::task::spawn_local(async move {
        for (offset, file) in files.into_iter().enumerate() {
            let result = put_file(&token, &path, &file).await;
            sent.update(|list| {
                if let Some(item) = list.get_mut(first + offset) {
                    item.result = Some(result);
                }
            });
        }
        if let Some(added) = added {
            added.update(|count| *count += 1);
        }
    });
}

fn file_list(list: &web_sys::FileList) -> Vec<web_sys::File> {
    (0..list.length())
        .filter_map(|index| list.get(index))
        .collect()
}

/// PUTs `file` through the link into the folder `path` inside it,
/// streamed by the browser; the name it got, or a message.
async fn put_file(token: &str, path: &str, file: &web_sys::File) -> Result<String, String> {
    use wasm_bindgen::JsCast;
    use wasm_bindgen_futures::JsFuture;

    let failed = || "The upload failed. Please try again.".to_owned();
    let init = web_sys::RequestInit::new();
    init.set_method("PUT");
    init.set_body(file);
    let response = JsFuture::from(
        window().fetch_with_str_and_init(&link_upload_href(token, path, &file.name()), &init),
    )
    .await
    .map_err(|_| failed())?
    .dyn_into::<web_sys::Response>()
    .map_err(|_| failed())?;
    let body = JsFuture::from(response.json().map_err(|_| failed())?)
        .await
        .map_err(|_| failed())?;
    let field = |name: &str| {
        js_sys::Reflect::get(&body, &name.into())
            .ok()
            .and_then(|value| value.as_string())
    };
    if response.ok() {
        field("name").ok_or_else(failed)
    } else {
        Err(field("error").map_or_else(failed, |error| {
            let mut chars = error.chars();
            let first = chars
                .next()
                .map(|first| first.to_uppercase().collect::<String>())
                .unwrap_or_default();
            format!("{first}{}.", chars.as_str())
        }))
    }
}
