//! The admin area (D-047, D-049): users (accounts, roles, quotas),
//! libraries (transfer, delete) and storage.

use leptos::prelude::*;
use leptos_meta::Title;

use crate::admin_api::AdminCreateUser;
use crate::admin_api::AdminDeleteLibrary;
use crate::admin_api::AdminDeleteUser;
use crate::admin_api::AdminLibraryInfo;
use crate::admin_api::AdminRebuildSearch;
use crate::admin_api::AdminResetPassword;
use crate::admin_api::AdminSetQuota;
use crate::admin_api::AdminSetRole;
use crate::admin_api::AdminSetSearch;
use crate::admin_api::AdminTransferLibrary;
use crate::admin_api::AdminTurnOffTwoFactor;
use crate::admin_api::AdminUserInfo;
use crate::admin_api::SearchAdminInfo;
use crate::admin_api::StorageInfo;
use crate::admin_api::UserChoice;
use crate::admin_api::admin_libraries;
use crate::admin_api::admin_search;
use crate::admin_api::admin_storage;
use crate::admin_api::admin_users;
use crate::auth::error_message;
use crate::format::format_size;
use crate::format::relative_time;
use crate::format::utc_date_time;
use crate::libraries_page::ActionError;
use crate::libraries_page::DialogButtons;
use crate::modal::Modal;

/// An open dialog of the users page.
#[derive(Debug, Clone, PartialEq, Eq)]
enum UserDialog {
    Add,
    Quota(AdminUserInfo),
    Password(AdminUserInfo),
    TwoFactor(AdminUserInfo),
    Delete(AdminUserInfo),
}

/// What a user is called on the page.
fn shown_name(user: &AdminUserInfo) -> String {
    if user.display_name.is_empty() {
        user.username.clone()
    } else {
        format!("{} ({})", user.display_name, user.username)
    }
}

/// Users, with actions for each.
#[component]
pub fn AdminUsersPage() -> impl IntoView {
    let create = ServerAction::<AdminCreateUser>::new();
    let quota = ServerAction::<AdminSetQuota>::new();
    let password = ServerAction::<AdminResetPassword>::new();
    let role = ServerAction::<AdminSetRole>::new();
    let delete = ServerAction::<AdminDeleteUser>::new();
    let two_factor = ServerAction::<AdminTurnOffTwoFactor>::new();
    let users = Resource::new(
        move || {
            (
                create.version().get(),
                quota.version().get(),
                role.version().get(),
                delete.version().get(),
                two_factor.version().get(),
            )
        },
        |_| admin_users(),
    );
    let dialog = RwSignal::new(None::<UserDialog>);
    // A note after a password reset, which changes nothing on the page.
    let notice = RwSignal::new(None::<String>);
    Effect::new(move |_| {
        let done = create.value().with(|value| matches!(value, Some(Ok(()))))
            || quota.value().with(|value| matches!(value, Some(Ok(()))))
            || password.value().with(|value| matches!(value, Some(Ok(()))))
            || two_factor
                .value()
                .with(|value| matches!(value, Some(Ok(()))))
            || delete.value().with(|value| matches!(value, Some(Ok(()))));
        if done {
            if password.value().with(|value| matches!(value, Some(Ok(())))) {
                notice.set(Some(
                    "The password was changed; their sessions ended.".to_owned(),
                ));
            }
            dialog.set(None);
        }
    });
    let open = move |next: UserDialog| {
        create.value().set(None);
        quota.value().set(None);
        password.value().set(None);
        delete.value().set(None);
        two_factor.value().set(None);
        role.value().set(None);
        notice.set(None);
        dialog.set(Some(next));
    };
    view! {
        <Title text="Users · Admin · Larder"/>
        <div class="pane-title">
            <h1>"Users"</h1>
            <div class="toolbar">
                <button type="button" class="button" on:click=move |_| open(UserDialog::Add)>"+ Add User"</button>
            </div>
        </div>
        {move || notice.get().map(|text| view! { <p class="notice">{text}</p> })}
        <ActionError value=role.value()/>
        <Transition fallback=|| view! { <p class="empty">"Loading…"</p> }>
            {move || users.get().map(|result| match result {
                Err(error) => view! { <p class="form-error">{error_message(&error)}</p> }.into_any(),
                Ok(list) => {
                    let rows = list
                        .users
                        .into_iter()
                        .map(|user| view! { <UserRow user now=list.now me=list.me role open/> })
                        .collect_view();
                    view! {
                        <table class="item-table admin-users">
                            <thead>
                                <tr>
                                    <th>"User"</th>
                                    <th>"Role"</th>
                                    <th>"Space used"</th>
                                    <th class="time-cell">"Created"</th>
                                    <th class="actions-cell"></th>
                                </tr>
                            </thead>
                            <tbody>{rows}</tbody>
                        </table>
                    }
                    .into_any()
                }
            })}
        </Transition>
        {move || dialog.get().map(|current| {
            let close = Callback::new(move |()| dialog.set(None));
            match current {
                UserDialog::Add => view! { <AddUserDialog action=create on_close=close/> }.into_any(),
                UserDialog::Quota(user) => view! { <QuotaDialog user action=quota on_close=close/> }.into_any(),
                UserDialog::Password(user) => view! { <PasswordDialog user action=password on_close=close/> }.into_any(),
                UserDialog::TwoFactor(user) => {
                    view! { <TwoFactorDialog user action=two_factor on_close=close/> }.into_any()
                }
                UserDialog::Delete(user) => {
                    let others: Vec<AdminUserInfo> = users
                        .get_untracked()
                        .and_then(Result::ok)
                        .map(|list| list.users.into_iter().filter(|other| other.id != user.id).collect())
                        .unwrap_or_default();
                    view! { <DeleteUserDialog user others action=delete on_close=close/> }.into_any()
                }
            }
        })}
    }
}

