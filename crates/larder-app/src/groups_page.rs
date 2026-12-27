//! "Groups": the user's groups, and a group's page with its libraries and
//! members (D-032).

use leptos::prelude::*;
use leptos_meta::Title;
use leptos_router::hooks::use_navigate;
use leptos_router::hooks::use_params_map;

use crate::auth::error_message;
use crate::format::folder_href;
use crate::groups_api::AddGroupMember;
use crate::groups_api::CreateGroup;
use crate::groups_api::DeleteGroup;
use crate::groups_api::GroupShown;
use crate::groups_api::LeaveGroup;
use crate::groups_api::RemoveGroupMember;
use crate::groups_api::RenameGroup;
use crate::groups_api::SetGroupAdmin;
use crate::groups_api::group_details;
use crate::groups_api::may_add_members;
use crate::groups_api::may_remove;
use crate::groups_api::my_groups;
use crate::groups_api::role_label;
use crate::icons::FolderIcon;
use crate::icons::GroupIcon;
use crate::icons::LibraryIcon;
use crate::libraries_page::ActionError;
use crate::libraries_page::DialogButtons;
use crate::modal::Modal;
use crate::share_dialog::UserSuggestions;
use crate::share_dialog::permission_label;

/// The list of the user's groups.
#[component]
pub fn GroupsPage() -> impl IntoView {
    let create = ServerAction::<CreateGroup>::new();
    let groups = Resource::new(move || create.version().get(), |_| my_groups());
    let creating = RwSignal::new(false);
    Effect::new(move |_| {
        if create.value().with(|value| matches!(value, Some(Ok(_)))) {
            creating.set(false);
        }
    });
    view! {
        <Title text="Groups · Larder"/>
        <div class="pane-title">
            <h1>"Groups"</h1>
            <div class="toolbar">
                <button type="button" class="button" on:click=move |_| {
                    create.value().set(None);
                    creating.set(true);
                }>"+ New Group"</button>
            </div>
        </div>
        <Transition fallback=|| view! { <p class="empty">"Loading…"</p> }>
            {move || groups.get().map(|result| match result {
                Err(error) => view! { <p class="form-error">{error_message(&error)}</p> }.into_any(),
                Ok(list) if list.is_empty() => view! {
                    <div class="empty-state">
                        <GroupIcon/>
                        <p>"You are not in any group yet."</p>
                        <p class="muted">"Libraries can be shared with everyone in a group at once."</p>
                    </div>
                }
                .into_any(),
                Ok(list) => view! {
                    <table class="item-table">
                        <thead>
                            <tr>
                                <th class="icon-cell"></th>
                                <th>"Name"</th>
                                <th>"Your role"</th>
                                <th class="size-cell">"Members"</th>
                            </tr>
                        </thead>
                        <tbody>
                            {list.into_iter().map(|group| view! {
                                <tr>
                                    <td class="icon-cell"><GroupIcon/></td>
                                    <td><a class="item-name" href=format!("/groups/{}", group.id)>{group.name}</a></td>
                                    <td class="muted">{role_label(&group.role)}</td>
                                    <td class="size-cell">{group.members}</td>
                                </tr>
                            }).collect_view()}
                        </tbody>
                    </table>
                }
                .into_any(),
            })}
        </Transition>
        {move || creating.get().then(|| {
            let close = Callback::new(move |()| creating.set(false));
            view! {
                <Modal title="New Group".to_owned() on_close=close>
                    <ActionForm action=create>
                        <label class="field">
                            <span>"Name"</span>
                            <input type="text" name="name" required autofocus maxlength="80"/>
                        </label>
                        <ActionError value=Signal::derive(move || create.value().get().map(|result| result.map(|_| ())))/>
                        <DialogButtons submit="Create" on_cancel=close pending=create.pending()/>
                    </ActionForm>
                </Modal>
            }
        })}
    }
}

/// Which dialog of the group page is open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GroupDialog {
    Rename,
    Delete,
    Leave,
}

