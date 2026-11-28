use xcss_web::component::{component_props_builder, component_view};
mod account_settings;
pub mod common;
mod models;
use common::*;
use models::*;
use xcss_web::components::{AccountPage, AdminShell};
use xcss_web::prelude::*;
#[wasm_bindgen::prelude::wasm_bindgen(start)]
pub fn start() {
    xcss_web::mount_server("root", || {
        View::new({
            #[allow(unreachable_code)]
            #[allow(unused_mut)]
            #[allow(clippy::let_and_return, clippy::let_unit_value, clippy::unit_arg)]
            component_view(
                #[allow(clippy::needless_borrows_for_generic_args)]
                &AdminShell,
                {
                    let mut props = component_props_builder(&AdminShell)
                        .product(
                            #[allow(unused_braces)]
                            {
                                "ana-server"
                            },
                        )
                        .landing(
                            #[allow(unused_braces)]
                            {
                                "#accounts"
                            },
                        )
                        .children({
                            ::xcss_web::children::ToChildren::to_children(move || {
                                #[allow(unreachable_code)]
                                #[allow(unused_mut)]
                                #[allow(
                                    clippy::let_and_return,
                                    clippy::let_unit_value,
                                    clippy::unit_arg
                                )]
                                component_view(
                                    #[allow(clippy::needless_borrows_for_generic_args)]
                                    &Application,
                                    {
                                        let mut props =
                                            component_props_builder(&Application).build();
                                        props
                                    },
                                )
                            })
                        })
                        .build();
                    props
                },
            )
        })
    });
}
fn device_status(v: &str) -> String {
    match v {
        "active" => t("可用", "Active"),
        "revoked" => t("已撤销", "Revoked"),
        _ => t("未知", "Unknown"),
    }
}

fn route_id(path: &str, index: usize) -> Option<String> {
    path.split('/').nth(index).map(|id| {
        js_sys::decode_uri_component(id)
            .ok()
            .and_then(|id| id.as_string())
            .unwrap_or_default()
    })
}

