//! The frame around every signed-in page: top bar, side navigation, main pane.

use leptos::prelude::*;
use leptos_router::components::A;
use leptos_router::components::Form;
use leptos_router::components::Outlet;
use leptos_router::hooks::use_location;
use leptos_router::hooks::use_query_map;

use crate::auth::LogOut;
use crate::auth::current_user;
use crate::uploads::UploadPanel;
use crate::uploads::Uploads;
use crate::user_info::SpaceLevel;
use crate::user_info::UserInfo;

/// Top bar with the user menu, side navigation, and the routed page.
#[component]
pub fn Frame() -> impl IntoView {
    let user = Resource::new(|| (), |()| current_user());
    let uploads = Uploads::new();
    provide_context(uploads);
    // The user's space, for warnings (D-059); fetched again as uploads land
    // and on going to another page.
    let space = Memo::new(move |_| {
        user.get()
            .and_then(Result::ok)
            .flatten()
            .and_then(|user| user.space)
    });
    provide_context(crate::user_info::Space(space));
    Effect::watch(
        move || uploads.landed.get(),
        move |_, _, _| user.refetch(),
        false,
    );
    // Leaving the page would end the uploads: let the browser ask first.
    let listener = window_event_listener(leptos::ev::beforeunload, move |event| {
        if uploads.is_busy() {
            event.prevent_default();
        }
    });
    on_cleanup(move || listener.remove());
    // On phones the side nav is a drawer (D-056); going to a page closes it.
    let nav_open = RwSignal::new(false);
    let location = use_location();
    Effect::watch(
        move || location.pathname.get(),
        move |_, _, _| {
            nav_open.set(false);
            user.refetch();
        },
        false,
    );

    view! {
        <div class="frame" class:nav-open=move || nav_open.get()>
            <header class="top-bar">
                <button
                    type="button"
                    class="nav-toggle"
                    aria-label="Menu"
                    aria-controls="side-nav"
                    aria-expanded=move || nav_open.get().to_string()
                    on:click=move |_| nav_open.update(|open| *open = !*open)
                >
                    <svg class="icon" viewBox="0 0 24 24" aria-hidden="true">
                        <path d="M4 6h16M4 12h16M4 18h16" stroke="currentColor" stroke-width="2" stroke-linecap="round"/>
                    </svg>
                </button>
                <a class="logo" href="/">"Larder"</a>
                <TopSearch/>
                <Transition fallback=|| ()>
                    {move || {
                        user.get()
                            .and_then(Result::ok)
                            .flatten()
                            .map(|user| view! { <UserMenu user/> })
                    }}
                </Transition>
            </header>
            <div class="nav-backdrop" on:click=move |_| nav_open.set(false)></div>
            <nav class="side-nav" id="side-nav" aria-label="Main">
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
    let level = user.space.map_or(SpaceLevel::Fine, |(usage, quota)| {
        SpaceLevel::of(usage, quota)
    });
    let alert = match level {
        SpaceLevel::Fine => None,
        SpaceLevel::Nearly => Some("Your storage is nearly full"),
        SpaceLevel::Full => Some("Your storage is full"),
    };
    view! {
        <details class="user-menu" node_ref=menu>
            <summary class="user-name">
                {shown_name.clone()}
                {alert.map(|text| view! {
                    <span class="space-alert" class:full=level == SpaceLevel::Full title=text aria-label=text>"!"</span>
                })}
            </summary>
            <div class="menu" role="menu">
                <div class="menu-header">
                    <strong>{shown_name}</strong>
                    <span class="muted">{user.username}</span>
                    {user.space.map(|(usage, quota)| {
                        #[expect(clippy::cast_precision_loss, reason = "a bar's width")]
                        let percent = if quota > 0 { (usage as f64 * 100.0 / quota as f64).min(100.0) } else { 100.0 };
                        view! {
                            <span class="muted space-used">
                                {format!("{} of {} used", crate::format::format_size(usage), crate::format::format_size(quota))}
                            </span>
                            <span class="space-meter" class:nearly=level == SpaceLevel::Nearly class:full=level == SpaceLevel::Full>
                                <span style=format!("width: {percent:.1}%")></span>
                            </span>
                            {alert.map(|text| view! { <span class="space-warning">{format!("{text}.")}</span> })}
                        }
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

/// The search box in the top bar (D-058): it opens the search page, and
/// shows the term while there.
#[component]
fn TopSearch() -> impl IntoView {
    let location = use_location();
    let query = use_query_map();
    let shown = move || {
        if location.pathname.get() == "/search" {
            query.read().get("q").unwrap_or_default()
        } else {
            String::new()
        }
    };
    view! {
        <Form method="GET" action="/search" attr:class="top-search" attr:role="search">
            <input type="search" name="q" placeholder="Search files and folders"
                aria-label="Search files and folders" autocomplete="off" required minlength="2"
                prop:value=shown/>
        </Form>
    }
}