/// One group: its libraries and members.
#[component]
pub fn GroupPage() -> impl IntoView {
    let params = use_params_map();
    let id = move || {
        params
            .read()
            .get("id")
            .and_then(|id| id.parse::<i64>().ok())
            .unwrap_or_default()
    };
    let add = ServerAction::<AddGroupMember>::new();
    let remove = ServerAction::<RemoveGroupMember>::new();
    let set_admin = ServerAction::<SetGroupAdmin>::new();
    let rename = ServerAction::<RenameGroup>::new();
    let delete = ServerAction::<DeleteGroup>::new();
    let leave = ServerAction::<LeaveGroup>::new();
    let details = Resource::new(
        move || {
            (
                id(),
                add.version().get(),
                remove.version().get(),
                set_admin.version().get(),
                rename.version().get(),
            )
        },
        |(id, ..)| group_details(id),
    );
    let dialog = RwSignal::new(None::<GroupDialog>);
    let navigate = use_navigate();
    Effect::new(move |_| {
        if rename.value().with(|value| matches!(value, Some(Ok(())))) {
            dialog.set(None);
        }
        let gone = delete.value().with(|value| matches!(value, Some(Ok(()))))
            || leave.value().with(|value| matches!(value, Some(Ok(()))));
        if gone {
            navigate("/groups", Default::default());
        }
    });
    let open = move |next: GroupDialog| {
        rename.value().set(None);
        delete.value().set(None);
        leave.value().set(None);
        dialog.set(Some(next));
    };
    view! {
        <Transition fallback=|| view! { <p class="empty">"Loading…"</p> }>
            {move || details.get().map(|result| match result {
                Err(error) => view! {
                    <Title text="Group · Larder"/>
                    <div class="pane-title"><h1>"Group"</h1></div>
                    <p class="form-error">{error_message(&error)}</p>
                }
                .into_any(),
                Ok(shown) => view! { <GroupView shown add remove set_admin open/> }.into_any(),
            })}
        </Transition>
        {move || dialog.get().map(|current| {
            let close = Callback::new(move |()| dialog.set(None));
            let group_id = id().to_string();
            let name = details
                .get_untracked()
                .and_then(Result::ok)
                .map(|shown| shown.group.name)
                .unwrap_or_default();
            match current {
                GroupDialog::Rename => view! {
                    <Modal title="Rename Group".to_owned() on_close=close>
                        <ActionForm action=rename>
                            <input type="hidden" name="id" value=group_id/>
                            <label class="field">
                                <span>"New name"</span>
                                <input type="text" name="name" required autofocus maxlength="80" value=name/>
                            </label>
                            <ActionError value=rename.value()/>
                            <DialogButtons submit="Rename" on_cancel=close pending=rename.pending()/>
                        </ActionForm>
                    </Modal>
                }
                .into_any(),
                GroupDialog::Delete => view! {
                    <Modal title="Delete Group".to_owned() on_close=close>
                        <ActionForm action=delete>
                            <input type="hidden" name="id" value=group_id/>
                            <p>
                                "Delete the group " <strong>{name}</strong>
                                "? Its members lose the libraries shared with it; the libraries themselves stay."
                            </p>
                            <ActionError value=delete.value()/>
                            <DialogButtons submit="Delete" danger=true on_cancel=close pending=delete.pending()/>
                        </ActionForm>
                    </Modal>
                }
                .into_any(),
                GroupDialog::Leave => view! {
                    <Modal title="Leave Group".to_owned() on_close=close>
                        <ActionForm action=leave>
                            <input type="hidden" name="id" value=group_id/>
                            <p>"Leave " <strong>{name}</strong> "? You lose the libraries shared with it."</p>
                            <ActionError value=leave.value()/>
                            <DialogButtons submit="Leave" on_cancel=close pending=leave.pending()/>
                        </ActionForm>
                    </Modal>
                }
                .into_any(),
            }
        })}
    }
}

