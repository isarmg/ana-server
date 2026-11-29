use axum::{
    extract::{Request, State},
    http::{HeaderValue, header},
    response::Response,
};

use crate::routes::AppState;

pub(crate) async fn web_page(State(state): State<AppState>, request: Request) -> Response {
    let path = request.uri().path().strip_prefix("/admin").unwrap_or("");
    let mut response = if let Some(directory) = state.web_directory.as_deref() {
        directory
            .response(path, request.method(), request.headers())
            .map(axum::body::Body::from)
    } else {
        crate::web_assets::response(path, request.method(), request.headers())
    };
    if path.is_empty() || path == "/" {
        secure_page(&mut response);
    }
    response
}

fn secure_page(response: &mut Response) {
    response.headers_mut().insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("same-origin"),
    );
    response.headers_mut().insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static(
            "default-src 'self'; style-src 'self'; script-src 'self'; connect-src 'self'; img-src 'self' data: blob:; font-src 'self'; object-src 'none'; base-uri 'none'; form-action 'self'; frame-ancestors 'none'",
    ));
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::{HeaderMap, Method};

    fn embedded_stylesheet() -> &'static str {
        let index = crate::web_assets::ASSETS
            .iter()
            .find(|asset| asset.path == "index.html")
            .expect("embedded administrator index");
        let html = std::str::from_utf8(index.bytes).unwrap();
        let stylesheet = html
            .split("<link")
            .find(|link| link.contains("rel=\"stylesheet\""))
            .expect("administrator stylesheet link");
        let url = stylesheet
            .split("href=\"")
            .nth(1)
            .unwrap()
            .split('"')
            .next()
            .unwrap();
        let path = url.strip_prefix("/admin/").expect("same-origin admin URL");
        let asset = crate::web_assets::ASSETS
            .iter()
            .find(|asset| asset.path == path)
            .expect("stylesheet referenced by the actual index is embedded");
        std::str::from_utf8(asset.bytes).unwrap()
    }

    #[test]
    fn embedded_fonts_and_licenses_are_the_verified_release_bytes() {
        crate::web_assets::verify().unwrap();
        let index = crate::web_assets::ASSETS
            .iter()
            .find(|asset| asset.path == "index.html")
            .unwrap();
        let html = std::str::from_utf8(index.bytes).unwrap();
        let font_paths = html
            .split("href=\"")
            .skip(1)
            .filter_map(|attribute| attribute.split('"').next())
            .filter(|url| url.ends_with(".woff2"))
            .map(|url| url.strip_prefix("/admin/").expect("same-origin font URL"))
            .collect::<std::collections::BTreeSet<_>>();
        assert_eq!(font_paths.len(), 2, "regular and bold fonts are preloaded");
        let css = embedded_stylesheet();
        let css_font_paths = css
            .split("url(")
            .skip(1)
            .filter_map(|value| value.split(')').next())
            .map(|url| url.trim().trim_matches(['\'', '"']))
            .filter(|url| url.ends_with(".woff2"))
            .map(|url| url.strip_prefix("/admin/").expect("same-origin font URL"))
            .collect::<std::collections::BTreeSet<_>>();
        assert_eq!(css_font_paths, font_paths);
        for path in &font_paths {
            assert!(
                crate::web_assets::ASSETS
                    .iter()
                    .any(|asset| asset.path == *path),
                "font referenced by the actual index and CSS must be embedded: {path}"
            );
        }
        let script = html
            .split("src=\"")
            .skip(1)
            .filter_map(|attribute| attribute.split('"').next())
            .find(|url| url.ends_with(".js"))
            .expect("administrator entry script");
        let script = script
            .strip_prefix("/admin/")
            .expect("same-origin script URL");
        assert!(
            crate::web_assets::ASSETS
                .iter()
                .any(|asset| asset.path == script)
        );
        for asset in crate::web_assets::ASSETS {
            let path = asset.path;
            let bytes = asset.bytes;
            if !path.ends_with(".woff2") && !path.ends_with(".txt") {
                continue;
            }
            if path.ends_with(".woff2") {
                assert!(font_paths.contains(path));
                assert!(bytes.starts_with(b"wOF2"));
            } else {
                let license = std::str::from_utf8(bytes).unwrap();
                match path.rsplit('/').next().unwrap() {
                    "OFL.txt" | "NORMAL-LICENSE.txt" | "CJK-LICENSE.txt" => {
                        assert!(license.contains("SIL OPEN FONT LICENSE"));
                    }
                    "LICENSE-xcss-Apache-2.0.txt" => {
                        assert!(license.contains("Apache License"));
                        assert!(license.contains("Version 2.0, January 2004"));
                    }
                    _ => panic!("unreviewed embedded license: {path}"),
                }
            }
        }
    }

    #[test]
    fn administrator_page_cannot_execute_inline_or_external_scripts() {
        let mut response =
            crate::web_assets::response("index.html", &Method::GET, &HeaderMap::new());
        secure_page(&mut response);
        let policy = response.headers()[header::CONTENT_SECURITY_POLICY]
            .to_str()
            .unwrap();
        assert_eq!(
            policy.split(';').map(str::trim).collect::<Vec<_>>(),
            [
                "default-src 'self'",
                "style-src 'self'",
                "script-src 'self'",
                "connect-src 'self'",
                "img-src 'self' data: blob:",
                "font-src 'self'",
                "object-src 'none'",
                "base-uri 'none'",
                "form-action 'self'",
                "frame-ancestors 'none'",
            ]
        );
        assert_eq!(
            response.headers()[header::X_CONTENT_TYPE_OPTIONS],
            "nosniff"
        );
    }
}
