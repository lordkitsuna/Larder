//! A share link's page (D-035): `/d/<token>`, for anyone with the link.
//! It shows the file with its preview and a download button, or asks for
//! the link's password first.

use leptos::prelude::*;
use leptos_meta::Title;
use leptos_router::hooks::use_params_map;

use crate::auth::error_message;
use crate::file_page::preview_body;
use crate::format::format_size;
use crate::format::utc_date_time;
use crate::links_api::LinkShown;
use crate::links_api::LinkedFile;
use crate::links_api::UnlockLink;
use crate::links_api::open_link;

/// Where the link's file is served: inline for the preview, or as a
/// download.
fn link_file_href(token: &str, inline: bool) -> String {
    let what = if inline { "view" } else { "download" };
    format!("/api/v1/links/{token}/{what}")
}

#[component]
pub fn LinkPage() -> impl IntoView {
    let params = use_params_map();
    let token = move || params.read().get("token").unwrap_or_default();
    let unlock = ServerAction::<UnlockLink>::new();
    let shown = Resource::new(
        move || (token(), unlock.version().get()),
        |(token, _)| open_link(token),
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
        name,
        size,
        changed_at,
        owner,
        viewer,
        text,
        html,
        truncated,
    } = file;
    let download = link_file_href(&token, false);
    let body = preview_body(
        viewer,
        &name,
        link_file_href(&token, true),
        download.clone(),
        text,
        html,
    );
    view! {
        <Title text=format!("{name} · Larder")/>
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
