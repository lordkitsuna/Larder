//! The frame around every signed-in page: top bar, side navigation, main pane.

use leptos::prelude::*;
use leptos_router::components::A;
use leptos_router::components::Outlet;

use crate::auth::LogOut;
use crate::auth::current_user;
use crate::uploads::UploadPanel;
use crate::uploads::Uploads;
use crate::user_info::UserInfo;

/// Top bar with the user menu, side navigation, and the routed page.
#[component]
pub fn Frame() -> impl IntoView {
    let user = Resource::new(|| (), |()| current_user());
    let uploads = Uploads::new();
    provide_context(uploads);
    // Leaving the page would end the uploads: let the browser ask first.
    let listener = window_event_listener(leptos::ev::beforeunload, move |event| {
        if uploads.is_busy() {
            event.prevent_default();
        }
    });
    on_cleanup(move || listener.remove());

    view! {
        <div class="frame">
            <header class="top-bar">
                <a class="logo" href="/">"Larder"</a>
                <Transition fallback=|| ()>
                    {move || {
                        user.get()
                            .and_then(Result::ok)
                            .flatten()
                            .map(|user| view! { <UserMenu user/> })
                    }}
                </Transition>
            </header>
            <nav class="side-nav" aria-label="Main">
                <h2 class="side-nav-heading">"Files"</h2>
                // `A` marks the link of the current page with aria-current="page".
                <A href="/" exact=true attr:class="side-nav-item">"My Libraries"</A>
                <A href="/favorites" attr:class="side-nav-item">"Favorites"</A>
                <A href="/shared" attr:class="side-nav-item">"Shared with me"</A>
                <A href="/shared-with-all" attr:class="side-nav-item">"Shared with all"</A>
                <A href="/groups" attr:class="side-nav-item">"Groups"</A>
                <A href="/share-admin" attr:class="side-nav-item">"Share Admin"</A>
                <Transition fallback=|| ()>
                    {move || {
                        user.get()
                            .and_then(Result::ok)
                            .flatten()
                            .filter(|user| user.is_admin)
                            .map(|_| view! {
                                <h2 class="side-nav-heading">"Admin"</h2>
                                <A href="/admin/users" attr:class="side-nav-item">"Users"</A>
                                <A href="/admin/libraries" attr:class="side-nav-item">"Libraries"</A>
                                <A href="/admin/storage" attr:class="side-nav-item">"Storage"</A>
                            })
                    }}
                </Transition>
            </nav>
            <main class="main-pane">
                <Outlet/>
            </main>
            <UploadPanel/>
        </div>
    }
}

/// The signed-in user's name, opening a menu with Settings and Log out. A
/// `<details>` element, so it opens without JavaScript too.
#[component]
fn UserMenu(user: UserInfo) -> impl IntoView {
    let log_out = ServerAction::<LogOut>::new();
    let menu = NodeRef::<leptos::html::Details>::new();
    let close = move |_| {
        if let Some(menu) = menu.get() {
            menu.set_open(false);
        }
    };
    let shown_name = user.shown_name().to_owned();
    view! {
        <details class="user-menu" node_ref=menu>
            <summary class="user-name">{shown_name.clone()}</summary>
            <div class="menu" role="menu">
                <div class="menu-header">
                    <strong>{shown_name}</strong>
                    <span class="muted">{user.username}</span>
                    {user.space.map(|(usage, quota)| view! {
                        <span class="muted space-used">
                            {format!("{} of {} used", crate::format::format_size(usage), crate::format::format_size(quota))}
                        </span>
                    })}
                </div>
                <a class="menu-item" role="menuitem" href="/settings" on:click=close>"Settings"</a>
                {user.is_admin.then(|| view! {
                    <a class="menu-item" role="menuitem" href="/admin/users" on:click=close>"Admin"</a>
                })}
                <ActionForm action=log_out>
                    <button type="submit" class="menu-item" role="menuitem"
                        on:click=|_| crate::encryption::forget_all_keys()>"Log out"</button>
                </ActionForm>
            </div>
        </details>
    }
}