#[component]
fn UserRow(
    user: AdminUserInfo,
    now: i64,
    me: i64,
    role: ServerAction<AdminSetRole>,
    open: impl Fn(UserDialog) + Copy + Send + Sync + 'static,
) -> impl IntoView {
    let used = match user.quota {
        Some(quota) => format!("{} of {}", format_size(user.usage), format_size(quota)),
        None => format_size(user.usage),
    };
    let target = StoredValue::new(user.clone());
    let menu = NodeRef::<leptos::html::Details>::new();
    let close_menu = move || {
        if let Some(menu) = menu.get() {
            menu.set_open(false);
        }
    };
    let (role_label, make) = if user.is_admin {
        ("Make member", false)
    } else {
        ("Make admin", true)
    };
    view! {
        <tr>
            <td><span class="item-name">{shown_name(&user)}</span></td>
            <td>
                {if user.is_admin { "Admin" } else { "Member" }}
                {user.two_factor.then(|| view! { <span class="badge two-factor-badge" title="Two-factor sign-in is on">"2FA"</span> })}
            </td>
            <td class="muted">{used}</td>
            <td class="time-cell" title=utc_date_time(user.created_at)>{relative_time(now, user.created_at)}</td>
            <td class="actions-cell">
                <details class="row-menu" node_ref=menu>
                    <summary class="row-action" title="More">"More"</summary>
                    <div class="menu" role="menu">
                        <button type="button" class="menu-item" role="menuitem" on:click=move |_| {
                            close_menu();
                            open(UserDialog::Quota(target.get_value()));
                        }>"Set quota"</button>
                        <button type="button" class="menu-item" role="menuitem" on:click=move |_| {
                            close_menu();
                            open(UserDialog::Password(target.get_value()));
                        }>"Reset password"</button>
                        {user.two_factor.then(|| view! {
                            <button type="button" class="menu-item" role="menuitem" on:click=move |_| {
                                close_menu();
                                open(UserDialog::TwoFactor(target.get_value()));
                            }>"Turn off two-factor"</button>
                        })}
                        <button type="button" class="menu-item" role="menuitem" on:click=move |_| {
                            close_menu();
                            role.dispatch(AdminSetRole { user_id: target.get_value().id, admin: make });
                        }>{role_label}</button>
                        {(user.id != me).then(|| view! {
                            <button type="button" class="menu-item" role="menuitem" on:click=move |_| {
                                close_menu();
                                open(UserDialog::Delete(target.get_value()));
                            }>"Delete"</button>
                        })}
                    </div>
                </details>
            </td>
        </tr>
    }
}

