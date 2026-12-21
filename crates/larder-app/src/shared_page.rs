//! "Shared with me" (libraries and folders other users have shared with the
//! user, D-031, D-033) and "Shared with all" (libraries shared with
//! everyone, D-034).

use leptos::prelude::*;
use leptos_meta::Title;

use crate::auth::error_message;
use crate::files_api::LibraryList;
use crate::format::folder_href;
use crate::format::relative_time;
use crate::format::utc_date_time;
use crate::icons::FolderIcon;
use crate::icons::LibraryIcon;
use crate::share_dialog::permission_label;
use crate::sharing_api::shared_libraries;
use crate::sharing_api::shared_with_all;

#[component]
pub fn SharedPage() -> impl IntoView {
    let libraries = Resource::new(|| (), |()| shared_libraries());
    view! {
        <SharedList title="Shared with me" empty="Nothing has been shared with you yet." libraries/>
    }
}

#[component]
pub fn SharedWithAllPage() -> impl IntoView {
    let libraries = Resource::new(|| (), |()| shared_with_all());
    view! {
        <SharedList title="Shared with all" empty="No one has shared a library with everyone yet." libraries/>
    }
}

#[component]
fn SharedList(
    title: &'static str,
    empty: &'static str,
    libraries: Resource<Result<LibraryList, ServerFnError>>,
) -> impl IntoView {
    view! {
        <Title text=format!("{title} · Larder")/>
        <div class="pane-title">
            <h1>{title}</h1>
        </div>
        <Transition fallback=|| view! { <p class="empty">"Loading…"</p> }>
            {move || libraries.get().map(|result| match result {
                Err(error) => view! { <p class="form-error">{error_message(&error)}</p> }.into_any(),
                Ok(list) if list.libraries.is_empty() => view! {
                    <div class="empty-state">
                        <LibraryIcon/>
                        <p>{empty}</p>
                    </div>
                }
                .into_any(),
                Ok(list) => {
                    let now = list.now;
                    view! {
                        <table class="item-table">
                            <thead>
                                <tr>
                                    <th class="icon-cell"></th>
                                    <th>"Name"</th>
                                    <th>"Shared by"</th>
                                    <th>"Permission"</th>
                                    <th class="time-cell">"Modified"</th>
                                </tr>
                            </thead>
                            <tbody>
                                {list
                                    .libraries
                                    .into_iter()
                                    .map(|library| view! {
                                        <tr>
                                            <td class="icon-cell">
                                                {if library.folder { view! { <FolderIcon/> }.into_any() } else { view! { <LibraryIcon/> }.into_any() }}
                                            </td>
                                            <td>
                                                <a class="item-name" href=folder_href(&library.id, "/")>
                                                    {if library.encrypted {
                                                        view! { <crate::encrypted_library::SealedText library_id=library.id.clone() text=library.name.clone()
                                                            locked=crate::encrypted_library::LOCKED_NAME/> }.into_any()
                                                    } else {
                                                        library.name.clone().into_any()
                                                    }}
                                                </a>
                                                <crate::favorites::Star library_id=library.id.clone() path="/".to_owned() starred=library.starred/>
                                            </td>
                                            <td class="muted">{library.owner.clone().unwrap_or_default()}</td>
                                            <td class="muted">{permission_label(&library.access)}</td>
                                            <td class="time-cell" title=utc_date_time(library.updated_at)>
                                                {relative_time(now, library.updated_at)}
                                            </td>
                                        </tr>
                                    })
                                    .collect_view()}
                            </tbody>
                        </table>
                    }
                    .into_any()
                }
            })}
        </Transition>
    }
}
