//! A library's history (D-025): its changes, newest first, under the day
//! they were made, a page at a time; each opens a snapshot and lists the
//! entries it touched. A date and a name narrow the list (D-061).

use leptos::prelude::*;
use leptos_meta::Title;
use leptos_router::components::Form;
use leptos_router::hooks::use_params_map;
use leptos_router::hooks::use_query_map;

use crate::auth::error_message;
use crate::files_api::ChangeInfo;
use crate::files_api::ChangedEntries;
use crate::files_api::LibraryChanges;
use crate::files_api::change_items;
use crate::files_api::list_changes;
use crate::format::changes_href;
use crate::format::filtered_changes_href;
use crate::format::folder_href;
use crate::format::snapshot_href;
use crate::format::utc_clock;
use crate::format::utc_date_time;
use crate::format::utc_day;
use crate::icons::FileIcon;
use crate::icons::FolderIcon;

/// What the query asks for: `before` (a change), `date` and `q` (a name).
#[derive(Debug, Clone, PartialEq, Eq)]
struct Wanted {
    library_id: String,
    before: Option<i64>,
    date: String,
    name: String,
}

#[component]
pub fn ChangesPage() -> impl IntoView {
    let params = use_params_map();
    let query = use_query_map();
    let wanted = move || {
        let query = query.read();
        Wanted {
            library_id: params.read().get("id").unwrap_or_default(),
            before: query.get("before").and_then(|seq| seq.parse().ok()),
            date: query.get("date").unwrap_or_default(),
            name: query.get("q").unwrap_or_default(),
        }
    };
    let listing = Resource::new(wanted, |wanted| {
        list_changes(
            wanted.library_id,
            wanted.before,
            Some(wanted.date),
            Some(wanted.name),
        )
    });
    view! {
        <Transition fallback=|| view! { <p class="empty">"Loading…"</p> }>
            {move || listing.get().map(|result| match result {
                Ok(changes) => view! { <ChangesView changes wanted=wanted()/> }.into_any(),
                Err(error) => view! { <p class="form-error">{error_message(&error)}</p> }.into_any(),
            })}
        </Transition>
    }
}

#[component]
fn ChangesView(changes: LibraryChanges, wanted: Wanted) -> impl IntoView {
    let LibraryChanges {
        now: _,
        library,
        changes,
        more,
    } = changes;
    let filtered = !wanted.date.is_empty() || !wanted.name.is_empty();
    let older = more
        .then(|| changes.last().map(|change| change.seq))
        .flatten()
        .map(|seq| {
            let href = filtered_changes_href(&library.id, Some(seq), &wanted.date, &wanted.name);
            view! { <p class="more-changes"><a class="button subtle" href=href>"Older changes"</a></p> }
        });
    let id = StoredValue::new(library.id.clone());
    let encrypted = library.encrypted;
    // A heading row for each day, then its changes.
    let mut day = None;
    let mut rows = Vec::new();
    for change in changes.iter().cloned() {
        let this_day = change.created_at.div_euclid(86_400);
        if day != Some(this_day) {
            day = Some(this_day);
            rows.push(
                view! {
                    <tr class="day-row"><th colspan="4" scope="colgroup">{utc_day(change.created_at)}</th></tr>
                }
                .into_any(),
            );
        }
        rows.push(view! { <ChangeRow change id=id.get_value() encrypted/> }.into_any());
    }
    let empty = changes.is_empty();
    let history = changes_href(&library.id, None);
    view! {
        <Title text=format!("History · {} · Larder", library.name)/>
        <div class="pane-title">
            <nav class="breadcrumbs" aria-label="Path">
                <a class="crumb" href=folder_href(&library.id, "/")>{library.name.clone()}</a>
                <span class="crumb-separator">"/"</span>
                <span class="crumb current">"History"</span>
            </nav>
            <Form method="GET" action=history.clone() attr:class="toolbar changes-filter">
                <label class="changes-filter-field">
                    <span class="muted">"Up to"</span>
                    <input type="date" name="date" value=wanted.date.clone() aria-label="Changes up to this day"/>
                </label>
                {(!encrypted).then(|| view! {
                    <input type="search" name="q" class="filter-input" placeholder="File name"
                        value=wanted.name.clone() aria-label="Changes to files with this name"/>
                })}
                <button type="submit" class="button subtle">"Show"</button>
                {filtered.then(|| view! { <a class="button subtle" href=history.clone()>"All changes"</a> })}
            </Form>
        </div>
        <p class="muted trash-note">
            "Every change to the library, by day (UTC). View a snapshot to see the library as it was "
            "after a change, and to restore files, folders or the whole library from it. "
            {if library.history_days.is_none() {
                "This library keeps all of its history."
            } else {
                "Snapshots go back a year; files deleted more than 30 days ago are not in them."
            }}
        </p>
        {if empty {
            view! {
                <div class="empty-state">
                    <p>{if filtered { "No changes match." } else { "No changes yet." }}</p>
                </div>
            }
            .into_any()
        } else {
            view! {
                <table class="item-table changes-table">
                    <thead>
                        <tr>
                            <th class="time-cell">"Time"</th>
                            <th>"Modifier"</th>
                            <th>"Change"</th>
                            <th class="actions-cell"></th>
                        </tr>
                    </thead>
                    <tbody>{rows}</tbody>
                </table>
            }
            .into_any()
        }}
        {older}
    }
}