#[component]
fn AddUserDialog(action: ServerAction<AdminCreateUser>, on_close: Callback<()>) -> impl IntoView {
    view! {
        <Modal title="Add User".to_owned() on_close>
            <ActionForm action>
                <label class="field">
                    <span>"Username"</span>
                    <input type="text" name="username" required autocomplete="off"/>
                </label>
                <label class="field">
                    <span>"Name (optional)"</span>
                    <input type="text" name="display_name" autocomplete="off"/>
                </label>
                <label class="field">
                    <span>"Password"</span>
                    <input type="password" name="password" required autocomplete="new-password"/>
                </label>
                <label class="check">
                    <input type="checkbox" name="admin"/>
                    " Administrator"
                </label>
                <ActionError value=action.value()/>
                <DialogButtons submit="Add" on_cancel=on_close pending=action.pending()/>
            </ActionForm>
        </Modal>
    }
}

#[component]
fn QuotaDialog(
    user: AdminUserInfo,
    action: ServerAction<AdminSetQuota>,
    on_close: Callback<()>,
) -> impl IntoView {
    let current = user.quota.map(format_size).unwrap_or_default();
    view! {
        <Modal title=format!("Quota of {}", shown_name(&user)) on_close>
            <ActionForm action>
                <input type="hidden" name="user_id" value=user.id.to_string()/>
                <label class="field">
                    <span>"Quota"</span>
                    <input type="text" name="quota" value=current placeholder="No quota" autocomplete="off"/>
                </label>
                <p class="muted">
                    "Files in their libraries may take this much; trash and old versions don't count. "
                    "For example 10 GiB or 500 MiB; leave it empty for no quota."
                </p>
                <ActionError value=action.value()/>
                <DialogButtons submit="Save" on_cancel=on_close pending=action.pending()/>
            </ActionForm>
        </Modal>
    }
}

#[component]
fn PasswordDialog(
    user: AdminUserInfo,
    action: ServerAction<AdminResetPassword>,
    on_close: Callback<()>,
) -> impl IntoView {
    view! {
        <Modal title=format!("Reset Password of {}", shown_name(&user)) on_close>
            <ActionForm action>
                <input type="hidden" name="user_id" value=user.id.to_string()/>
                <label class="field">
                    <span>"New password"</span>
                    <input type="password" name="password" required autocomplete="new-password"/>
                </label>
                <p class="muted">"They are logged out everywhere."</p>
                <ActionError value=action.value()/>
                <DialogButtons submit="Reset" on_cancel=on_close pending=action.pending()/>
            </ActionForm>
        </Modal>
    }
}

#[component]
fn TwoFactorDialog(
    user: AdminUserInfo,
    action: ServerAction<AdminTurnOffTwoFactor>,
    on_close: Callback<()>,
) -> impl IntoView {
    view! {
        <Modal title="Turn Off Two-Factor Sign-In".to_owned() on_close>
            <ActionForm action>
                <input type="hidden" name="user_id" value=user.id.to_string()/>
                <p>
                    <strong>{shown_name(&user)}</strong>
                    " will sign in with their password alone until they turn two-factor sign-in on again. "
                    "Do this only for someone who has lost both their app and their recovery codes."
                </p>
                <ActionError value=action.value()/>
                <DialogButtons submit="Turn off" on_cancel=on_close pending=action.pending()/>
            </ActionForm>
        </Modal>
    }
}

