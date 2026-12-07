//! Git 호스트(GitHub, GitLab, Bitbucket)의 REST API.
//! 저장소를 받고 올리는 일은 git 이 한다(`gitcmd.rs`). 여기서는 git 이 못 하는 것만 한다:
//! 토큰의 계정 확인, 볼 수 있는 저장소 목록, 병합 요청(풀 리퀘스트) 만들기.

use std::time::Duration;

use base64::{Engine, engine::general_purpose::STANDARD};
use feedev_core::RemoteRepoSummary;
use reqwest::{Method, StatusCode};
use serde_json::{Value, json};

use crate::error::{AppError, AppResult};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Provider {
    GitHub,
    GitLab,
    Bitbucket,
}

impl Provider {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "github" => Some(Self::GitHub),
            "gitlab" => Some(Self::GitLab),
            "bitbucket" => Some(Self::Bitbucket),
            _ => None,
        }
    }

    /// 호스트 주소에서 REST API 자리를 정한다. 직접 운영하는 Bitbucket(Data Center)은 API가 달라 여기서 정하지 못한다.
    pub fn default_api(self, base_url: &str) -> Option<String> {
        match (self, base_url) {
            (Self::GitHub, "https://github.com") => Some("https://api.github.com".into()),
            (Self::GitHub, base) => Some(format!("{base}/api/v3")),
            (Self::GitLab, base) => Some(format!("{base}/api/v4")),
            (Self::Bitbucket, "https://bitbucket.org") => Some("https://api.bitbucket.org/2.0".into()),
            (Self::Bitbucket, _) => None,
        }
    }

    /// 병합 요청을 이 호스트에서 부르는 말
    pub fn change_word(self) -> &'static str {
        match self {
            Self::GitLab => "병합 요청",
            _ => "풀 리퀘스트",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Host {
    pub provider: Provider,
    pub base_url: String,
    pub api_url: String,
}

#[derive(Clone)]
pub struct Cred {
    /// Bitbucket의 API 토큰일 때만 쓴다(Atlassian 계정 이메일)
    pub username: String,
    pub token: String,
}

pub struct ChangeRequest {
    pub number: String,
    pub url: String,
}

/// 만들 병합 요청: `source` 가지를 `target` 가지에 합치자는 것
pub struct NewChange<'a> {
    pub repo: &'a str,
    pub source: &'a str,
    pub target: &'a str,
    pub title: &'a str,
    pub body: &'a str,
}

/// 목록의 한 저장소가 비공개인지 읽는 방법(호스트마다 칸이 다르다)
type IsPrivate = fn(&Value) -> bool;

/// 호스트가 요청을 받지 않았을 때. `status` 가 0이면 붙지 못한 것이다
pub struct HostFailure {
    pub status: u16,
    pub error: AppError,
}

impl From<HostFailure> for AppError {
    fn from(failure: HostFailure) -> Self {
        failure.error
    }
}

impl Host {
    /// git 이 받고 올리는 주소. 호스트 주소와 저장소 경로로만 만든다(사용자가 준 주소를 그대로 쓰지 않는다).
    pub fn clone_url(&self, path: &str) -> String {
        format!("{}/{}.git", self.base_url, path)
    }
    pub fn web_url(&self, path: &str) -> String {
        format!("{}/{}", self.base_url, path)
    }
    pub fn allows_plain_http(&self) -> bool {
        self.base_url.starts_with("http://")
    }

    /// git 이 HTTPS로 붙을 때 쓰는 사용자 이름. 호스트마다 토큰을 받는 정해진 이름이 있다.
    pub fn git_username(&self, cred: &Cred) -> &'static str {
        match self.provider {
            Provider::GitHub => "x-access-token",
            Provider::GitLab => "oauth2",
            // API 토큰은 x-bitbucket-api-token-auth, 저장소·프로젝트·작업공간 접근 토큰은 x-token-auth
            Provider::Bitbucket if !cred.username.is_empty() => "x-bitbucket-api-token-auth",
            Provider::Bitbucket => "x-token-auth",
        }
    }
}

