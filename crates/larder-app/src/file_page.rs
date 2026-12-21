//! A file's page: its details and a preview (D-028). The path is the `p`
//! query parameter, as for folders.

use leptos::prelude::*;
use leptos_meta::Title;
use leptos_router::hooks::use_params_map;
use leptos_router::hooks::use_query_map;

use crate::auth::error_message;
use crate::files_api::FileShown;
use crate::files_api::Viewer;
use crate::files_api::file_preview;
use crate::format::download_href;
use crate::format::file_href;
use crate::format::format_size;
use crate::format::history_href;
use crate::format::join_path;
use crate::format::relative_time;
use crate::format::utc_date_time;
use crate::format::view_href;
use crate::library_page::breadcrumbs;

/// The file page.
#[component]
pub fn FilePage() -> impl IntoView {
    let params = use_params_map();
    let query = use_query_map();
    let library_id = move || params.read().get("id").unwrap_or_default();
    let path = move || query.read().get("p").unwrap_or_default();
    let preview = Resource::new(
        move || (library_id(), path()),
        |(id, path)| file_preview(id, path),
    );
    view! {
        <Transition fallback=|| view! { <p class="empty">"Loading…"</p> }>
            {move || preview.get().map(|result| match result {
                Ok(preview) => view! { <FileView preview/> }.into_any(),
                Err(error) => view! { <p class="form-error">{error_message(&error)}</p> }.into_any(),
            })}
        </Transition>
    }
}

#[component]
fn FileView(preview: FileShown) -> impl IntoView {
    let FileShown {
        now,
        library,
        path,
        name,
        size,
        changed_at,
        viewer,
        text,
        html,
        truncated,
        previous,
        next,
    } = preview;
    let folder = match path.rsplit_once('/') {
        Some(("", _)) | None => "/".to_owned(),
        Some((folder, _)) => folder.to_owned(),
    };
    let crumbs = breadcrumbs(&library.id, &library.name, &path);
    let sibling = |name: Option<String>, label: &'static str, title: &'static str| {
        match name {
            Some(name) => view! {
                <a class="button subtle" href=file_href(&library.id, &join_path(&folder, &name)) title=format!("{title}: {name}")>
                    {label}
                </a>
            }
            .into_any(),
            None => view! { <span class="button subtle disabled" aria-disabled="true">{label}</span> }.into_any(),
        }
    };
    let body = preview_body(
        viewer,
        &name,
        view_href(&library.id, &path),
        download_href(&library.id, &path),
        text,
        html,
    );
    let more = truncated.then(|| {
        view! {
            <p class="muted preview-truncated">
                "Showing the first 1 MiB. Download the file to see all of it."
            </p>
        }
    });
    view! {
        <Title text=format!("{name} · Larder")/>
        <div class="pane-title">
            <nav class="breadcrumbs" aria-label="Path">{crumbs}</nav>
            <div class="toolbar">
                {sibling(previous, "‹", "Previous file")}
                {sibling(next, "›", "Next file")}
                <a class="button subtle" href=history_href(&library.id, &path)>"History"</a>
                <a class="button" href=download_href(&library.id, &path) download rel="external">"Download"</a>
            </div>
        </div>
        <p class="muted file-facts">
            {format_size(size)} " · modified "
            <span title=utc_date_time(changed_at)>{relative_time(now, changed_at)}</span>
        </p>
        {body}
        {more}
    }
}

/// The viewer of a file: `source` serves it inline, `download` as a
/// download; `text` and `html` are the content of text and Markdown files.
pub(crate) fn preview_body(
    viewer: Viewer,
    name: &str,
    source: String,
    download: String,
    text: Option<String>,
    html: Option<String>,
) -> AnyView {
    match viewer {
        Viewer::Image => view! {
            <div class="preview-media"><img class="preview-image" src=source alt=name.to_owned()/></div>
        }
        .into_any(),
        Viewer::Audio => view! {
            <div class="preview-media"><audio controls preload="metadata" src=source></audio></div>
        }
        .into_any(),
        Viewer::Video => view! {
            <div class="preview-media"><video class="preview-video" controls preload="metadata" src=source></video></div>
        }
        .into_any(),
        Viewer::Pdf => view! { <iframe class="preview-pdf" src=source title=name.to_owned()></iframe> }.into_any(),
        Viewer::Text => view! { <pre class="preview-text">{text.unwrap_or_default()}</pre> }.into_any(),
        Viewer::Markdown => view! {
            <article class="preview-markdown" inner_html=html.unwrap_or_default()></article>
        }
        .into_any(),
        Viewer::None => view! {
            <div class="empty-state">
                <p>"There is no preview for this file."</p>
                <a class="button" href=download download rel="external">"Download"</a>
            </div>
        }
        .into_any(),
    }
}
