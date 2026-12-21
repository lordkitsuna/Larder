//! A file's versions: download any of them, or make one current again
//! (D-022). The file path is the `p` query parameter, as for folders.

use leptos::prelude::*;
use leptos_meta::Title;
use leptos_router::hooks::use_params_map;
use leptos_router::hooks::use_query_map;

use crate::auth::error_message;
use crate::files_api::FileVersions;
use crate::files_api::RestoreFileVersion;
use crate::files_api::VersionInfo;
use crate::files_api::file_history;
use crate::format::download_href;
use crate::format::format_size;
use crate::format::relative_time;
use crate::format::utc_date_time;
use crate::format::version_download_href;
use crate::library_page::breadcrumbs;

/// The history page.
#[component]
pub fn HistoryPage() -> impl IntoView {
    let params = use_params_map();
    let query = use_query_map();
    let library_id = move || params.read().get("id").unwrap_or_default();
    let path = move || query.read().get("p").unwrap_or_default();
    let restore = ServerAction::<RestoreFileVersion>::new();
    let history = Resource::new(
        move || (library_id(), path(), restore.version().get()),
        |(id, path, _)| file_history(id, path),
    );
    view! {
        <Transition fallback=|| view! { <p class="empty">"Loading…"</p> }>
            {move || history.get().map(|result| match result {
                Ok(history) => view! { <HistoryView history restore/> }.into_any(),
                Err(error) => view! { <p class="form-error">{error_message(&error)}</p> }.into_any(),
            })}
        </Transition>
    }
}

/// Title bar, the last restore's outcome and the versions.
#[component]
fn HistoryView(history: FileVersions, restore: ServerAction<RestoreFileVersion>) -> impl IntoView {
    let FileVersions {
        now,
        library,
        path,
        versions,
    } = history;
    let name = path.rsplit('/').next().unwrap_or_default().to_owned();
    let mut crumbs = breadcrumbs(&library.id, &library.name, &path);
    crumbs.push(view! { <span class="crumb-separator">"/"</span> }.into_any());
    crumbs.push(view! { <span class="crumb current">"History"</span> }.into_any());
    let outcome = move || {
        restore.value().get().map(|result| match result {
            Ok(()) => view! { <p class="notice">"The version was restored."</p> }.into_any(),
            Err(error) => view! { <p class="form-error">{error_message(&error)}</p> }.into_any(),
        })
    };
    let rows = versions
        .into_iter()
        .map(|version| {
            view! {
                <VersionRow version now library_id=library.id.clone() path=path.clone()
                    can_write=library.can_write() restore/>
            }
        })
        .collect_view();
    view! {
        <Title text=format!("History · {name} · Larder")/>
        <div class="pane-title">
            <nav class="breadcrumbs" aria-label="Path">{crumbs}</nav>
        </div>
        {outcome}
        <p class="muted trash-note">
            {if library.history_days.is_none() {
                "This library keeps every version."
            } else {
                "Earlier versions are kept for a year; the one before the current version is always kept."
            }}
        </p>
        <table class="item-table history-table">
            <thead>
                <tr>
                    <th class="time-cell">"Time"</th>
                    <th>"Modifier"</th>
                    <th>"Name"</th>
                    <th class="size-cell">"Size"</th>
                    <th class="actions-cell"></th>
                </tr>
            </thead>
            <tbody>{rows}</tbody>
        </table>
    }
}

/// One version of the file.
#[component]
fn VersionRow(
    version: VersionInfo,
    now: i64,
    library_id: String,
    path: String,
    /// Read-only users see no Restore button (D-031).
    can_write: bool,
    restore: ServerAction<RestoreFileVersion>,
) -> impl IntoView {
    let href = if version.current {
        download_href(&library_id, &path)
    } else {
        version_download_href(&library_id, &path, version.file_version_id)
    };
    let request = RestoreFileVersion {
        library_id,
        path,
        version: version.file_version_id,
    };
    let action = if version.current {
        view! { <span class="current-version">"Current version"</span> }.into_any()
    } else if !can_write {
        ().into_any()
    } else {
        view! {
            <button type="button" class="button subtle" disabled=move || restore.pending().get()
                on:click=move |_| { restore.dispatch(request.clone()); }>
                "Restore"
            </button>
        }
        .into_any()
    };
    view! {
        <tr class:current=version.current>
            <td class="time-cell" title=utc_date_time(version.changed_at)>
                {relative_time(now, version.changed_at)}
            </td>
            <td>{version.changed_by.unwrap_or_default()}</td>
            <td><span class="item-name">{version.name}</span></td>
            <td class="size-cell">{format_size(version.size)}</td>
            <td class="actions-cell">
                <a class="button subtle" href=href download rel="external">"Download"</a>
                {action}
            </td>
        </tr>
    }
}
