//! The root component: page metadata, the app frame and the router.

use leptos::prelude::*;
use leptos_meta::Stylesheet;
use leptos_meta::Title;
use leptos_meta::provide_meta_context;
use leptos_router::components::Route;
use leptos_router::components::Router;
use leptos_router::components::Routes;
use leptos_router::path;

use crate::home_page::HomePage;

/// The whole application: top bar, side navigation and the routed main pane.
#[component]
pub fn App() -> impl IntoView {
    provide_meta_context();

    view! {
        <Stylesheet id="larder" href="/pkg/larder.css"/>
        <Title text="Larder"/>
        <Router>
            <div class="frame">
                <header class="top-bar">
                    <a class="logo" href="/">"Larder"</a>
                </header>
                <nav class="side-nav" aria-label="Main">
                    <h2 class="side-nav-heading">"Files"</h2>
                    <a class="side-nav-item active" href="/">"My Libraries"</a>
                </nav>
                <main class="main-pane">
                    <Routes fallback=|| view! { <p class="empty">"Page not found."</p> }>
                        <Route path=path!("/") view=HomePage/>
                    </Routes>
                </main>
            </div>
        </Router>
    }
}
