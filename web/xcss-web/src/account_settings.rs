use serde_json::json;
use wasm_bindgen::JsCast;
use xcss_web::{
    component::{component_props_builder, component_view},
    ev, html,
    prelude::*,
};

use crate::{
    common::{Failure, enc, field, form, mutation, mutation_typed, navigate, t},
    models::User,
};

pub(super) fn create_account(revision: RwSignal<u64>) -> impl IntoView {
    credentials_form(None, revision)
}

pub(super) fn set_account_password(user: Signal<User>, revision: RwSignal<u64>) -> impl IntoView {
    move || credentials_form(Some(user.get()), revision)
}

fn credentials_form(account: Option<User>, revision: RwSignal<u64>) -> impl IntoView {
    let busy = RwSignal::new(false);
    let error = RwSignal::new(None::<xcss_web::api::ApiError>);
    let creating = account.is_none();
    let title = match account.as_ref() {
        None => t("新建备份账号", "Create backup account"),
        Some(_) => t("重设账号密码", "Reset account password"),
    };
    let username = account.as_ref().map_or("", |user| user.username.as_str());
    let username = html::label().class("xcss-form-field").child((
        t("用户名", "Username"),
        html::input()
            .class("xcss-input")
            .name("username")
            .value(username.to_owned())
            .autocomplete("username")
            .required(true)
            .minlength("3")
            .maxlength("64")
            .pattern("[A-Za-z0-9_.\\-]+"),
    ));
    let display_name = creating.then(|| {
        html::label().class("xcss-form-field").child((
            t("显示名称", "Display name"),
            html::input()
                .class("xcss-input")
                .name("display_name")
                .required(true)
                .maxlength("32"),
        ))
    });
    let password = html::label().class("xcss-form-field").child((
        t("密码（至少 12 字节）", "Password (at least 12 bytes)"),
        html::input()
            .class("xcss-input")
            .r#type("password")
            .name("password")
            .autocomplete("new-password")
            .required(true)
            .maxlength("1024"),
    ));

    html::section()
        .class("xcss-content-panel xcss-content-stack")
        .child((
            html::h2().child(title),
            account.as_ref().map(|_| {
                html::p().child(t(
                    "重设密码后，设备需重新登录，现有 API 密钥会失效。",
                    "Resetting the password signs devices out and revokes existing API keys.",
                ))
            }),
            html::form()
                .class("xcss-content-stack")
                .child((
                    username,
                    display_name,
                    password,
                    component_view(
                        Failure,
                        component_props_builder(&Failure)
                            .error(error)
                            .message(t(
                                "未能保存账号，请检查用户名和密码后重试。",
                                "Unable to save the account. Check the username and password and try again.",
                            ))
                            .build(),
                    ),
                    html::button()
                        .class("xcss-button")
                        .r#type("submit")
                        .disabled(move || busy.get())
                        .child(if creating {
                            t("创建账号", "Create account")
                        } else {
                            t("保存密码", "Save password")
                        }),
                ))
                .on(ev::submit, move |event| {
                    event.prevent_default();
                    let values = form(&event);
                    let username = field(&values, "username");
                    let password = field(&values, "password");
                    if let Some(user) = account.as_ref() {
                        let element = event.target().and_then(|target| {
                            target.dyn_into::<web_sys::HtmlFormElement>().ok()
                        });
                        mutation(
                            format!("/api/v1/admin/users/{}/password", enc(&user.id)),
                            "PUT",
                            Some(json!({"username": username, "password": password})),
                            busy,
                            error,
                            move |_| {
                                if let Some(element) = element {
                                    element.reset();
                                }
                                revision.update(|value| *value += 1);
                                xcss_web::components::notify(t("密码已保存", "Password saved"));
                            },
                        );
                    } else {
                        let display_name = field(&values, "display_name");
                        mutation_typed(
                            "/api/v1/admin/users".into(),
                            "POST",
                            Some(json!({"username": username, "password": password, "display_name": display_name})),
                            busy,
                            error,
                            move |user: User| {
                                navigate(&format!("details/{}", enc(&user.id)));
                                revision.update(|value| *value += 1);
                                xcss_web::components::notify(t("账号已创建", "Account created"));
                            },
                        );
                    }
                }),
        ))
}