#[component]
fn Application() -> impl IntoView {
    let location = route();
    let revision = RwSignal::new(0);
    let busy = RwSignal::new(false);
    let selected_state = RwSignal::new(String::new());
    Effect::new(move |_| {
        let current = location.get();
        if current == "account" {
            return;
        }
        selected_state.set(route_id(&current, 1).unwrap_or_default());
    });
    let selected = Signal::derive(move || selected_state.get());
    let create = Callback::new(move |()| navigate("new-account"));
    View::new(
        xcss_web::html::div()
            .child((
                {
                    #[allow(unreachable_code)]
                    #[allow(unused_mut)]
                    #[allow(clippy::let_and_return, clippy::let_unit_value, clippy::unit_arg)]
                    component_view(
                        #[allow(clippy::needless_borrows_for_generic_args)]
                        &HeaderActions,
                        {
                            let mut props = component_props_builder(&HeaderActions)
                                .create(
                                    #[allow(unused_braces)]
                                    {
                                        create
                                    },
                                )
                                .revision(
                                    #[allow(unused_braces)]
                                    {
                                        revision
                                    },
                                )
                                .busy(
                                    #[allow(unused_braces)]
                                    {
                                        busy
                                    },
                                )
                                .build();
                            props
                        },
                    )
                },
                {
                    #[allow(unreachable_code)]
                    #[allow(unused_mut)]
                    #[allow(clippy::let_and_return, clippy::let_unit_value, clippy::unit_arg)]
                    component_view(
                        #[allow(clippy::needless_borrows_for_generic_args)]
                        &PageNav,
                        {
                            let mut props = component_props_builder(&PageNav)
                                .location(location)
                                .selected(
                                    #[allow(unused_braces)]
                                    {
                                        selected
                                    },
                                )
                                .build();
                            props
                        },
                    )
                },
                IntoRender::into_render({
                    move || {
                        let p = location.get();
                        if p == "account" {
                            View::new({
                                #[allow(unreachable_code)]
                                #[allow(unused_mut)]
                                #[allow(
                                    clippy::let_and_return,
                                    clippy::let_unit_value,
                                    clippy::unit_arg
                                )]
                                component_view(
                                    #[allow(clippy::needless_borrows_for_generic_args)]
                                    &AccountPage,
                                    {
                                        let mut props =
                                            component_props_builder(&AccountPage).build();
                                        props
                                    },
                                )
                            })
                            .into_any()
                        } else if p == "new-account" {
                            account_settings::create_account(revision).into_any()
                        } else if p == "logs" || p.starts_with("logs/") {
                            View::new({
                                #[allow(unreachable_code)]
                                #[allow(unused_mut)]
                                #[allow(
                                    clippy::let_and_return,
                                    clippy::let_unit_value,
                                    clippy::unit_arg
                                )]
                                component_view(
                                    #[allow(clippy::needless_borrows_for_generic_args)]
                                    &Logs,
                                    {
                                        let mut props = component_props_builder(&Logs)
                                            .user_id(
                                                #[allow(unused_braces)]
                                                {
                                                    route_id(&p, 1)
                                                },
                                            )
                                            .device_id(route_id(&p, 2))
                                            .revision(
                                                #[allow(unused_braces)]
                                                {
                                                    revision
                                                },
                                            )
                                            .build();
                                        props
                                    },
                                )
                            })
                            .into_any()
                        } else if p.starts_with("details/") {
                            View::new({
                                #[allow(unreachable_code)]
                                #[allow(unused_mut)]
                                #[allow(
                                    clippy::let_and_return,
                                    clippy::let_unit_value,
                                    clippy::unit_arg
                                )]
                                component_view(
                                    #[allow(clippy::needless_borrows_for_generic_args)]
                                    &Details,
                                    {
                                        let mut props = component_props_builder(&Details)
                                            .id(
                                                #[allow(unused_braces)]
                                                {
                                                    route_id(&p, 1).unwrap_or_default()
                                                },
                                            )
                                            .revision(
                                                #[allow(unused_braces)]
                                                {
                                                    revision
                                                },
                                            )
                                            .build();
                                        props
                                    },
                                )
                            })
                            .into_any()
                        } else {
                            View::new({
                                #[allow(unreachable_code)]
                                #[allow(unused_mut)]
                                #[allow(
                                    clippy::let_and_return,
                                    clippy::let_unit_value,
                                    clippy::unit_arg
                                )]
                                component_view(
                                    #[allow(clippy::needless_borrows_for_generic_args)]
                                    &Overview,
                                    {
                                        let mut props = component_props_builder(&Overview)
                                            .revision(
                                                #[allow(unused_braces)]
                                                {
                                                    revision
                                                },
                                            )
                                            .build();
                                        props
                                    },
                                )
                            })
                            .into_any()
                        }
                    }
                }),
            ))
            .class("media-business xcss-content-stack"),
    )
}
#[component]
fn Overview(revision: RwSignal<u64>) -> impl IntoView {
    let cursor = PageCursor::new(revision);
    let path = Signal::derive(move || match cursor.current() {
        Some(token) => format!("/api/v1/admin/overview?cursor={}", enc(&token)),
        None => "/api/v1/admin/overview".into(),
    });
    let (data, error) = resource::<models::Overview>(path, revision);
    let candidate = RwSignal::new(String::new());
    let busy = RwSignal::new(false);
    let action_error = RwSignal::new(None);
    View::new((
        xcss_web::html::h1()
            .child(
                #[allow(unused_braces)]
                {
                    IntoRender::into_render({ t("备份账号列表", "Backup account list") })
                },
            )
            .class("xcss-visually-hidden"),
        {
            #[allow(unreachable_code)]
            #[allow(unused_mut)]
            #[allow(clippy::let_and_return, clippy::let_unit_value, clippy::unit_arg)]
            component_view(
                #[allow(clippy::needless_borrows_for_generic_args)]
                &Failure,
                {
                    let mut props = component_props_builder(&Failure)
                        .error(
                            #[allow(unused_braces)]
                            {
                                error
                            },
                        )
                        .message(
                            #[allow(unused_braces)]
                            {
                                t(
                                    "备份数据暂不可用，请重试。",
                                    "Backup data is temporarily unavailable. Please retry.",
                                )
                            },
                        )
                        .build();
                    props
                },
            )
        },
        {
            #[allow(unreachable_code)]
            #[allow(unused_mut)]
            #[allow(clippy::let_and_return, clippy::let_unit_value, clippy::unit_arg)]
            component_view(
                #[allow(clippy::needless_borrows_for_generic_args)]
                &Failure,
                {
                    let mut props = component_props_builder(
                        &Failure,
                    )
                    .error(#[allow(unused_braces)] { action_error })
                    .message(
                        #[allow(unused_braces)]
                        {
                            t(
                                "操作未能确认，请刷新账号列表核对。",
                                "The operation could not be confirmed. Refresh and check the account list.",
                            )
                        },
                    )
                    .build();
                    props
                },
            )
        },
        IntoRender::into_render({
            move || {
                data
                .get()
                .map(|v| {
                    View::new(
    xcss_web::html::div()
        .child((
            xcss_web::html::section()
                .child(
                    #[allow(unused_braces)]
                    {
                        xcss_web::html::div()
                            .child(
                                #[allow(unused_braces)]
                                {
                                    xcss_web::html::table()
                                        .child((
                                            xcss_web::html::thead()
                                                .child(
                                                    #[allow(unused_braces)]
                                                    {
                                                        xcss_web::html::tr()
                                                            .child((
                                                                xcss_web::html::th()
                                                                    .child(
                                                                        #[allow(unused_braces)]
                                                                        {
                                                                            IntoRender::into_render({
                                                                                t("统计项", "Metric")
                                                                            })
                                                                        },
                                                                    ),
                                                                xcss_web::html::th()
                                                                    .child(
                                                                        #[allow(unused_braces)]
                                                                        {
                                                                            IntoRender::into_render({
                                                                                t("总数 / 在线", "Total / online")
                                                                            })
                                                                        },
                                                                    ),
                                                            ))
                                                    },
                                                ),
                                            xcss_web::html::tbody()
                                                .child((
                                                    xcss_web::html::tr()
                                                        .child((
                                                            xcss_web::html::th()
                                                                .child(
                                                                    #[allow(unused_braces)]
                                                                    {
                                                                        IntoRender::into_render({
                                                                            t("总数", "Total")
                                                                        })
                                                                    },
                                                                ),
                                                            xcss_web::html::td()
                                                                .child(
                                                                    #[allow(unused_braces)]
                                                                    {
                                                                        IntoRender::into_render({
                                                                            format!("{} / {}", v.total_users, v.online_users)
                                                                        })
                                                                    },
                                                                ),
                                                        )),
                                                    xcss_web::html::tr()
                                                        .child((
                                                            xcss_web::html::th()
                                                                .child(
                                                                    #[allow(unused_braces)]
                                                                    {
                                                                        IntoRender::into_render({
                                                                            t("媒体已用", "Media storage used")
                                                                        })
                                                                    },
                                                                ),
                                                            xcss_web::html::td()
                                                                .child(
                                                                    #[allow(unused_braces)]
                                                                    {
                                                                        IntoRender::into_render({
                                                                            bytes(v.used_bytes as f64)
                                                                        })
                                                                    },
                                                                ),
                                                        )),
                                                    xcss_web::html::tr()
                                                        .child((
                                                            xcss_web::html::th()
                                                                .child(
                                                                    #[allow(unused_braces)]
                                                                    {
                                                                        IntoRender::into_render({
                                                                            t("上传预留空间", "Reserved upload space")
                                                                        })
                                                                    },
                                                                ),
                                                            xcss_web::html::td()
                                                                .child(
                                                                    #[allow(unused_braces)]
                                                                    {
                                                                        IntoRender::into_render({
                                                                            bytes(v.pending_bytes as f64)
                                                                        })
                                                                    },
                                                                ),
                                                        )),
                                                    xcss_web::html::tr()
                                                        .child((
                                                            xcss_web::html::th()
                                                                .child(
                                                                    #[allow(unused_braces)]
                                                                    {
                                                                        IntoRender::into_render({
                                                                            t("已分配配额", "Allocated quota")
                                                                        })
                                                                    },
                                                                ),
                                                            xcss_web::html::td()
                                                                .child(
                                                                    #[allow(unused_braces)]
                                                                    {
                                                                        IntoRender::into_render({
                                                                            format!(
                                                                                "{}{}", bytes(v.quota_bytes as f64), if v.unlimited_users >
                                                                                0 { t(" + 不限", " + Unlimited") } else { String::new() }
                                                                            )
                                                                        })
                                                                    },
                                                                ),
                                                        )),
                                                )),
                                        ))
                                        .class("xcss-table xcss-statistics-table")
                                        .aria_label(
                                            ::xcss_web::prelude::IntoAttributeValue::into_attribute_value(
                                                t("账号统计", "Account statistics"),
                                            ),
                                        )
                                },
                            )
                            .class("xcss-table-scroll")
                    },
                )
                .class("xcss-content-stack"),
            xcss_web::html::section()
                .child(
                    #[allow(unused_braces)]
                    {
                        xcss_web::html::div()
                            .child(
                                #[allow(unused_braces)]
                                {
                                    xcss_web::html::table()
                                        .child((
                                            xcss_web::html::thead()
                                                .child(
                                                    #[allow(unused_braces)]
                                                    {
                                                        xcss_web::html::tr()
                                                            .child(
                                                                #[allow(unused_braces)]
                                                                {
                                                                    IntoRender::into_render({
                                                                        [
                                                                            t("账号", "Account"),
                                                                            t("设备状态", "Device status"),
                                                                            t("在线状态", "Online status"),
                                                                            t("操作系统/架构", "Operating system / architecture"),
                                                                            t("最后在线", "Last seen"),
                                                                            t("已用容量 / 配额", "Used / quota"),
                                                                            t("操作", "Actions"),
                                                                        ]
                                                                            .into_iter()
                                                                            .map(|v| {
                                                                                View::new(
    xcss_web::html::th()
        .child(
            #[allow(unused_braces)]
            { IntoRender::into_render({ v }) },
        ),
)
                                                                            })
                                                                            .collect_view()
                                                                    })
                                                                },
                                                            )
                                                    },
                                                ),
                                            xcss_web::html::tbody()
                                                .child(
                                                    #[allow(unused_braces)]
                                                    {
                                                        IntoRender::into_render({
                                                            v.users
                                                                .into_iter()
                                                                .map(|u| {
                                                                    let client = u.instances.first().cloned();
                                                                    let id = client
                                                                        .as_ref()
                                                                        .map(|i| i.id.clone())
                                                                        .unwrap_or("—".into());
                                                                    let permanent = client.as_ref().is_some_and(|i| i.status == "revoked");
                                                                    let action = if permanent { "delete" } else { "revoke" };
                                                                    let i2 = id.clone();
                                                                    let i3 = id.clone();
                                                                    View::new(
    xcss_web::html::tr()
        .child((
            xcss_web::html::th()
                .child(
                    #[allow(unused_braces)]
                    {
                        xcss_web::html::a()
                            .child(
                                #[allow(unused_braces)]
                                {
                                    IntoRender::into_render({
                                        u.display_name.clone()
                                    })
                                },
                            )
                            .class("ana-account-link")
                            .href(
                                ::xcss_web::prelude::IntoAttributeValue::into_attribute_value(
                                    format!("#details/{}", enc(& u.id.clone())),
                                ),
                            )
                    },
                )
                .scope("row"),
            xcss_web::html::td()
                .child(
                    #[allow(unused_braces)]
                    {
                        IntoRender::into_render({
                            device_status(
                                &client
                                    .as_ref()
                                    .map(|i| i.status.clone())
                                    .unwrap_or("—".into()),
                            )
                        })
                    },
                ),
            xcss_web::html::td()
                .child(
                    #[allow(unused_braces)]
                    {
                        IntoRender::into_render({
                            if client.as_ref().is_some_and(|i| i.online) {
                                t("在线", "Online")
                            } else {
                                t("离线", "Offline")
                            }
                        })
                    },
                ),
            xcss_web::html::td()
                .child(
                    #[allow(unused_braces)]
                    {
                        IntoRender::into_render({
                            client
                                .as_ref()
                                .map(|i| i.platform.clone())
                                .unwrap_or("—".into())
                        })
                    },
                ),
            xcss_web::html::td()
                .child(
                    #[allow(unused_braces)]
                    {
                        IntoRender::into_render({
                            timestamp(
                                &client
                                    .as_ref()
                                    .map(|i| i.last_seen_at.clone())
                                    .unwrap_or("—".into()),
                            )
                        })
                    },
                ),
            xcss_web::html::td()
                .child(
                    #[allow(unused_braces)]
                    {
                        IntoRender::into_render({
                            format!(
                                "{} / {}", bytes(u.used_bytes as f64), if u.quota_bytes == 0
                                { t("不限", "Unlimited") } else { bytes(u.quota_bytes as
                                f64) }
                            )
                        })
                    },
                ),
            xcss_web::html::td()
                .child(
                    #[allow(unused_braces)]
                    {
                        xcss_web::html::div()
                            .child(
                                #[allow(unused_braces)]
                                {
                                    IntoRender::into_render({
                                        move || {
                                            if id == "—" {
                                                return View::new(()).into_any();
                                            }
                                            if candidate.get() == format!("{action}:{id}") {
                                                let target = i2.clone();
                                                View::new((
    xcss_web::html::button()
        .child(
            #[allow(unused_braces)]
            { IntoRender::into_render({ t("取消", "Cancel") }) },
        )
        .class("xcss-button")
        .disabled(
            ::xcss_web::prelude::IntoAttributeValue::into_attribute_value(move || {
                busy.get()
            }),
        )
        .on(
            xcss_web::ev::click,
            move |_| candidate.set(String::new()),
        ),
    xcss_web::html::button()
        .child(
            #[allow(unused_braces)]
            {
                IntoRender::into_render({
                    if permanent { t("确认删除", "Confirm delete") } else { t("确认撤销", "Confirm revoke") }
                })
            },
        )
        .class("xcss-button xcss-danger")
        .disabled(
            ::xcss_web::prelude::IntoAttributeValue::into_attribute_value(move || {
                busy.get()
            }),
        )
        .on(
            xcss_web::ev::click,
            move |_| mutation::<()>(
                format!("/api/v1/admin/instances/{target}{}", if permanent { "" } else { "/revoke" }),
                if permanent { "DELETE" } else { "POST" },
                None,
                busy,
                action_error,
                move |_| {
                    candidate.set(String::new());
                    cursor.set(String::new());
                    revision.update(|v| *v += 1)
                },
            ),
        ),
))
                                                    .into_any()
                                            } else {
                                                let target = i3.clone();
                                                View::new(
    xcss_web::html::button()
        .child(
            #[allow(unused_braces)]
            { IntoRender::into_render({ if permanent { t("删除", "Delete") } else { t("撤销", "Revoke") } }) },
        )
        .class("xcss-button")
        .disabled(
            ::xcss_web::prelude::IntoAttributeValue::into_attribute_value(move || {
                busy.get()
            }),
        )
        .on(
            xcss_web::ev::click,
            move |_| candidate.set(format!("{action}:{target}")),
        ),
)
                                                    .into_any()
                                            }
                                        }
                                    })
                                },
                            )
                            .class("xcss-actions")
                    },
                ),
        )),
)
                                                                })
                                                                .collect_view()
                                                        })
                                                    },
                                                ),
                                        ))
                                        .class("xcss-table")
                                        .aria_label(
                                            ::xcss_web::prelude::IntoAttributeValue::into_attribute_value(
                                                t("账号列表", "Account list"),
                                            ),
                                        )
                                },
                            )
                            .class("xcss-table-scroll")
                    },
                )
                .class("xcss-content-stack")
                .aria_label(
                    ::xcss_web::prelude::IntoAttributeValue::into_attribute_value(
                        t("账号", "Accounts"),
                    ),
                ),
        ))
        .class("media-sections"),
)
                })
            }
        }),
        {
            #[allow(unreachable_code)]
            #[allow(unused_mut)]
            #[allow(clippy::let_and_return, clippy::let_unit_value, clippy::unit_arg)]
            component_view(
                #[allow(clippy::needless_borrows_for_generic_args)]
                &Pagination,
                {
                    let mut props = component_props_builder(&Pagination)
                        .data(
                            #[allow(unused_braces)]
                            {
                                data
                            },
                        )
                        .cursor(
                            #[allow(unused_braces)]
                            {
                                cursor
                            },
                        )
                        .build();
                    props
                },
            )
        },
    ))
}
fn quota_bytes(v: &str) -> Option<u64> {
    let n = v.trim().parse::<f64>().ok()?;
    let b = (n * 1_073_741_824.).round();
    if n.is_finite() && n >= 0. && (n == 0. || b > 0.) && b <= 9_007_199_254_740_991. {
        Some(b as u64)
    } else {
        None
    }
}
#[component]
fn Details(id: String, revision: RwSignal<u64>) -> impl IntoView {
    let p = format!("/api/v1/admin/users/{}", enc(&id));
    let (data, error) = resource::<User>(Signal::derive(move || p.clone()), revision);
    View::new((
        xcss_web::html::h1()
            .child(
                #[allow(unused_braces)]
                {
                    IntoRender::into_render({ t("备份详细信息", "Backup details") })
                },
            )
            .class("xcss-visually-hidden"),
        {
            #[allow(unreachable_code)]
            #[allow(unused_mut)]
            #[allow(clippy::let_and_return, clippy::let_unit_value, clippy::unit_arg)]
            component_view(
                #[allow(clippy::needless_borrows_for_generic_args)]
                &Failure,
                {
                    let mut props = component_props_builder(&Failure)
                        .error(
                            #[allow(unused_braces)]
                            {
                                error
                            },
                        )
                        .message(
                            #[allow(unused_braces)]
                            {
                                t(
                                    "备份数据暂不可用，请重试。",
                                    "Backup data is temporarily unavailable. Please retry.",
                                )
                            },
                        )
                        .build();
                    props
                },
            )
        },
        {
            #[allow(unreachable_code)]
            #[allow(unused_mut)]
            #[allow(clippy::let_and_return, clippy::let_unit_value, clippy::unit_arg)]
            component_view(
                #[allow(clippy::needless_borrows_for_generic_args)]
                &For,
                {
                    let mut props = component_props_builder(&For)
                        .each(
                            #[allow(unused_braces)]
                            {
                                { move || data.get().into_iter().collect::<Vec<_>>() }
                            },
                        )
                        .key(
                            #[allow(unused_braces)]
                            {
                                |u| u.id.clone()
                            },
                        )
                        .children(
                            #[allow(unused_braces)]
                            {
                                move |initial| {
                                    let user = Signal::derive(move || {
                                        data.get().unwrap_or_else(|| initial.clone())
                                    });
                                    View::new({
                                        #[allow(unreachable_code)]
                                        #[allow(unused_mut)]
                                        #[allow(
                                            clippy::let_and_return,
                                            clippy::let_unit_value,
                                            clippy::unit_arg
                                        )]
                                        component_view(
                                            #[allow(clippy::needless_borrows_for_generic_args)]
                                            &UserDetails,
                                            {
                                                let mut props =
                                                    component_props_builder(&UserDetails)
                                                        .user(
                                                            #[allow(unused_braces)]
                                                            {
                                                                user
                                                            },
                                                        )
                                                        .revision(
                                                            #[allow(unused_braces)]
                                                            {
                                                                revision
                                                            },
                                                        )
                                                        .data(
                                                            #[allow(unused_braces)]
                                                            {
                                                                data
                                                            },
                                                        )
                                                        .build();
                                                props
                                            },
                                        )
                                    })
                                }
                            },
                        )
                        .build();
                    props
                },
            )
        },
    ))
}
#[component]
fn UserDetails(
    user: Signal<User>,
    revision: RwSignal<u64>,
    data: RwSignal<Option<User>>,
) -> impl IntoView {
    let initial = user.get_untracked();
    let busy = RwSignal::new(false);
    let error = RwSignal::new(None);
    let dialog = RwSignal::new(None::<(String, bool)>);
    let name = RwSignal::new(initial.display_name.clone());
    let storage = RwSignal::new(initial.storage_path.clone());
    let quota = RwSignal::new((initial.quota_bytes as f64 / 1_073_741_824.).to_string());
    let id = StoredValue::new(initial.id.clone());
    let saved_quota = RwSignal::new((quota.get_untracked(), initial.quota_bytes));
    let selected_device = RwSignal::new(None::<String>);
    let instance = Signal::derive(move || {
        let selected_device = selected_device.get();
        user.with(|u| {
            selected_device
                .as_ref()
                .and_then(|id| u.instances.iter().find(|device| &device.id == id))
                .or_else(|| u.instances.first())
                .cloned()
        })
    });
    View::new(
    xcss_web::html::div()
        .child((
            account_settings::set_account_password(user, revision),
            xcss_web::html::section()
                .child((
                    xcss_web::html::h2()
                        .child(
                            #[allow(unused_braces)]
                            {
                                IntoRender::into_render({
                                    move || user.with(|u| u.display_name.clone())
                                })
                            },
                        ),
                    xcss_web::html::dl()
                        .child((
                            xcss_web::html::dt()
                                .child(
                                    #[allow(unused_braces)]
                                    {
                                        IntoRender::into_render({
                                            t("账号名称", "Account name")
                                        })
                                    },
                                ),
                            xcss_web::html::dd()
                                .child(
                                    #[allow(unused_braces)]
                                    {
                                        IntoRender::into_render({
                                            move || user.with(|u| u.display_name.clone())
                                        })
                                    },
                                ),
                            xcss_web::html::dt()
                                .child(
                                    #[allow(unused_braces)]
                                    {
                                        IntoRender::into_render({
                                            t("设备 ID", "Device ID")
                                        })
                                    },
                                ),
                            xcss_web::html::dd()
                                .child(
                                    #[allow(unused_braces)]
                                    {
                                        xcss_web::html::code()
                                            .child(
                                                #[allow(unused_braces)]
                                                {
                                                    IntoRender::into_render({
                                                        move || instance.get().map(|i| i.id).unwrap_or("—".into())
                                                    })
                                                },
                                            )
                                    },
                                ),
                        ))
                        .class("media-detail-list"),
                ))
                .class("xcss-content-panel")
                .aria_label(
                    ::xcss_web::prelude::IntoAttributeValue::into_attribute_value(
                        t("备份账号信息", "Backup account information"),
                    ),
                ),
            xcss_web::html::section()
                .child((
                    xcss_web::html::h2()
                        .child(
                            #[allow(unused_braces)]
                            {
                                IntoRender::into_render({
                                    t("备份状态", "Backup status")
                                })
                            },
                        ),
                    IntoRender::into_render({
                        move || {
                            user
                                .with(|u| u.instances.clone())
                                .into_iter()
                                .map(move |i| {
                                    let device_id = i.id.clone();
                                    let terminal = i.status == "revoked";
                                    let logs = format!("#logs/{}/{}", enc(&id.get_value()), enc(&device_id));
                                    let logs_label = format!("{}: {}", t("设备日志", "Device logs"), i.name);
                                    View::new((
    xcss_web::html::dl()
        .child((
            xcss_web::html::dt()
                .child(
                    #[allow(unused_braces)]
                    {
                        IntoRender::into_render({
                            t("客户端", "Client")
                        })
                    },
                ),
            xcss_web::html::dd()
                .child(
                    #[allow(unused_braces)]
                    {
                        IntoRender::into_render({
                            i.name.clone()
                        })
                    },
                ),
            xcss_web::html::dt()
                .child(
                    #[allow(unused_braces)]
                    {
                        IntoRender::into_render({
                            t("平台", "Platform")
                        })
                    },
                ),
            xcss_web::html::dd()
                .child(
                    #[allow(unused_braces)]
                    {
                        IntoRender::into_render({
                            i.platform.clone()
                        })
                    },
                ),
            xcss_web::html::dt().child(t("设备状态", "Device status")),
            xcss_web::html::dd().child(device_status(&i.status)),
            xcss_web::html::dt()
                .child(
                    #[allow(unused_braces)]
                    {
                        IntoRender::into_render({
                            t("在线状态", "Online status")
                        })
                    },
                ),
            xcss_web::html::dd()
                .child(
                    #[allow(unused_braces)]
                    {
                        IntoRender::into_render({
                            if i.online {
                                t("在线", "Online")
                            } else {
                                t("离线", "Offline")
                            }
                        })
                    },
                ),
            xcss_web::html::dt()
                .child(
                    #[allow(unused_braces)]
                    {
                        IntoRender::into_render({
                            t("最后在线", "Last seen")
                        })
                    },
                ),
            xcss_web::html::dd()
                .child(
                    #[allow(unused_braces)]
                    {
                        IntoRender::into_render({
                            timestamp(&i.last_seen_at.clone())
                        })
                    },
                ),
        ))
        .class("media-detail-list"),
        xcss_web::html::div()
            .class("xcss-actions")
            .child((
                xcss_web::html::a()
                    .class("xcss-button")
                    .href(logs)
                    .aria_label(logs_label)
                    .child(t("设备日志", "Device logs")),
                xcss_web::html::button()
                .child(if terminal { t("删除设备", "Delete device") } else { t("撤销设备", "Revoke device") })
                .class("xcss-button")
                .disabled(move || busy.get())
                .on(xcss_web::ev::click, move |_| {
                    selected_device.set(Some(device_id.clone()));
                    error.set(None);
                    dialog.set(Some((device_id.clone(), terminal)));
                }),
            )),
))
                                })
                                .collect_view()
                        }
                    }),
                ))
                .class("xcss-content-panel xcss-content-stack")
                .aria_label(
                    ::xcss_web::prelude::IntoAttributeValue::into_attribute_value(
                        t("备份状态", "Backup status"),
                    ),
                ),
            xcss_web::html::section()
                .child((
                    xcss_web::html::h2()
                        .child(
                            #[allow(unused_braces)]
                            {
                                IntoRender::into_render({
                                    t("账号设置", "Account settings")
                                })
                            },
                        ),
                    xcss_web::html::form()
                        .child((
                            {
                                #[allow(unreachable_code)] #[allow(unused_mut)]
                                #[allow(clippy::let_and_return, clippy::let_unit_value, clippy::unit_arg)]
                                component_view(
                                    #[allow(clippy::needless_borrows_for_generic_args)]
                                    &Failure,
                                    {
                                        let mut props = component_props_builder(
                                                &Failure,
                                            )
                                            .error(#[allow(unused_braces)] { error })
                                            .message(
                                                #[allow(unused_braces)]
                                                {
                                                    t(
                                                        "未能保存备份账号，请检查名称、路径和配额后重试。",
                                                        "Unable to save the backup account. Check the name, path, and quota, then retry.",
                                                    )
                                                },
                                            )
                                            .build();
                                        props
                                    },
                                )
                            },
                            xcss_web::html::label()
                                .child((
                                    IntoRender::into_render({
                                        t("账号名称", "Account name")
                                    }),
                                    xcss_web::html::input()
                                        .class("xcss-input")
                                        .name("display_name")
                                        .prop("value", move || name.get())
                                        .required(true)
                                        .readonly(
                                            ::xcss_web::prelude::IntoAttributeValue::into_attribute_value(move ||
                                            busy.get()),
                                        )
                                        .on(
                                            xcss_web::ev::input,
                                            move |ev| name.set(event_target_value(&ev)),
                                        ),
                                ))
                                .class("xcss-form-field"),
                            xcss_web::html::label()
                                .child((
                                    IntoRender::into_render({
                                        t("存储路径", "Storage path")
                                    }),
                                    xcss_web::html::input()
                                        .class("xcss-input")
                                        .name("storage_path")
                                        .prop("value", move || storage.get())
                                        .required(true)
                                        .readonly(
                                            ::xcss_web::prelude::IntoAttributeValue::into_attribute_value(move ||
                                            busy.get()),
                                        )
                                        .on(
                                            xcss_web::ev::input,
                                            move |ev| storage.set(event_target_value(&ev)),
                                        ),
                                ))
                                .class("xcss-form-field"),
                            xcss_web::html::label()
                                .child((
                                    IntoRender::into_render({
                                        t(
                                            "配额（GiB，0 表示不限）",
                                            "Quota (GiB; 0 means unlimited)",
                                        )
                                    }),
                                    xcss_web::html::input()
                                        .class("xcss-input")
                                        .name("quota_gib")
                                        .r#type("number")
                                        .min("0")
                                        .step("any")
                                        .prop("value", move || quota.get())
                                        .required(true)
                                        .readonly(
                                            ::xcss_web::prelude::IntoAttributeValue::into_attribute_value(move ||
                                            busy.get()),
                                        )
                                        .on(
                                            xcss_web::ev::input,
                                            move |ev| quota.set(event_target_value(&ev)),
                                        ),
                                ))
                                .class("xcss-form-field"),
                            xcss_web::html::div()
                                .child(
                                    #[allow(unused_braces)]
                                    {
                                        xcss_web::html::button()
                                            .child(
                                                #[allow(unused_braces)]
                                                {
                                                    IntoRender::into_render({
                                                        move || {
                                                            if busy.get() {
                                                                t("正在保存…", "Saving…")
                                                            } else {
                                                                t("保存设置", "Save settings")
                                                            }
                                                        }
                                                    })
                                                },
                                            )
                                            .class("xcss-button")
                                            .r#type("submit")
                                            .disabled(
                                                ::xcss_web::prelude::IntoAttributeValue::into_attribute_value(move ||
                                                {
                                                    busy.get() || !valid_name(&name.get())
                                                        || quota_bytes(&quota.get()).is_none()
                                                }),
                                            )
                                    },
                                )
                                .class("xcss-actions"),
                        ))
                        .aria_label(
                            ::xcss_web::prelude::IntoAttributeValue::into_attribute_value(move ||
                            {
                                format!(
                                    "{}{}", t("编辑备份账号 ", "Edit backup account "),
                                    user.with(| u | u.display_name.clone())
                                )
                            }),
                        )
                        .aria_busy(
                            ::xcss_web::prelude::IntoAttributeValue::into_attribute_value(move ||
                            busy.get().to_string()),
                        )
                        .on(
                            xcss_web::ev::submit,
                            move |ev| {
                                ev.prevent_default();
                                let raw = quota.get_untracked();
                                let (saved_raw, saved_bytes) = saved_quota.get_untracked();
                                let amount = if raw.trim() == saved_raw {
                                    Some(saved_bytes)
                                } else {
                                    quota_bytes(&raw)
                                };
                                if let Some(amount) = amount {
                                    let input = UpdateUser {
                                        username: user.with_untracked(|u| u.username.clone()),
                                        display_name: name.get_untracked(),
                                        storage_path: storage.get_untracked(),
                                        quota_bytes: amount,
                                    };
                                    let body = match xcss_web::api::encode_json_body(&input) {
                                        Ok(body) => body,
                                        Err(e) => {
                                            error.set(Some(e));
                                            return;
                                        }
                                    };
                                    mutation::<User>(
                                        format!("/api/v1/admin/users/{}", enc(& id.get_value())),
                                        "PUT",
                                        Some(body),
                                        busy,
                                        error,
                                        move |v| {
                                            saved_quota.set((raw, v.quota_bytes));
                                            data.set(Some(v));
                                            xcss_web::components::notify(
                                                t("账号设置已保存", "Account settings saved"),
                                            );
                                        },
                                    );
                                }
                            },
                        ),
                ))
                .class("media-card xcss-content-panel")
                .aria_label(
                    ::xcss_web::prelude::IntoAttributeValue::into_attribute_value(
                        t("账号设置", "Account settings"),
                    ),
                ),
            IntoRender::into_render({
                move || {
                    dialog.get()
                        .map(|(target, permanent)| {
                            View::new({
    #[allow(unreachable_code)] #[allow(unused_mut)] #[allow(clippy::let_and_return, clippy::let_unit_value, clippy::unit_arg)]
    component_view(
        #[allow(clippy::needless_borrows_for_generic_args)]
        &Confirm,
        {
            let mut props = component_props_builder(&Confirm)
                .title(
                    #[allow(unused_braces)]
                    {
                        if permanent {
                            t("删除设备", "Delete device")
                        } else {
                            t("撤销设备", "Revoke device")
                        }
                    },
                )
                .description(
                    #[allow(unused_braces)]
                    {
                        if permanent {
                            t(
                                "永久删除这台已撤销且没有备份数据的设备记录。",
                                "Permanently delete the record for this revoked device if it has no backup data.",
                            )
                        } else {
                            t(
                                "该设备的访问令牌和 API 密钥将立即失效。",
                                "This device’s access token and API keys are invalidated immediately.",
                            )
                        }
                    },
                )
                .error_message(
                    #[allow(unused_braces)]
                    {
                        if permanent {
                            t(
                                "删除未能确认，请刷新核对设备状态。",
                                "Deletion could not be confirmed. Refresh and check the device status.",
                            )
                        } else {
                            t(
                                "撤销未能确认，可重试同一操作或刷新核对状态；重试不会永久删除设备。",
                                "Revocation could not be confirmed. Retry this action or refresh and check the device status.",
                            )
                        }
                    },
                )
                .error(#[allow(unused_braces)] { error })
                .busy(#[allow(unused_braces)] { busy })
                .close(
                    #[allow(unused_braces)]
                    { Callback::new(move |()| dialog.set(None)) },
                )
                .confirm(
                    #[allow(unused_braces)]
                    {
                        Callback::new(move |()| {
                            let path = format!(
                                "/api/v1/admin/instances/{}{}", enc(&target), if permanent { "" } else { "/revoke" }
                            );
                            mutation::<()>(
                                path,
                                if permanent { "DELETE" } else { "POST" },
                                None,
                                busy,
                                error,
                                move |_| {
                                    dialog.set(None);
                                    selected_device.set(None);
                                    revision.update(|v| *v += 1);
                                },
                            );
                        })
                    },
                )
                .build();
            props
        },
    )
})
                        })
                }
            }),
        ))
        .class("xcss-content-stack"),
)
}

#[component]
fn Logs(
    user_id: Option<String>,
    device_id: Option<String>,
    revision: RwSignal<u64>,
) -> impl IntoView {
    let scoped = user_id.is_some();
    let p = user_id
        .map(|id| format!("/api/v1/admin/users/{}", enc(&id)))
        .unwrap_or_default();
    let (user, user_error) = resource::<User>(Signal::derive(move || p.clone()), revision);
    let range = RwSignal::new((String::new(), String::new()));
    let range_valid = RwSignal::new(false);
    let applied = RwSignal::new((String::new(), String::new()));
    let cursor = PageCursor::new(revision);
    let local = RwSignal::new(0);
    let instance = Signal::derive(move || {
        user.with(|user| {
            user.as_ref()
                .and_then(|user| match device_id.as_ref() {
                    Some(id) => user.instances.iter().find(|device| &device.id == id),
                    None => user.instances.first(),
                })
                .cloned()
        })
    });
    let path = Signal::derive(move || {
        let mut q = Vec::new();
        let token = cursor.current();
        let mut dates = applied.get();
        if token.is_some() && dates.0.is_empty() {
            // The initial page can use the server's UTC date. Every cursor is
            // bound to the date range returned with that page.
            dates = range.get();
        }
        let (s, e) = dates;
        if !s.is_empty() {
            if s == e {
                q.push(format!("date={}", enc(&s)))
            } else {
                q.push(format!("start_date={}&end_date={}", enc(&s), enc(&e)))
            }
        }
        if let Some(token) = token {
            q.push(format!("cursor={}", enc(&token)))
        }
        if scoped {
            let Some(i) = instance.get() else {
                return String::new();
            };
            q.push(format!("instance_id={}", enc(&i.id)))
        }
        format!(
            "/api/v1/admin/logs{}",
            if q.is_empty() {
                String::new()
            } else {
                format!("?{}", q.join("&"))
            }
        )
    });
    let (data, error) = resource::<LogPage>(path, local);
    Effect::new(move |_| {
        let initial = data.with(|page| {
            page.as_ref().map(|page| {
                (
                    page.date.clone(),
                    page.end_date.as_ref().unwrap_or(&page.date).clone(),
                )
            })
        });
        if let Some(initial) = initial
            && applied.get_untracked().0.is_empty()
            && range.get_untracked() != initial
        {
            range.set(initial);
        }
    });
    let refresh_logs = move || {
        cursor.reset();
        local.update(|v| *v += 1);
    };
    View::new(
    xcss_web::html::section()
        .child((
            xcss_web::html::div()
                .child((
                    xcss_web::html::p()
                        .child(
                            #[allow(unused_braces)]
                            {
                                IntoRender::into_render({
                                    move || {
                                        format!(
                                            "{}{}", t("设备：", "Device: "), instance.get().map_or_else(|| {
                                                if scoped {
                                                    t("未选择设备", "No device selected")
                                                } else {
                                                    t("全部设备", "All devices")
                                                }
                                            }, |device| device.name)
                                        )
                                    }
                                })
                            },
                        ),
                    xcss_web::html::div()
                        .child((
                            xcss_web::html::label()
                                .child(
                                    #[allow(unused_braces)]
                                    {
                                        IntoRender::into_render({
                                            t("日志日期范围（UTC）", "Log date range (UTC)")
                                        })
                                    },
                                )
                                .r#for("media-log-date-start-year"),
                            xcss_web::html::div()
                                .child((
                                    IntoRender::into_render({
                                        scoped
                                            .then(|| {
                                                View::new(
    xcss_web::html::button()
        .child(
            #[allow(unused_braces)]
            {
                IntoRender::into_render({
                    t("全部设备", "All devices")
                })
            },
        )
        .class("xcss-button")
        .on(xcss_web::ev::click, move |_| navigate("logs")),
)
                                            })
                                    }),
                                    xcss_web::html::button()
                                        .child(
                                            #[allow(unused_braces)]
                                            {
                                                IntoRender::into_render({
                                                    t("刷新日志", "Refresh logs")
                                                })
                                            },
                                        )
                                        .class("xcss-button")
                                        .disabled(
                                            ::xcss_web::prelude::IntoAttributeValue::into_attribute_value(move ||
                                            !range_valid.get()),
                                        )
                                        .on(
                                            xcss_web::ev::click,
                                            move |_| refresh_logs(),
                                        ),
                                ))
                                .class("xcss-actions"),
                            {
                                #[allow(unreachable_code)] #[allow(unused_mut)]
                                #[allow(clippy::let_and_return, clippy::let_unit_value, clippy::unit_arg)]
                                component_view(
                                    #[allow(clippy::needless_borrows_for_generic_args)]
                                    &DateRange,
                                    {
                                        let mut props = component_props_builder(
                                                &DateRange,
                                            )
                                            .id(#[allow(unused_braces)] { "media-log-date" })
                                            .valid(#[allow(unused_braces)] { range_valid })
                                            .value(#[allow(unused_braces)] { range })
                                            .apply(
                                                #[allow(unused_braces)]
                                                {
                                                    Callback::new(move |r: (String, String)| {
                                                        range.set(r.clone());
                                                        applied.set(r);
                                                        refresh_logs();
                                                    })
                                                },
                                            )
                                            .build();
                                        props
                                    },
                                )
                            },
                        ))
                        .class("xcss-log-date-controls"),
                ))
                .class("xcss-content-panel xcss-content-stack"),
            {
                #[allow(unreachable_code)] #[allow(unused_mut)]
                #[allow(clippy::let_and_return, clippy::let_unit_value, clippy::unit_arg)]
                component_view(
                    #[allow(clippy::needless_borrows_for_generic_args)]
                    &Failure,
                    {
                        let mut props = component_props_builder(
                                &Failure,
                            )
                            .error(#[allow(unused_braces)] { user_error })
                            .build();
                        props
                    },
                )
            },
            {
                #[allow(unreachable_code)] #[allow(unused_mut)]
                #[allow(clippy::let_and_return, clippy::let_unit_value, clippy::unit_arg)]
                component_view(
                    #[allow(clippy::needless_borrows_for_generic_args)]
                    &Failure,
                    {
                        let mut props = component_props_builder(
                                &Failure,
                            )
                            .error(#[allow(unused_braces)] { error })
                            .retry(
                                #[allow(unused_braces)]
                                {
                                    Callback::new(move |()| refresh_logs())
                                },
                            )
                            .message(
                                #[allow(unused_braces)]
                                {
                                    t(
                                        "日志暂不可用，请重试。",
                                        "Logs are temporarily unavailable. Please retry.",
                                    )
                                },
                            )
                            .build();
                        props
                    },
                )
            },
            IntoRender::into_render({
                move || {
                    data
                        .get()
                        .filter(|_| error.get().is_none())
                        .map(|d| {
                            View::new(
    xcss_web::html::div()
        .child(
            #[allow(unused_braces)]
            {
                xcss_web::html::table()
                    .child((
                        xcss_web::html::thead()
                            .child(
                                #[allow(unused_braces)]
                                {
                                    xcss_web::html::tr()
                                        .child((
                                            xcss_web::html::th()
                                                .child(
                                                    #[allow(unused_braces)]
                                                    {
                                                        IntoRender::into_render({
                                                            t("时间（UTC）", "Time (UTC)")
                                                        })
                                                    },
                                                ),
                                            xcss_web::html::th()
                                                .child(
                                                    #[allow(unused_braces)]
                                                    {
                                                        IntoRender::into_render({
                                                            t("操作", "Action")
                                                        })
                                                    },
                                                ),
                                            xcss_web::html::th()
                                                .child(
                                                    #[allow(unused_braces)]
                                                    {
                                                        IntoRender::into_render({
                                                            t("对象", "Entity")
                                                        })
                                                    },
                                                ),
                                        ))
                                },
                            ),
                        xcss_web::html::tbody()
                            .child(
                                #[allow(unused_braces)]
                                {
                                    IntoRender::into_render({
                                        d.logs
                                            .into_iter()
                                            .map(|l| {
                                                View::new(
    xcss_web::html::tr()
        .child((
            xcss_web::html::td()
                .child(
                    #[allow(unused_braces)]
                    {
                        xcss_web::html::time()
                            .child(
                                #[allow(unused_braces)]
                                {
                                    IntoRender::into_render({
                                        l.occurred_at
                                    })
                                },
                            )
                    },
                ),
            xcss_web::html::td()
                .child((
                    IntoRender::into_render({
                        action_label(&l.action)
                    }),
                    " ",
                    xcss_web::html::code()
                        .child(
                            #[allow(unused_braces)]
                            {
                                IntoRender::into_render({
                                    l.action
                                })
                            },
                        ),
                )),
            xcss_web::html::td()
                .child(
                    #[allow(unused_braces)]
                    {
                        IntoRender::into_render({
                            l.entity_id
                        })
                    },
                ),
        )),
)
                                            })
                                            .collect_view()
                                    })
                                },
                            ),
                    ))
                    .class("xcss-table")
                    .aria_label(
                        ::xcss_web::prelude::IntoAttributeValue::into_attribute_value(
                            t("备份日志记录", "Backup log records"),
                        ),
                    )
            },
        )
        .class("xcss-table-scroll"),
)
                        })
                }
            }),
            {
                #[allow(unreachable_code)] #[allow(unused_mut)]
                #[allow(clippy::let_and_return, clippy::let_unit_value, clippy::unit_arg)]
                component_view(
                    #[allow(clippy::needless_borrows_for_generic_args)]
                    &Pagination,
                    {
                        let mut props = component_props_builder(
                                &Pagination,
                            )
                            .data(#[allow(unused_braces)] { data })
                            .cursor(#[allow(unused_braces)] { cursor })
                            .label(
                                #[allow(unused_braces)]
                                { t("日志分页", "Log pages") },
                            )
                            .build();
                        props
                    },
                )
            },
        ))
        .class("xcss-content-stack")
        .aria_label(
            ::xcss_web::prelude::IntoAttributeValue::into_attribute_value(
                t("备份日志", "Backup logs"),
            ),
        ),
)
}
fn action_label(v: &str) -> String {
    match v {
        "account.create" => t("创建账号", "Create account"),
        "account.password.set" => t("重设密码", "Reset password"),
        "account.login" => t("设备登录", "Device sign-in"),
        "device.instance.delete" => t("删除设备", "Delete device"),
        "device.instance.revoke" => t("撤销设备", "Revoke device"),
        "upload.commit" => t("完成上传", "Complete upload"),
        "upload.superseded" => t("上传已被替代", "Upload superseded"),
        "asset.update" => t("更新媒体", "Update media"),
        "asset.trash" => t("移入回收站", "Move to trash"),
        "asset.restore" => t("恢复媒体", "Restore media"),
        "asset.delete" => t("删除媒体", "Delete media"),
        "album.sync" => t("同步相册", "Sync album"),
        "tag.create" => t("创建标签", "Create tag"),
        "tag.assets.set" => t("设置媒体标签", "Set media tags"),
        "tag.asset.add" => t("添加媒体标签", "Add media tag"),
        "tag.asset.remove" => t("移除媒体标签", "Remove media tag"),
        "resource.deduplicate" => t("复用已有文件", "Reuse existing file"),
        "api_key.create" => t("创建 API 密钥", "Create API key"),
        "api_key.revoke" => t("撤销 API 密钥", "Revoke API key"),
        _ => t("未识别的操作", "Unrecognized action"),
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_quota_rounding() {
        assert_eq!(quota_bytes("0.1"), Some(107374182));
        assert_eq!(quota_bytes(""), None);
        assert_eq!(quota_bytes("-1"), None);
        assert_eq!(quota_bytes("0.00000000001"), None);
    }
    #[test]
    fn real_calendar_dates() {
        assert!(date_validate(&["2024".into(), "2".into(), "29".into()]).is_ok());
        assert_eq!(
            date_validate(&["2023".into(), "2".into(), "29".into()]),
            Err([false, false, true])
        );
    }
    #[test]
    fn labels_and_unzoned_last_seen_preserve_the_original_contract() {
        for (value, expected) in [
            ("active", "Active"),
            ("revoked", "Revoked"),
            ("future_state", "Unknown"),
            ("__proto__", "Unknown"),
        ] {
            assert_eq!(device_status(value), expected);
        }
        for (value, expected) in [
            ("account.password.set", "Reset password"),
            ("asset.trash", "Move to trash"),
            ("future.action", "Unrecognized action"),
            ("constructor", "Unrecognized action"),
        ] {
            assert_eq!(action_label(value), expected);
        }
        assert_eq!(timestamp("2026-10-08 08:00:00"), "Unknown");
        assert_eq!(timestamp("invalid-date"), "Unknown");
        assert_eq!(timestamp(""), "No sign-in yet");
        assert!(has_timezone("2026-10-08T08:00:00Z"));
        assert!(has_timezone("2026-10-08T16:00:00+08:00"));
    }
}