#[component]
fn DeleteUserDialog(
    user: AdminUserInfo,
    others: Vec<AdminUserInfo>,
    action: ServerAction<AdminDeleteUser>,
    on_close: Callback<()>,
) -> impl IntoView {
    let give = RwSignal::new(true);
    let give_groups = RwSignal::new(true);
    let groups = user.groups_owned;
    let group_heirs = if groups > 0 {
        others.clone()
    } else {
        Vec::new()
    };
    view! {
        <Modal title=format!("Delete {}", shown_name(&user)) on_close>
            <ActionForm action>
                <input type="hidden" name="user_id" value=user.id.to_string()/>
                <p>"Their links and shares end. What happens to the libraries they own?"</p>
                <label class="check">
                    <input type="radio" name="what" checked on:change=move |_| give.set(true)/>
                    " Give them to "
                    <select name="heir" disabled=move || !give.get()>
                        {others
                            .into_iter()
                            .map(|other| view! { <option value=other.id.to_string()>{shown_name(&other)}</option> })
                            .collect_view()}
                    </select>
                </label>
                <label class="check">
                    <input type="radio" name="what" on:change=move |_| give.set(false)/>
                    " Delete them too; this can't be undone"
                </label>
                // A disabled select sends nothing: an empty heir deletes.
                {move || (!give.get()).then(|| view! { <input type="hidden" name="heir" value=""/> })}
                // Groups need an owner (D-068); with none, nothing is sent.
                {if groups > 0 {
                    view! {
                        <div class="group-heir">
                            <p>{format!(
                                "They own {groups} {}. What happens to {}?",
                                if groups == 1 { "group" } else { "groups" },
                                if groups == 1 { "it" } else { "them" },
                            )}</p>
                            <label class="check">
                                <input type="radio" name="groups" checked on:change=move |_| give_groups.set(true)/>
                                " Make "
                                <select name="group_heir" disabled=move || !give_groups.get()>
                                    {group_heirs
                                        .into_iter()
                                        .map(|other| view! { <option value=other.id.to_string()>{shown_name(&other)}</option> })
                                        .collect_view()}
                                </select>
                                " the owner"
                            </label>
                            <label class="check">
                                <input type="radio" name="groups" on:change=move |_| give_groups.set(false)/>
                                " Delete them; their members lose the libraries shared with them"
                            </label>
                        </div>
                    }
                    .into_any()
                } else {
                    ().into_any()
                }}
                {move || (groups == 0 || !give_groups.get())
                    .then(|| view! { <input type="hidden" name="group_heir" value=""/> })}
                <ActionError value=action.value()/>
                <DialogButtons submit="Delete" danger=true on_cancel=on_close pending=action.pending()/>
            </ActionForm>
        </Modal>
    }
}

/// An open dialog of the libraries page.
#[derive(Debug, Clone, PartialEq, Eq)]
enum LibraryDialog {
    Transfer(AdminLibraryInfo),
    Delete(AdminLibraryInfo),
}