/// `소유자/이름` 꼴로 다듬는다. 저장소 주소를 통째로 붙여 넣은 것도 받는다(이 호스트의 주소일 때만).
pub fn clean_repo_path(host: &Host, input: &str) -> AppResult<String> {
    let bad = || AppError::bad("저장소는 '소유자/이름' 꼴로 적으십시오. 예: acme/design");
    let mut path = input.trim();
    if let Some(rest) = path.strip_prefix(&host.base_url) {
        path = rest;
    } else if path.contains("://") || path.starts_with("git@") {
        return Err(AppError::bad("이 연결의 호스트에 있는 저장소만 넣을 수 있습니다"));
    }
    let path = path.trim_matches('/').trim_end_matches(".git").trim_end_matches('/');
    let segments: Vec<&str> = path.split('/').collect();
    let ok_segment = |s: &&str| !s.is_empty() && s.len() <= 100 && !s.starts_with(['-', '.']) && !s.ends_with('.') && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'));
    // GitLab은 묶음 아래에 묶음을 둘 수 있어 조각이 더 많다
    let max = if host.provider == Provider::GitLab { 20 } else { 2 };
    if segments.len() < 2 || segments.len() > max || !segments.iter().all(ok_segment) {
        return Err(bad());
    }
    Ok(path.to_string())
}

fn enc(value: &str) -> String {
    value.bytes().map(|b| if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

fn text<'a>(v: &'a Value, path: &[&str]) -> &'a str {
    path.iter().try_fold(v, |v, key| v.get(key)).and_then(Value::as_str).unwrap_or("")
}

#[derive(Clone)]
pub struct HostClient {
    http: reqwest::Client,
}

