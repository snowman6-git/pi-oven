//! Probing an OpenAI-compatible `/models` endpoint (`POST /api/models/probe`).
//! Passes the API key on curl's stdin so it never appears in a process list, and only reuses
//! a provider's stored key when the target URL matches the saved provider's origin.

use std::{process::Stdio, time::Duration};

use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::Command,
};

use super::{check_url, read};
use crate::api::fail;

const MAX_PROBE_BYTES: u64 = 2_000_000;

fn url_origin(u: &str) -> Option<(String, String)> {
    let (scheme, rest) = u.trim().split_once("://")?;
    let scheme = scheme.to_ascii_lowercase();
    if scheme != "http" && scheme != "https" {
        return None;
    }
    let authority = rest.split(['/', '?', '#']).next()?.trim();
    if authority.is_empty() || authority.contains('@') {
        return None;
    }
    let authority = authority.to_ascii_lowercase();
    let normalized = match (scheme.as_str(), authority.strip_suffix(":80"), authority.strip_suffix(":443")) {
        ("http", Some(h), _) => h.to_owned(),
        ("https", _, Some(h)) => h.to_owned(),
        _ => authority,
    };
    Some((scheme, normalized))
}

#[derive(Deserialize)]
pub struct Probe {
    #[serde(rename = "baseUrl")]
    base_url: String,
    #[serde(rename = "apiKey")]
    api_key: Option<String>,
    /// Which provider's saved key to use when none is typed here.
    provider: Option<String>,
}