#[component]
fn GroupView(
    shown: GroupShown,
    add: ServerAction<AddGroupMember>,
    remove: ServerAction<RemoveGroupMember>,
    set_admin: ServerAction<SetGroupAdmin>,
    open: impl Fn(GroupDialog) + Copy + Send + Sync + 'static,
) -> impl IntoView {
    let GroupShown {
        now,
        group,
        me,
        members,
        libraries,
    } = shown;
    let my_role = group.role.clone();
    let group_id = group.id;
    let is_owner = my_role == "owner";
    let name_field = NodeRef::<leptos::html::Input>::new();
    let typed = RwSignal::new(String::new());
    Effect::new(move |_| {
        if add.value().with(|value| matches!(value, Some(Ok(())))) {
            typed.set(String::new());
            if let Some(field) = name_field.get() {
                field.set_value("");
            }
        }
    });
    let has_libraries = !libraries.is_empty();
    let library_rows = libraries
        .into_iter()
        .map(|library| {
            view! {
                <tr>
                    <td class="icon-cell">
                                                {if library.folder { view! { <FolderIcon/> }.into_any() } else { view! { <LibraryIcon/> }.into_any() }}
                                            </td>
                    <td>
                        <a class="item-name" href=folder_href(&library.id, "/")>
                            // A folder of an encrypted library is named by its
                            // name hash, as on "Shared with me".
                            {if library.encrypted {
                                view! { <crate::encrypted_library::SealedText library_id=library.id.clone() text=library.name.clone()
                                    locked=crate::encrypted_library::LOCKED_NAME/> }.into_any()
                            } else {
                                library.name.clone().into_any()
                            }}
                        </a>
                    </td>
                    <td class="muted">{library.owner.clone().unwrap_or_default()}</td>
                    <td class="muted">{permission_label(&library.access)}</td>
                    <td class="time-cell" title=crate::format::utc_date_time(library.updated_at)>
                        {crate::format::relative_time(now, library.updated_at)}
                    </td>
                </tr>
            }
        })
        .collect_view();
    let member_rows = members
        .into_iter()
        .map(|member| {
            let name = if member.display_name.is_empty() {
                member.username.clone()
            } else {
                format!("{} ({})", member.display_name, member.username)
            };
            let user_id = member.user_id;
            let is_me = user_id == me;
            let admin_toggle = (is_owner && member.role != "owner").then(|| {
                let make_admin = member.role == "member";
                view! {
                    <button type="button" class="row-action"
                        on:click=move |_| { set_admin.dispatch(SetGroupAdmin { id: group_id, user_id, admin: make_admin }); }>
                        {if make_admin { "Make admin" } else { "Remove admin" }}
                    </button>
                }
            });
            let removable = (!is_me && may_remove(&my_role, &member.role)).then(|| view! {
                <button type="button" class="row-action" title=format!("Remove {name}")
                    on:click=move |_| { remove.dispatch(RemoveGroupMember { id: group_id, user_id }); }>
                    "Remove"
                </button>
            });
            view! {
                <tr>
                    <td>{name.clone()} {is_me.then(|| view! { <span class="muted">" · you"</span> })}</td>
                    <td class="muted">{role_label(&member.role)}</td>
                    <td class="actions-cell member-actions">{admin_toggle}{removable}</td>
                </tr>
            }
        })
        .collect_view();
    view! {
        <Title text=format!("{} · Groups · Larder", group.name)/>
        <div class="pane-title">
            <nav class="breadcrumbs" aria-label="Path">
                <a class="crumb" href="/groups">"Groups"</a>
                <span class="crumb-separator">"/"</span>
                <span class="crumb current">{group.name}</span>
            </nav>
            <div class="toolbar">
                {if is_owner {
                    view! {
                        <button type="button" class="button subtle" on:click=move |_| open(GroupDialog::Rename)>"Rename"</button>
                        <button type="button" class="button subtle" on:click=move |_| open(GroupDialog::Delete)>"Delete"</button>
                    }
                    .into_any()
                } else {
                    view! {
                        <button type="button" class="button subtle" on:click=move |_| open(GroupDialog::Leave)>"Leave"</button>
                    }
                    .into_any()
                }}
            </div>
        </div>
        <h2 class="section-heading">"Libraries"</h2>
        {if !has_libraries {
            view! { <p class="muted">"No libraries are shared with this group yet."</p> }.into_any()
        } else {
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
                    <tbody>{library_rows}</tbody>
                </table>
            }
            .into_any()
        }}
        <h2 class="section-heading">"Members"</h2>
        {may_add_members(&my_role).then(|| view! {
            <ActionForm action=add attr:class="share-form member-form">
                <input type="hidden" name="id" value=group_id.to_string()/>
                <label class="field share-name">
                    <span>"Add a member"</span>
                    <input type="text" name="username" required autocomplete="off" list="member-users"
                        placeholder="Name or username" node_ref=name_field
                        on:input=move |event| typed.set(event_target_value(&event))/>
                </label>
                <UserSuggestions id="member-users" typed/>
                <button type="submit" class="button" disabled=move || add.pending().get()>"Add"</button>
            </ActionForm>
        })}
        <ActionError value=add.value()/>
        <ActionError value=remove.value()/>
        <ActionError value=set_admin.value()/>
        <table class="item-table member-table">
            <thead>
                <tr>
                    <th>"Name"</th>
                    <th>"Role"</th>
                    <th class="actions-cell"></th>
                </tr>
            </thead>
            <tbody>{member_rows}</tbody>
        </table>
    }
}