impl HostClient {
    pub fn new() -> anyhow::Result<Self> {
        let http = reqwest::Client::builder()
            .user_agent("feedev-server")
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(30))
            // 다른 주소로 넘기는 답을 따라가지 않는다(토큰을 다른 곳에 보내지 않게)
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        Ok(Self { http })
    }

    async fn call(&self, host: &Host, cred: &Cred, method: Method, path: &str, body: Option<Value>) -> Result<Value, HostFailure> {
        let unreachable = |message: &str| HostFailure { status: 0, error: AppError::new(StatusCode::BAD_GATEWAY, message) };
        let mut req = self.http.request(method, format!("{}{path}", host.api_url));
        req = match host.provider {
            Provider::GitHub => req.header("accept", "application/vnd.github+json").header("x-github-api-version", "2022-11-28"),
            _ => req.header("accept", "application/json"),
        };
        if !cred.token.is_empty() {
            req = match host.provider {
                // Bitbucket의 API 토큰은 계정 이메일과 함께 Basic 으로 보낸다. 접근 토큰은 Bearer
                Provider::Bitbucket if !cred.username.is_empty() => req.header("authorization", format!("Basic {}", STANDARD.encode(format!("{}:{}", cred.username, cred.token)))),
                _ => req.header("authorization", format!("Bearer {}", cred.token)),
            };
        }
        if let Some(body) = body {
            req = req.json(&body);
        }
        let res = req.send().await.map_err(|_| unreachable("Git 호스트에 붙지 못했습니다. 호스트 주소와 연결을 확인하십시오"))?;
        let status = res.status();
        let bytes = res.bytes().await.map_err(|_| unreachable("Git 호스트의 답을 받지 못했습니다"))?;
        let value: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        if status.is_success() {
            return Ok(value);
        }
        // 호스트가 준 까닭을 한 줄로 줄여 붙인다(토큰은 답에 들어 있지 않다)
        let reason = [text(&value, &["message"]), text(&value, &["error", "message"]), text(&value, &["error"])].into_iter().find(|m| !m.is_empty()).unwrap_or("");
        let reason: String = reason.chars().filter(|c| !c.is_control()).take(160).collect();
        let tail = if reason.is_empty() { String::new() } else { format!(" ({reason})") };
        let error = match status {
            StatusCode::UNAUTHORIZED => AppError::bad(format!("토큰이 맞지 않거나 만료되었습니다{tail}")),
            StatusCode::FORBIDDEN => AppError::bad(format!("토큰에 이 일을 할 권한이 없습니다{tail}")),
            StatusCode::NOT_FOUND => AppError::bad(format!("저장소를 찾지 못했습니다. 경로와 토큰의 접근 범위를 확인하십시오{tail}")),
            s if s.is_redirection() => AppError::bad("저장소의 주소가 바뀌었습니다. 새 경로로 다시 넣으십시오"),
            _ => AppError::new(StatusCode::BAD_GATEWAY, format!("Git 호스트가 요청을 받지 않았습니다({}){tail}", status.as_u16())),
        };
        Err(HostFailure { status: status.as_u16(), error })
    }

    /// 토큰의 계정 이름. 토큰이 틀렸으면 오류다.
    /// 토큰은 맞지만 계정을 알려 줄 권한이 없으면 `None` 이다(저장소만 읽는 토큰, 저장소에 묶인 토큰). 그런 토큰도 받고 올리는 데는 쓸 수 있다.
    pub async fn account(&self, host: &Host, cred: &Cred) -> AppResult<Option<String>> {
        match self.call(host, cred, Method::GET, "/user", None).await {
            Ok(v) => {
                let name = match host.provider {
                    Provider::GitHub => text(&v, &["login"]),
                    Provider::GitLab => text(&v, &["username"]),
                    Provider::Bitbucket => [text(&v, &["username"]), text(&v, &["display_name"]), text(&v, &["nickname"])].into_iter().find(|s| !s.is_empty()).unwrap_or(""),
                };
                Ok((!name.is_empty()).then(|| name.chars().take(100).collect()))
            }
            // 저장소를 넣을 때 git 으로 접근을 다시 확인한다
            Err(failure) if failure.status == 403 => Ok(None),
            Err(failure) => Err(failure.error),
        }
    }

    /// 이 토큰으로 볼 수 있는 저장소. 최근에 바뀐 것부터 100개까지
    pub async fn repos(&self, host: &Host, cred: &Cred) -> AppResult<Vec<RemoteRepoSummary>> {
        let (path, list_key, name_key, private): (&str, Option<&str>, &str, IsPrivate) = match host.provider {
            Provider::GitHub => ("/user/repos?per_page=100&sort=pushed", None, "full_name", |v| v["private"].as_bool().unwrap_or(true)),
            Provider::GitLab => ("/projects?membership=true&per_page=100&order_by=last_activity_at", None, "path_with_namespace", |v| v["visibility"].as_str() != Some("public")),
            Provider::Bitbucket => ("/repositories?role=member&pagelen=100&sort=-updated_on", Some("values"), "full_name", |v| v["is_private"].as_bool().unwrap_or(true)),
        };
        let v = self.call(host, cred, Method::GET, path, None).await?;
        let list = match list_key {
            Some(key) => v.get(key).and_then(Value::as_array),
            None => v.as_array(),
        };
        Ok(list.map(|items| items.iter().filter_map(|r| Some(RemoteRepoSummary { path: r.get(name_key)?.as_str()?.to_string(), private: private(r) })).collect()).unwrap_or_default())
    }

    /// 병합 요청(풀 리퀘스트)을 만든다.
    pub async fn create_change(&self, host: &Host, cred: &Cred, change: &NewChange<'_>) -> AppResult<ChangeRequest> {
        let NewChange { repo, source, target, title, body } = *change;
        let (path, payload, number_key, url_path): (String, Value, &str, &[&str]) = match host.provider {
            Provider::GitHub => (format!("/repos/{repo}/pulls"), json!({ "title": title, "head": source, "base": target, "body": body }), "number", &["html_url"]),
            Provider::GitLab => (format!("/projects/{}/merge_requests", enc(repo)), json!({ "source_branch": source, "target_branch": target, "title": title, "description": body, "remove_source_branch": true }), "iid", &["web_url"]),
            Provider::Bitbucket => (
                format!("/repositories/{repo}/pullrequests"),
                json!({ "title": title, "description": body, "source": { "branch": { "name": source } }, "destination": { "branch": { "name": target } }, "close_source_branch": true }),
                "id",
                &["links", "html", "href"],
            ),
        };
        let v = self.call(host, cred, Method::POST, &path, Some(payload)).await?;
        let url = text(&v, url_path);
        // 받은 주소가 이 호스트의 것일 때만 쓴다(앱이 이 주소를 브라우저로 연다)
        let url = if url.starts_with(&format!("{}/", host.base_url)) { url.to_string() } else { String::new() };
        let number = v.get(number_key).map(|n| n.to_string().trim_matches('"').to_string()).unwrap_or_default();
        if url.is_empty() && number.is_empty() {
            return Err(AppError::new(StatusCode::BAD_GATEWAY, unconfirmed_change(host.provider)));
        }
        Ok(ChangeRequest { number, url })
    }
}