/// Every library, with Transfer and Delete.
#[component]
pub fn AdminLibrariesPage() -> impl IntoView {
    let transfer = ServerAction::<AdminTransferLibrary>::new();
    let delete = ServerAction::<AdminDeleteLibrary>::new();
    let libraries = Resource::new(
        move || (transfer.version().get(), delete.version().get()),
        |_| admin_libraries(),
    );
    let dialog = RwSignal::new(None::<LibraryDialog>);
    Effect::new(move |_| {
        if transfer.value().with(|value| matches!(value, Some(Ok(()))))
            || delete.value().with(|value| matches!(value, Some(Ok(()))))
        {
            dialog.set(None);
        }
    });
    let open = move |next: LibraryDialog| {
        transfer.value().set(None);
        delete.value().set(None);
        dialog.set(Some(next));
    };
    view! {
        <Title text="Libraries · Admin · Larder"/>
        <div class="pane-title">
            <h1>"All Libraries"</h1>
        </div>
        <Transition fallback=|| view! { <p class="empty">"Loading…"</p> }>
            {move || libraries.get().map(|result| match result {
                Err(error) => view! { <p class="form-error">{error_message(&error)}</p> }.into_any(),
                Ok(list) if list.libraries.is_empty() => {
                    view! { <p class="empty">"There are no libraries yet."</p> }.into_any()
                }
                Ok(list) => {
                    let now = list.now;
                    let rows = list
                        .libraries
                        .into_iter()
                        .map(|library| view! { <LibraryRow library now open/> })
                        .collect_view();
                    view! {
                        <table class="item-table admin-libraries">
                            <thead>
                                <tr>
                                    <th>"Name"</th>
                                    <th>"Owner"</th>
                                    <th>"Files"</th>
                                    <th>"Size"</th>
                                    <th class="time-cell">"Updated"</th>
                                    <th class="actions-cell"></th>
                                </tr>
                            </thead>
                            <tbody>{rows}</tbody>
                        </table>
                    }
                    .into_any()
                }
            })}
        </Transition>
        {move || dialog.get().map(|current| {
            let close = Callback::new(move |()| dialog.set(None));
            match current {
                LibraryDialog::Transfer(library) => {
                    let users: Vec<UserChoice> = libraries
                        .get_untracked()
                        .and_then(Result::ok)
                        .map(|list| list.users.into_iter().filter(|user| user.id != library.owner_id).collect())
                        .unwrap_or_default();
                    view! { <TransferLibraryDialog library users action=transfer on_close=close/> }.into_any()
                }
                LibraryDialog::Delete(library) => {
                    view! { <DeleteLibraryDialog library action=delete on_close=close/> }.into_any()
                }
            }
        })}
    }
}

#[component]
fn LibraryRow(
    library: AdminLibraryInfo,
    now: i64,
    open: impl Fn(LibraryDialog) + Copy + Send + Sync + 'static,
) -> impl IntoView {
    let target = StoredValue::new(library.clone());
    let menu = NodeRef::<leptos::html::Details>::new();
    let close_menu = move || {
        if let Some(menu) = menu.get() {
            menu.set_open(false);
        }
    };
    view! {
        <tr>
            <td>
                <span class="item-name">{library.name.clone()}</span>
                {library.encrypted.then(|| view! { <span class="tag">"Encrypted"</span> })}
            </td>
            <td>{library.owner.clone()}</td>
            <td class="muted">{library.files}</td>
            <td class="muted">{format_size(library.size)}</td>
            <td class="time-cell" title=utc_date_time(library.updated_at)>{relative_time(now, library.updated_at)}</td>
            <td class="actions-cell">
                <details class="row-menu" node_ref=menu>
                    <summary class="row-action" title="More">"More"</summary>
                    <div class="menu" role="menu">
                        <button type="button" class="menu-item" role="menuitem" on:click=move |_| {
                            close_menu();
                            open(LibraryDialog::Transfer(target.get_value()));
                        }>"Transfer"</button>
                        <button type="button" class="menu-item" role="menuitem" on:click=move |_| {
                            close_menu();
                            open(LibraryDialog::Delete(target.get_value()));
                        }>"Delete"</button>
                    </div>
                </details>
            </td>
        </tr>
    }
}

#[component]
fn TransferLibraryDialog(
    library: AdminLibraryInfo,
    users: Vec<UserChoice>,
    action: ServerAction<AdminTransferLibrary>,
    on_close: Callback<()>,
) -> impl IntoView {
    view! {
        <Modal title=format!("Transfer {}", library.name) on_close>
            <ActionForm action>
                <input type="hidden" name="library_id" value=library.id.clone()/>
                <label class="field">
                    <span>"New owner"</span>
                    <select name="to">
                        {users
                            .into_iter()
                            .map(|user| view! { <option value=user.id.to_string()>{user.name}</option> })
                            .collect_view()}
                    </select>
                </label>
                <p class="muted">
                    "Now owned by " {library.owner.clone()} ". They lose the library and the links they made to it; "
                    "if the new owner has a library of this name, it gets \"(from …)\" added."
                </p>
                <ActionError value=action.value()/>
                <DialogButtons submit="Transfer" on_cancel=on_close pending=action.pending()/>
            </ActionForm>
        </Modal>
    }
}

