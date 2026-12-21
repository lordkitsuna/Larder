//! The admin area's users page (D-047): accounts, roles, quotas.

use leptos::prelude::*;
use leptos_meta::Title;

use crate::admin_api::AdminCreateUser;
use crate::admin_api::AdminDeleteUser;
use crate::admin_api::AdminResetPassword;
use crate::admin_api::AdminSetQuota;
use crate::admin_api::AdminSetRole;
use crate::admin_api::AdminUserInfo;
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
    let users = Resource::new(
        move || {
            (
                create.version().get(),
                quota.version().get(),
                role.version().get(),
                delete.version().get(),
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
            <td>{if user.is_admin { "Admin" } else { "Member" }}</td>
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
fn DeleteUserDialog(
    user: AdminUserInfo,
    others: Vec<AdminUserInfo>,
    action: ServerAction<AdminDeleteUser>,
    on_close: Callback<()>,
) -> impl IntoView {
    let give = RwSignal::new(true);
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
                <ActionError value=action.value()/>
                <DialogButtons submit="Delete" on_cancel=on_close pending=action.pending()/>
            </ActionForm>
        </Modal>
    }
}