/// One change: when, by whom and what; its snapshot, and for plain
/// libraries the entries it touched, fetched when asked for.
#[component]
fn ChangeRow(change: ChangeInfo, id: String, encrypted: bool) -> impl IntoView {
    let open = RwSignal::new(false);
    let href = snapshot_href(&id, change.seq, "/");
    let seq = change.seq;
    let entries_of = StoredValue::new(id.clone());
    view! {
        <tr>
            <td class="time-cell" title=utc_date_time(change.created_at)>{utc_clock(change.created_at)}</td>
            <td>{change.author.unwrap_or_default()}</td>
            <td class="change-description">
                {crate::encrypted_library::shown_text(&id, encrypted, change.description)}
            </td>
            <td class="actions-cell">
                {(!encrypted).then(|| view! {
                    <button type="button" class="button subtle change-files-toggle"
                        aria-expanded=move || open.get().to_string()
                        on:click=move |_| open.update(|value| *value = !*value)>
                        "Files"
                    </button>
                })}
                <a class="button subtle" href=href>"View snapshot"</a>
            </td>
        </tr>
        {move || open.get().then(|| view! {
            <tr class="change-files-row">
                <td colspan="4"><ChangeEntries id=entries_of.get_value() seq/></td>
            </tr>
        })}
    }
}

/// The entries change `seq` touched.
#[component]
fn ChangeEntries(id: String, seq: i64) -> impl IntoView {
    let entries = Resource::new(move || (id.clone(), seq), |(id, seq)| change_items(id, seq));
    view! {
        <Suspense fallback=|| view! { <p class="muted">"Loading…"</p> }>
            {move || entries.get().map(|result| match result {
                Ok(list) => view! { <EntryList list/> }.into_any(),
                Err(error) => view! { <p class="form-error">{error_message(&error)}</p> }.into_any(),
            })}
        </Suspense>
    }
}

#[component]
fn EntryList(list: ChangedEntries) -> impl IntoView {
    if list.entries.is_empty() {
        return view! {
            <p class="muted">"No files to list: the library's settings, or history no longer kept."</p>
        }
        .into_any();
    }
    let limited = list.limited.then(|| {
        view! { <li class="muted">"And more: the snapshot shows them all."</li> }
    });
    view! {
        <ul class="change-files">
            {list
                .entries
                .into_iter()
                .map(|entry| {
                    let what = match entry.change.as_str() {
                        "added" => "Added",
                        "deleted" => "Deleted",
                        "renamed" => "Renamed",
                        "moved" => "Moved",
                        _ => "Changed",
                    };
                    view! {
                        <li class=format!("change-file change-{}", entry.change)>
                            {if entry.is_folder {
                                view! { <FolderIcon/> }.into_any()
                            } else {
                                view! { <FileIcon name=entry.name.clone()/> }.into_any()
                            }}
                            <span class="change-kind">{what}</span>
                            <span class="change-name">
                                {entry.old_name.map(|old| format!("{old} → "))}
                                {entry.name}
                            </span>
                        </li>
                    }
                })
                .collect_view()}
            {limited}
        </ul>
    }
    .into_any()
}