#[component]
fn DeleteLibraryDialog(
    library: AdminLibraryInfo,
    action: ServerAction<AdminDeleteLibrary>,
    on_close: Callback<()>,
) -> impl IntoView {
    view! {
        <Modal title=format!("Delete {}", library.name) on_close>
            <ActionForm action>
                <input type="hidden" name="library_id" value=library.id.clone()/>
                <p>
                    "The library of " {library.owner.clone()} " goes, with "
                    {format!("{} files ({})", library.files, format_size(library.size))}
                    ", its history, shares and links. It is removed for good after 30 days."
                </p>
                <ActionError value=action.value()/>
                <DialogButtons submit="Delete" danger=true on_cancel=on_close pending=action.pending()/>
            </ActionForm>
        </Modal>
    }
}

/// Counts and bytes of what the store holds.
#[component]
pub fn AdminStoragePage() -> impl IntoView {
    let stats = Resource::new(|| (), |()| admin_storage());
    view! {
        <Title text="Storage · Admin · Larder"/>
        <div class="pane-title">
            <h1>"Storage"</h1>
        </div>
        <Transition fallback=|| view! { <p class="empty">"Loading…"</p> }>
            {move || stats.get().map(|result| match result {
                Err(error) => view! { <p class="form-error">{error_message(&error)}</p> }.into_any(),
                Ok(stats) => view! { <StorageFigures stats/> }.into_any(),
            })}
        </Transition>
        <ContentSearch/>
    }
}

/// The content search index (D-093): what it holds, its settings, a
/// rebuild, and the files whose words couldn't be read.
#[component]
fn ContentSearch() -> impl IntoView {
    let save = ServerAction::<AdminSetSearch>::new();
    let rebuild = ServerAction::<AdminRebuildSearch>::new();
    let search = Resource::new(
        move || (save.version().get(), rebuild.version().get()),
        |_| admin_search(),
    );
    view! {
        <section class="search-admin" aria-labelledby="search-admin-title">
            <h2 id="search-admin-title" class="section-title">"Content search"</h2>
            <Transition fallback=|| view! { <p class="empty">"Loading…"</p> }>
                {move || search.get().map(|result| match result {
                    Err(error) => view! { <p class="form-error">{error_message(&error)}</p> }.into_any(),
                    Ok(info) => view! { <SearchSettingsForm info save rebuild/> }.into_any(),
                })}
            </Transition>
        </section>
    }
}

