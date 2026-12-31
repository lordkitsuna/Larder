//! The root component: page metadata and the routes.

use leptos::prelude::*;
use leptos_meta::Stylesheet;
use leptos_meta::Title;
use leptos_meta::provide_meta_context;
use leptos_router::components::ParentRoute;
use leptos_router::components::Route;
use leptos_router::components::Router;
use leptos_router::components::Routes;
use leptos_router::path;

use crate::changes_page::ChangesPage;
use crate::file_page::FilePage;
use crate::frame::Frame;
use crate::groups_page::GroupPage;
use crate::groups_page::GroupsPage;
use crate::history_page::HistoryPage;
use crate::libraries_page::LibrariesPage;
use crate::library_page::LibraryPage;
use crate::link_page::LinkPage;
use crate::login_page::LoginPage;
use crate::settings_page::SettingsPage;
use crate::share_admin_page::ShareAdminPage;
use crate::shared_page::SharedPage;
use crate::shared_page::SharedWithAllPage;
use crate::snapshots_page::SnapshotPage;
use crate::trash_page::TrashPage;

/// The whole application. Signed-out visitors only ever see the login page:
/// the server redirects everything else there.
#[component]
pub fn App() -> impl IntoView {
    provide_meta_context();

    view! {
        <Stylesheet id="larder" href="/pkg/larder.css"/>
        <Title text="Larder"/>
        <Router>
            <crate::navigation::KeepNavigator/>
            <Routes fallback=NotFoundPage>
                <Route path=path!("/login") view=LoginPage/>
                <Route path=path!("/d/:token") view=LinkPage/>
                <Route path=path!("/u/:token") view=LinkPage/>
                <ParentRoute path=path!("") view=Frame>
                    <Route path=path!("") view=LibrariesPage/>
                    <Route path=path!("library/:id") view=LibraryPage/>
                    <Route path=path!("library/:id/trash") view=TrashPage/>
                    <Route path=path!("library/:id/history") view=HistoryPage/>
                    <Route path=path!("library/:id/file") view=FilePage/>
                    <Route path=path!("library/:id/changes") view=ChangesPage/>
                    <Route path=path!("library/:id/snapshot") view=SnapshotPage/>
                    <Route path=path!("shared") view=SharedPage/>
                    <Route path=path!("shared-with-all") view=SharedWithAllPage/>
                    <Route path=path!("share-admin") view=ShareAdminPage/>
                    <Route path=path!("groups") view=GroupsPage/>
                    <Route path=path!("groups/:id") view=GroupPage/>
                    <Route path=path!("settings") view=SettingsPage/>
                    <Route path=path!("favorites") view=crate::favorites::FavoritesPage/>
                    <Route path=path!("search") view=crate::search::SearchPage/>
                    <Route path=path!("admin/users") view=crate::admin_page::AdminUsersPage/>
                    <Route path=path!("admin/libraries") view=crate::admin_page::AdminLibrariesPage/>
                    <Route path=path!("admin/storage") view=crate::admin_page::AdminStoragePage/>
                </ParentRoute>
            </Routes>
        </Router>
    }
}

/// What an address no page has shows (D-057). The server answers such
/// addresses with status 404 too.
#[component]
fn NotFoundPage() -> impl IntoView {
    view! {
        <Title text="Page not found · Larder"/>
        <main class="login-page">
            <div class="login-card not-found">
                <a class="logo" href="/">"Larder"</a>
                <h1>"Page not found"</h1>
                <p class="muted">"The address may be mistyped, or what it showed has moved or been deleted."</p>
                <a class="button wide" href="/">"Go to My Libraries"</a>
            </div>
        </main>
    }
}
