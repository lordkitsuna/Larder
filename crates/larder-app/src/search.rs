//! Searching names (D-058) and contents (D-091) across every library the
//! user can open.

use leptos::prelude::*;
use leptos_meta::Title;
use leptos_router::hooks::use_query_map;
use serde::Deserialize;
use serde::Serialize;

use crate::auth::error_message;
use crate::format::file_href;
use crate::format::folder_href;
use crate::format::format_size;
use crate::format::relative_time;
use crate::format::utc_date_time;
use crate::icons::FileIcon;
use crate::icons::FolderIcon;

/// One entry whose name matched.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchResult {
    /// The library, or folder share, it is opened through.
    pub scope_id: String,
    /// That library's or shared folder's name.
    pub scope_name: String,
    /// Its path there.
    pub path: String,
    pub name: String,
    pub is_folder: bool,
    pub size: Option<i64>,
    pub changed_at: i64,
}

/// A piece of a content match's snippet.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnippetPiece {
    pub text: String,
    /// One of the words searched for.
    pub matched: bool,
}

/// A file whose contents matched.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContentResult {
    pub scope_id: String,
    pub scope_name: String,
    pub path: String,
    pub name: String,
    pub size: i64,
    pub changed_at: i64,
    /// Where the words are.
    pub snippet: Vec<SnippetPiece>,
}

/// What a search found.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchResults {
    pub now: i64,
    /// The term, trimmed.
    pub term: String,
    /// Too short to search for.
    pub too_short: bool,
    /// There may be more than these.
    pub limited: bool,
    pub results: Vec<SearchResult>,
    /// Files whose contents match.
    pub contents: ContentMatches,
}

/// Files whose contents match (D-091).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContentMatches {
    /// The newest first.
    pub files: Vec<ContentResult>,
    /// There may be more than these.
    pub more: bool,
    /// Content search is turned off on this server (D-093).
    pub off: bool,
}

/// Entries whose names contain `term`, and files whose contents match
/// it, wherever the user can open them.
#[server(endpoint = "search")]
pub async fn search_names(term: String) -> Result<SearchResults, ServerFnError> {
    use crate::files_api::server;
    let (services, user) = crate::auth::signed_in()?;
    let term = term.trim().to_owned();
    let hits = larder_service::search(&services.database, &user, &term)
        .await
        .map_err(server::files_error)?;
    let content_hits = larder_service::search_contents(&services.database, &user, &term)
        .await
        .map_err(server::files_error)?;
    let contents_off = !larder_service::content_search_enabled(&services.database)
        .await
        .map_err(|error| server::files_error(larder_service::FilesError::Database(error)))?;
    let more = content_hits.len() >= larder_service::CONTENT_SEARCH_LIMIT;
    let files = content_hits
        .into_iter()
        .map(|hit| ContentResult {
            scope_id: hit.scope.to_string(),
            scope_name: hit.scope_name,
            name: hit.path.last().cloned().unwrap_or_default(),
            path: format!("/{}", hit.path.join("/")),
            size: hit.size,
            changed_at: hit.changed_at,
            snippet: larder_service::snippet_parts(&hit.snippet)
                .into_iter()
                .map(|part| SnippetPiece {
                    text: part.text,
                    matched: part.matched,
                })
                .collect(),
        })
        .collect();
    Ok(SearchResults {
        contents: ContentMatches {
            files,
            more,
            off: contents_off,
        },
        now: server::now(),
        too_short: term.chars().count() < larder_service::MIN_SEARCH_LENGTH,
        limited: hits.len() >= larder_service::SEARCH_LIMIT,
        term,
        results: hits
            .into_iter()
            .map(|hit| SearchResult {
                scope_id: hit.scope.to_string(),
                scope_name: hit.scope_name,
                name: hit.path.last().cloned().unwrap_or_default(),
                path: format!("/{}", hit.path.join("/")),
                is_folder: hit.is_folder,
                size: hit.size,
                changed_at: hit.changed_at,
            })
            .collect(),
    })
}

/// The search page, `/search?q=…`.
#[component]
pub fn SearchPage() -> impl IntoView {
    let query = use_query_map();
    let term = move || query.read().get("q").unwrap_or_default();
    let results = Resource::new(term, search_names);
    view! {
        <Title text=move || format!("Search: {} · Larder", term())/>
        <div class="pane-title">
            <h1>"Search"</h1>
        </div>
        <Transition fallback=|| view! { <p class="empty">"Searching…"</p> }>
            {move || results.get().map(|result| match result {
                Ok(results) => view! { <ResultList results/> }.into_any(),
                Err(error) => view! { <p class="form-error">{error_message(&error)}</p> }.into_any(),
            })}
        </Transition>
    }
}