/// Asks the endpoint what it serves (`GET {baseUrl}/models`, the OpenAI-style listing most servers offer). It goes
/// through `curl` with the key on its stdin, so the key never shows up in a process list.
pub async fn probe(Json(req): Json<Probe>) -> Response {
    let url = req.base_url.trim().trim_end_matches('/').to_owned();
    if let Err((c, m)) = check_url(&url) {
        return fail(c, m);
    }
    let mut key = req.api_key.filter(|k| !k.is_empty());
    if key.is_none() {
        if let Some(name) = req.provider.clone() {
            let url_check = url.clone();
            key = tokio::task::spawn_blocking(move || {
                let doc = read().ok()?;
                let same_origin = doc["providers"][name.as_str()]["baseUrl"]
                    .as_str()
                    .and_then(url_origin)
                    .is_some_and(|saved| url_origin(&url_check).as_ref() == Some(&saved));
                if !same_origin {
                    return None;
                }
                doc["providers"][name.as_str()]["apiKey"]
                    .as_str()
                    .filter(|k| !k.starts_with('!'))
                    .map(|k| k.strip_prefix('$').map_or_else(|| k.to_owned(), |v| std::env::var(v).unwrap_or_default()))
                    .filter(|k| !k.is_empty())
            })
            .await
            .ok()
            .flatten();
        }
    }
    let q = |s: &str| s.replace('\\', "\\\\").replace('"', "\\\"");
    if url.chars().any(|c| c == '"' || c == '\\')
        || key.as_deref().is_some_and(|k| k.chars().any(|c| c.is_control()))
    {
        return fail(
            StatusCode::BAD_REQUEST,
            tr!(
                "주소나 키에 쓸 수 없는 문자가 있습니다.",
                "The address or key has a character that cannot be used."
            ),
        );
    }
    let mut cfg = format!("url = \"{}/models\"\n", q(&url));
    if let Some(k) = &key {
        cfg.push_str(&format!("header = \"Authorization: Bearer {}\"\n", q(k)));
    }
    let run = async {
        let mut child = Command::new("curl")
            .args([
                "-sS",
                "-m",
                "8",
                "--max-filesize",
                "2000000",
                "-K",
                "-",
                "-w",
                "\n%{http_code}",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|_| {
                tr!(
                    "curl을 실행할 수 없습니다. curl을 설치하거나 모델 ID를 직접 입력하세요.",
                    "Cannot run curl. Install curl or type the model ID yourself."
                )
                .to_string()
            })?;
        let stdin = child.stdin.take().ok_or_else(|| tr!("curl에 연결하지 못했습니다.", "Could not talk to curl.").to_string())?;
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let collect = async {
            let mut stdin = stdin;
            stdin.write_all(cfg.as_bytes()).await.map_err(|e| e.to_string())?;
            drop(stdin);
            let read_out = async {
                let mut buf = Vec::new();
                if let Some(p) = stdout {
                    let _ = p.take(MAX_PROBE_BYTES + 1).read_to_end(&mut buf).await;
                }
                buf
            };
            let read_err = async {
                let mut buf = Vec::new();
                if let Some(p) = stderr {
                    let _ = p.take(8192).read_to_end(&mut buf).await;
                }
                buf
            };
            let (out_b, err_b) = tokio::join!(read_out, read_err);
            if out_b.len() as u64 > MAX_PROBE_BYTES {
                let _ = child.kill().await;
                return Err(tr!("응답이 너무 큽니다.", "The response is too large.").to_string());
            }
            let status = child.wait().await.map_err(|e| e.to_string())?;
            Ok::<_, String>((status, out_b, err_b))
        };
        let (status, out_b, err_b) = tokio::time::timeout(Duration::from_secs(12), collect)
            .await
            .map_err(|_| tr!("응답이 없습니다.", "No answer.").to_string())??;
        if !status.success() {
            let why = String::from_utf8_lossy(&err_b);
            return Err(tr!(
                format!("연결하지 못했습니다: {}", why.trim().trim_start_matches("curl: ")),
                format!("Could not connect: {}", why.trim().trim_start_matches("curl: "))
            ));
        }
        Ok(String::from_utf8_lossy(&out_b).into_owned())
    };
    let body = match run.await {
        Ok(b) => b,
        Err(e) => return fail(StatusCode::BAD_GATEWAY, e),
    };
    let (text, code) = body.rsplit_once('\n').unwrap_or((&body, ""));
    if code.trim() != "200" {
        let hint = if code.trim() == "401" || code.trim() == "403" {
            tr!(" (키를 확인하세요)", " (check the key)")
        } else {
            ""
        };
        return fail(
            StatusCode::BAD_GATEWAY,
            tr!(
                format!("서버가 {}로 답했습니다{hint}.", code.trim()),
                format!("The server answered {}{hint}.", code.trim())
            ),
        );
    }
    let Ok(v) = serde_json::from_str::<Value>(text) else {
        return fail(
            StatusCode::BAD_GATEWAY,
            tr!(
                "모델 목록 형식이 아닙니다(JSON이 아님). 모델 ID를 직접 입력하세요.",
                "That is not a model list (not JSON). Type the model ID yourself."
            ),
        );
    };
    // OpenAI style {"data":[{"id":..}]}, or a bare list, or {"models":[..]}
    let list = v["data"]
        .as_array()
        .or_else(|| v["models"].as_array())
        .or_else(|| v.as_array());
    let ids: Vec<String> = list
        .map(|a| {
            a.iter()
                .filter_map(|m| {
                    m["id"]
                        .as_str()
                        .or_else(|| m["name"].as_str())
                        .or_else(|| m.as_str())
                        .map(str::to_owned)
                })
                .take(500)
                .collect()
        })
        .unwrap_or_default();
    Json(json!({ "ids": ids })).into_response()
}

#[cfg(test)]
mod tests {
    use super::url_origin;

    #[test]
    fn url_origin_matches_same_origin_and_rejects_others() {
        assert_eq!(
            url_origin("https://api.example.com/v1/models"),
            Some(("https".to_owned(), "api.example.com".to_owned()))
        );
        assert_eq!(
            url_origin("HTTPS://API.Example.com:8443/v1"),
            Some(("https".to_owned(), "api.example.com:8443".to_owned()))
        );
        assert_ne!(
            url_origin("https://api.example.com/v1"),
            url_origin("https://evil.example.com/v1")
        );
        assert_ne!(
            url_origin("https://api.example.com/v1"),
            url_origin("http://api.example.com/v1")
        );
        assert_eq!(url_origin("ftp://api.example.com/v1"), None);
        assert_eq!(url_origin("https:///no-host"), None);
    }
}