/// 병합 요청을 만들었는지 호스트의 답으로 알 수 없을 때의 글. 조사는 호스트가 부르는 말의 받침을 따른다('병합 요청을', '풀 리퀘스트를')
fn unconfirmed_change(provider: Provider) -> String {
    format!("{} 만들었는지 확인하지 못했습니다. 호스트에서 확인하십시오", crate::gitapi::object_word(provider.change_word()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host(provider: Provider, base: &str) -> Host {
        Host { provider, base_url: base.into(), api_url: provider.default_api(base).unwrap_or_default() }
    }

    #[test]
    fn api_address_follows_the_host() {
        assert_eq!(Provider::GitHub.default_api("https://github.com").unwrap(), "https://api.github.com");
        assert_eq!(Provider::GitHub.default_api("https://git.corp.example").unwrap(), "https://git.corp.example/api/v3");
        assert_eq!(Provider::GitLab.default_api("https://gitlab.com").unwrap(), "https://gitlab.com/api/v4");
        assert_eq!(Provider::Bitbucket.default_api("https://bitbucket.org").unwrap(), "https://api.bitbucket.org/2.0");
        assert!(Provider::Bitbucket.default_api("https://bitbucket.corp.example").is_none());
    }

    #[test]
    fn repo_path_is_cleaned_and_bound_to_the_host() {
        let gitlab = host(Provider::GitLab, "https://gitlab.com");
        assert_eq!(clean_repo_path(&gitlab, " acme.io/design-review ").unwrap(), "acme.io/design-review");
        assert_eq!(clean_repo_path(&gitlab, "https://gitlab.com/acme.io/design-review.git").unwrap(), "acme.io/design-review");
        assert_eq!(clean_repo_path(&gitlab, "group/sub/project").unwrap(), "group/sub/project");
        // 다른 호스트의 주소, 위 폴더, 선택지처럼 보이는 조각은 받지 않는다
        assert!(clean_repo_path(&gitlab, "https://evil.example/a/b").is_err());
        assert!(clean_repo_path(&gitlab, "git@gitlab.com:a/b.git").is_err());
        assert!(clean_repo_path(&gitlab, "a/../b").is_err());
        assert!(clean_repo_path(&gitlab, "a/-b").is_err());
        assert!(clean_repo_path(&gitlab, "only-one").is_err());
        assert!(clean_repo_path(&gitlab, "a/b?x=1").is_err());
        let github = host(Provider::GitHub, "https://github.com");
        assert!(clean_repo_path(&github, "a/b/c").is_err());
        assert_eq!(github.clone_url("octocat/Hello-World"), "https://github.com/octocat/Hello-World.git");
    }

    /// 만들었는지 모를 때의 글도 조사가 맞다(GitHub·Bitbucket 은 '풀 리퀘스트를', GitLab 은 '병합 요청을')
    #[test]
    fn unconfirmed_change_text_uses_the_right_particle() {
        assert_eq!(unconfirmed_change(Provider::GitHub), "풀 리퀘스트를 만들었는지 확인하지 못했습니다. 호스트에서 확인하십시오");
        assert_eq!(unconfirmed_change(Provider::Bitbucket), "풀 리퀘스트를 만들었는지 확인하지 못했습니다. 호스트에서 확인하십시오");
        assert_eq!(unconfirmed_change(Provider::GitLab), "병합 요청을 만들었는지 확인하지 못했습니다. 호스트에서 확인하십시오");
    }

    #[test]
    fn git_user_name_follows_the_token_kind() {
        let token = |username: &str| Cred { username: username.into(), token: "t".into() };
        assert_eq!(host(Provider::GitHub, "https://github.com").git_username(&token("")), "x-access-token");
        assert_eq!(host(Provider::GitLab, "https://gitlab.com").git_username(&token("")), "oauth2");
        let bitbucket = host(Provider::Bitbucket, "https://bitbucket.org");
        assert_eq!(bitbucket.git_username(&token("me@example.com")), "x-bitbucket-api-token-auth");
        assert_eq!(bitbucket.git_username(&token("")), "x-token-auth");
    }
}