/// The results, or why there are none.
#[component]
fn ResultList(results: SearchResults) -> impl IntoView {
    let SearchResults {
        now,
        term,
        too_short,
        limited,
        results,
        contents:
            ContentMatches {
                files: contents,
                more: more_contents,
                off: contents_off,
            },
    } = results;
    if too_short {
        return view! {
            <p class="muted search-note">"Type at least two characters to search for."</p>
        }
        .into_any();
    }
    if results.is_empty() && contents.is_empty() {
        return view! {
            <div class="empty-state">
                <p>"Nothing found for “" {term} "”."</p>
                {off_note(contents_off)}
                <p class="muted">"Encrypted libraries aren't searched: their names and contents are sealed."</p>
            </div>
        }
        .into_any();
    }
    let count = results.len();
    let names = (count > 0).then(|| {
        view! {
            <h2 class="search-heading">"Names"</h2>
            <p class="muted search-note">
                {if limited {
                    format!("The first {count} names containing “{term}”.")
                } else if count == 1 {
                    format!("1 name contains “{term}”.")
                } else {
                    format!("{count} names contain “{term}”.")
                }}
            </p>
            <table class="item-table search-table">
                <thead>
                    <tr>
                        <th class="icon-cell"></th>
                        <th>"Name"</th>
                        <th>"Where"</th>
                        <th class="size-cell">"Size"</th>
                        <th class="time-cell">"Modified"</th>
                    </tr>
                </thead>
                <tbody>
                    {results.into_iter().map(|result| view! { <ResultRow result now/> }).collect_view()}
                </tbody>
            </table>
        }
    });
    let found = contents.len();
    let matches = (found > 0).then(|| {
        view! {
            <h2 class="search-heading">"Contents"</h2>
            <p class="muted search-note">
                {if more_contents {
                    format!("The {found} newest files whose contents match.")
                } else if found == 1 {
                    "1 file's contents match.".to_owned()
                } else {
                    format!("{found} files' contents match.")
                }}
            </p>
            <ul class="content-results">
                {contents.into_iter().map(|result| view! { <ContentRow result now/> }).collect_view()}
            </ul>
        }
    });
    view! { {names} {matches} {off_note(contents_off)} }.into_any()
}

/// Says only names are searched, when content search is off (D-093).
fn off_note(off: bool) -> Option<impl IntoView> {
    off.then(|| {
        view! {
            <p class="muted search-note">"Only names are searched here: an administrator turned content search off."</p>
        }
    })
}

/// One file whose contents matched: its name, its place and where the
/// words are.
#[component]
fn ContentRow(result: ContentResult, now: i64) -> impl IntoView {
    let folder = match result.path.rsplit_once('/') {
        Some(("", _)) | None => "/".to_owned(),
        Some((folder, _)) => folder.to_owned(),
    };
    let place = if folder == "/" {
        result.scope_name.clone()
    } else {
        format!("{}{folder}", result.scope_name)
    };
    view! {
        <li class="content-result">
            <div class="content-result-head">
                <FileIcon name=result.name.clone()/>
                <a class="item-name" href=file_href(&result.scope_id, &result.path)>{result.name.clone()}</a>
                <a class="search-place" href=folder_href(&result.scope_id, &folder)>{place}</a>
                <span class="muted">{format_size(result.size)}</span>
                <span class="muted" title=utc_date_time(result.changed_at)>{relative_time(now, result.changed_at)}</span>
            </div>
            <p class="content-snippet">
                {result.snippet.into_iter().map(|piece| if piece.matched {
                    view! { <mark>{piece.text}</mark> }.into_any()
                } else {
                    piece.text.into_any()
                }).collect_view()}
            </p>
        </li>
    }
}

/// One entry found: its name opens it, its place opens the folder it is in.
#[component]
fn ResultRow(result: SearchResult, now: i64) -> impl IntoView {
    let folder = match result.path.rsplit_once('/') {
        Some(("", _)) | None => "/".to_owned(),
        Some((folder, _)) => folder.to_owned(),
    };
    let place = if folder == "/" {
        result.scope_name.clone()
    } else {
        format!("{}{folder}", result.scope_name)
    };
    let open = if result.is_folder {
        folder_href(&result.scope_id, &result.path)
    } else {
        file_href(&result.scope_id, &result.path)
    };
    view! {
        <tr>
            <td class="icon-cell">
                {if result.is_folder {
                    view! { <FolderIcon/> }.into_any()
                } else {
                    view! { <FileIcon name=result.name.clone()/> }.into_any()
                }}
            </td>
            <td><a class="item-name" href=open>{result.name.clone()}</a></td>
            <td><a class="search-place" href=folder_href(&result.scope_id, &folder)>{place}</a></td>
            <td class="size-cell">{result.size.map(format_size)}</td>
            <td class="time-cell" title=utc_date_time(result.changed_at)>{relative_time(now, result.changed_at)}</td>
        </tr>
    }
}