/// How a search language is named: PostgreSQL's `simple` reads words of
/// any language without stemming.
fn language_label(language: &str) -> String {
    if language == "simple" {
        return "Any language (words as written)".to_owned();
    }
    let mut chars = language.chars();
    chars
        .next()
        .map(|first| first.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

#[component]
fn SearchSettingsForm(
    info: SearchAdminInfo,
    save: ServerAction<AdminSetSearch>,
    rebuild: ServerAction<AdminRebuildSearch>,
) -> impl IntoView {
    let count = |number: i64, one: &str, many: &str| {
        format!("{number} {}", if number == 1 { one } else { many })
    };
    let figures = [
        (
            "Index",
            format_size(info.bytes),
            count(info.texts, "content indexed", "contents indexed"),
        ),
        (
            "Waiting",
            info.queued.to_string(),
            if info.enabled {
                "Files to read, newest first".to_owned()
            } else {
                "Files to read once search is on".to_owned()
            },
        ),
        (
            "Not indexed",
            info.failed.to_string(),
            "Files whose words couldn't be read".to_owned(),
        ),
    ];
    let current = info.language.clone();
    let mut languages = info.languages;
    // A language set outside Larder stays chosen, rather than the first.
    if !languages.contains(&current) {
        languages.insert(0, current.clone());
    }
    let now = info.now;
    let failures = info.failures;
    view! {
        <dl class="storage-figures">
            {figures
                .into_iter()
                .map(|(label, value, detail)| view! {
                    <div class="storage-figure">
                        <dt>{label}</dt>
                        <dd class="storage-value">{value}</dd>
                        <dd class="muted">{detail}</dd>
                    </div>
                })
                .collect_view()}
        </dl>
        <ActionForm action=save attr:class="search-settings">
            <label class="check">
                <input type="checkbox" name="enabled" value="on" checked=info.enabled/>
                " Search the words inside files"
            </label>
            <label>
                "Language "
                <select name="language">
                    {languages
                        .into_iter()
                        .map(|language| {
                            let selected = language == current;
                            let label = language_label(&language);
                            view! { <option value=language selected=selected>{label}</option> }
                        })
                        .collect_view()}
                </select>
            </label>
            <p class="muted">
                "In a language other than “Any language”, words are found in their other forms (“plans” finds “plan”). A new language reads every file again: until then, fewer files are found by their contents."
            </p>
            <button type="submit" class="button">"Save"</button>
            <ActionError value=save.value()/>
        </ActionForm>
        <ActionForm action=rebuild attr:class="search-rebuild">
            <p class="muted">
                "Rebuilding reads every file's words again, failed ones too. Search keeps finding what it found meanwhile."
            </p>
            <button type="submit" class="button">"Rebuild index"</button>
            <ActionError value=rebuild.value()/>
            {move || rebuild.value().with(|value| matches!(value, Some(Ok(())))).then(|| view! {
                <p class="notice">"Every file is queued to be read again."</p>
            })}
        </ActionForm>
        {(!failures.is_empty()).then(|| view! {
            <h3 class="section-title">"Files not indexed"</h3>
            <p class="muted">"Administrators see where and why, not which files: file names stay their owners'."</p>
            <table class="item-table search-failures">
                <thead>
                    <tr>
                        <th>"Library"</th>
                        <th>"Why"</th>
                        <th class="time-cell">"When"</th>
                    </tr>
                </thead>
                <tbody>
                    {failures
                        .into_iter()
                        .map(|failure| view! {
                            <tr>
                                <td>{failure.library}</td>
                                <td class="muted">{failure.reason}</td>
                                <td class="time-cell" title=utc_date_time(failure.failed_at)>
                                    {relative_time(now, failure.failed_at)}
                                </td>
                            </tr>
                        })
                        .collect_view()}
                </tbody>
            </table>
        })}
    }
}

#[component]
fn StorageFigures(stats: StorageInfo) -> impl IntoView {
    let count = |number: i64, one: &str, many: &str| {
        format!("{number} {}", if number == 1 { one } else { many })
    };
    // Unused chunks wait for maintenance, so the chunks can briefly hold
    // more than the versions use.
    let deduplicated = (stats.version_bytes - stats.chunk_bytes).max(0);
    let compressed = (stats.chunk_bytes - stats.stored_bytes).max(0);
    let figures = [
        (
            "On disk",
            format_size(stats.stored_bytes),
            count(stats.chunks, "chunk file", "chunk files"),
        ),
        (
            "Current files",
            format_size(stats.file_bytes),
            format!(
                "{} in {} of {}",
                count(stats.files, "file", "files"),
                count(stats.libraries, "library", "libraries"),
                count(stats.users, "user", "users"),
            ),
        ),
        (
            "All versions kept",
            format_size(stats.version_bytes),
            format!(
                "{}, history and trash included",
                count(stats.versions, "version", "versions")
            ),
        ),
        (
            "Saved by deduplication",
            format_size(deduplicated),
            "Equal pieces of files stored once".to_owned(),
        ),
        (
            "Saved by compression",
            format_size(compressed),
            "Chunks compressed on disk".to_owned(),
        ),
    ];
    view! {
        <dl class="storage-figures">
            {figures
                .into_iter()
                .map(|(label, value, detail)| view! {
                    <div class="storage-figure">
                        <dt>{label}</dt>
                        <dd class="storage-value">{value}</dd>
                        <dd class="muted">{detail}</dd>
                    </div>
                })
                .collect_view()}
        </dl>
    }
}
