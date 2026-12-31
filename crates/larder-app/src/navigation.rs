//! Moving to another page of the app without loading it again (D-101):
//! code outside components (the editors' browser sides) goes through the
//! router, as links and server-function redirects do.

use std::cell::RefCell;
use std::rc::Rc;

use leptos::prelude::*;
#[cfg(feature = "hydrate")]
use leptos_router::NavigateOptions;

/// The router's navigate: goes to the address it is given.
type Navigate = Rc<dyn Fn(&str)>;

thread_local! {
    /// The router's navigate, kept by [`KeepNavigator`] in the browser.
    static NAVIGATE: RefCell<Option<Navigate>> = const { RefCell::new(None) };
}

/// Keeps the router's navigate for [`go`]. Placed inside the `Router`.
#[component]
pub fn KeepNavigator() -> impl IntoView {
    // Only the browser keeps it: a server thread serves many requests.
    #[cfg(feature = "hydrate")]
    {
        let navigate = leptos_router::hooks::use_navigate();
        NAVIGATE.with(|kept| {
            *kept.borrow_mut() = Some(Rc::new(move |href: &str| {
                navigate(href, NavigateOptions::default());
            }));
        });
    }
}

/// Goes to `href`, a page of the app, without loading the page again;
/// as a plain page load if there is no router.
pub fn go(href: &str) {
    let navigate = NAVIGATE.with(|kept| kept.borrow().clone());
    match navigate {
        Some(navigate) => navigate(href),
        // If the browser refuses, the page stays as it is.
        None => {
            let _ = window().location().assign(href);
        }
    }
}
