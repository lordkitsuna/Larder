//! The frame around every signed-in page: top bar, side navigation, main pane.

use leptos::prelude::*;
use leptos_router::components::Outlet;

use crate::auth::LogOut;
use crate::auth::current_user;
use crate::user_info::UserInfo;

/// Top bar with the user menu, side navigation, and the routed page.
#[component]
pub fn Frame() -> impl IntoView {
    let user = Resource::new(|| (), |()| current_user());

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
                <a class="side-nav-item active" href="/">"My Libraries"</a>
            </nav>
            <main class="main-pane">
                <Outlet/>
            </main>
        </div>
    }
}

/// The signed-in user's name and a log-out button.
#[component]
fn UserMenu(user: UserInfo) -> impl IntoView {
    let log_out = ServerAction::<LogOut>::new();
    view! {
        <div class="user-menu">
            <span class="user-name">{user.shown_name().to_owned()}</span>
            <ActionForm action=log_out>
                <button type="submit" class="button subtle">"Log out"</button>
            </ActionForm>
        </div>
    }
}
