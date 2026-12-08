//! Git 호스트(GitHub, GitLab, Bitbucket)의 REST API.
//! 저장소를 받고 올리는 일은 git 이 한다(`gitcmd.rs`). 여기서는 git 이 못 하는 것만 한다:
//! 토큰의 계정 확인, 볼 수 있는 저장소 목록, 병합 요청(풀 리퀘스트) 만들기와 가지의 열린 병합 요청 찾기.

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
    /// 새로 만들지 않고, 그 가지에 이미 열려 있던 요청(호스트에서 직접 만든 것 등)을 찾은 것
    pub existing: bool,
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

/// 호스트가 돌려준 병합 요청 하나의 번호와 주소. 주소는 이 호스트의 것일 때만 쓴다(앱이 이 주소를 브라우저로 연다). 둘 다 없으면 `None`
fn change_of(host: &Host, v: &Value) -> Option<ChangeRequest> {
    let (number_key, url_path): (&str, &[&str]) = match host.provider {
        Provider::GitHub => ("number", &["html_url"]),
        Provider::GitLab => ("iid", &["web_url"]),
        Provider::Bitbucket => ("id", &["links", "html", "href"]),
    };
    let url = text(v, url_path);
    let url = if url.starts_with(&format!("{}/", host.base_url)) { url.to_string() } else { String::new() };
    let number = match v.get(number_key) {
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::String(n)) => n.trim().to_string(),
        _ => String::new(),
    };
    (!url.is_empty() || !number.is_empty()).then_some(ChangeRequest { number, url, existing: false })
}

/// 그 저장소의 `source` 가지에서 `target` 가지로 가는 열린 병합 요청을 묻는 주소(각 호스트의 공개 문서를 따른다)
fn open_change_path(provider: Provider, repo: &str, source: &str, target: &str) -> String {
    match provider {
        // head 는 '소유자:가지' 꼴이다(같은 저장소의 가지만 본다)
        Provider::GitHub => {
            let owner = repo.split('/').next().unwrap_or(repo);
            format!("/repos/{repo}/pulls?state=open&head={}&base={}", enc(&format!("{owner}:{source}")), enc(target))
        }
        Provider::GitLab => format!("/projects/{}/merge_requests?state=opened&source_branch={}&target_branch={}", enc(repo), enc(source), enc(target)),
        Provider::Bitbucket => format!("/repositories/{repo}/pullrequests?state=OPEN&q={}", enc(&format!("source.branch.name=\"{source}\" AND destination.branch.name=\"{target}\""))),
    }
}

/// 병합 요청 목록에서 `source` → `target` 의 열린 요청을 고른다. 호스트가 거르지 않고 돌려준 것이 섞여도 가지·상태·저장소(다른 사람의 갈래 저장소가 아닌지)를
/// 다시 맞춰 본다
fn open_change_in(host: &Host, list: &Value, repo: &str, source: &str, target: &str) -> Option<ChangeRequest> {
    let items = match host.provider {
        Provider::Bitbucket => list.get("values")?,
        _ => list,
    };
    let owner = repo.split('/').next().unwrap_or(repo);
    let ours = |item: &Value| match host.provider {
        Provider::GitHub => {
            // head.label 은 '소유자:가지' 꼴이고 소유자는 호스트에 등록된 글자다. 소유자 이름은 대소문자를 가리지 않으므로(저장소를 'Acme/design' 으로 넣어도
            // 'acme:가지') 소유자만 그렇게 견주고 가지 이름은 그대로 견준다
            let label = text(item, &["head", "label"]);
            let same_head = label.is_empty() || label.split_once(':').is_some_and(|(who, branch)| who.eq_ignore_ascii_case(owner) && branch == source);
            text(item, &["head", "ref"]) == source && text(item, &["base", "ref"]) == target && matches!(text(item, &["state"]), "" | "open") && same_head
        }
        Provider::GitLab => {
            let same_project = match (item.get("source_project_id"), item.get("target_project_id")) {
                (Some(a), Some(b)) => a == b,
                _ => true,
            };
            text(item, &["source_branch"]) == source && text(item, &["target_branch"]) == target && matches!(text(item, &["state"]), "" | "opened") && same_project
        }
        Provider::Bitbucket => {
            let from = text(item, &["source", "repository", "full_name"]);
            text(item, &["source", "branch", "name"]) == source
                && text(item, &["destination", "branch", "name"]) == target
                && matches!(text(item, &["state"]), "" | "OPEN")
                && (from.is_empty() || from.eq_ignore_ascii_case(repo))
        }
    };
    // 주소가 이 호스트의 것인 요청만 고른다(앱이 그 주소를 연다)
    items.as_array()?.iter().filter(|item| ours(item)).filter_map(|item| change_of(host, item)).find(|found| !found.url.is_empty()).map(|found| ChangeRequest { existing: true, ..found })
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

    /// 병합 요청(풀 리퀘스트)을 만든다. 호스트가 받지 않았거나 만들었는지 답으로 알 수 없으면, 그 가지에서 기준 가지로 가는 열린 요청을 찾아
    /// 그것을 돌려준다(`existing`). 같은 가지에 열린 요청이 이미 있으면(호스트에서 직접 만든 것 등) 호스트가 새로 만들기를 거절하기 때문이다
    /// (GitHub 422, GitLab 409). 찾지 못하면 처음 까닭을 돌려준다. 호스트에 붙지 못했으면 다시 묻지 않는다
    pub async fn create_change(&self, host: &Host, cred: &Cred, change: &NewChange<'_>) -> AppResult<ChangeRequest> {
        let NewChange { repo, source, target, title, body } = *change;
        let (path, payload): (String, Value) = match host.provider {
            Provider::GitHub => (format!("/repos/{repo}/pulls"), json!({ "title": title, "head": source, "base": target, "body": body })),
            Provider::GitLab => (format!("/projects/{}/merge_requests", enc(repo)), json!({ "source_branch": source, "target_branch": target, "title": title, "description": body, "remove_source_branch": true })),
            Provider::Bitbucket => (
                format!("/repositories/{repo}/pullrequests"),
                json!({ "title": title, "description": body, "source": { "branch": { "name": source } }, "destination": { "branch": { "name": target } }, "close_source_branch": true }),
            ),
        };
        // 받았다는 답에 번호도 주소도 없으면 만들었을 수 있다(그때 찾은 요청은 이번에 만든 것으로 본다)
        let (failure, maybe_made) = match self.call(host, cred, Method::POST, &path, Some(payload)).await {
            Ok(v) => match change_of(host, &v) {
                Some(made) => return Ok(made),
                None => (AppError::new(StatusCode::BAD_GATEWAY, unconfirmed_change(host.provider)), true),
            },
            Err(failure) if failure.status == 0 => return Err(failure.error),
            Err(failure) => (failure.error, false),
        };
        match self.find_open_change(host, cred, repo, source, target).await {
            Ok(Some(found)) => Ok(ChangeRequest { existing: !maybe_made, ..found }),
            _ => Err(failure),
        }
    }

    /// 그 저장소의 `source` 가지에서 `target` 가지로 가는 열린 병합 요청(호스트에서 직접 만든 것도). 없으면 `None`
    pub async fn find_open_change(&self, host: &Host, cred: &Cred, repo: &str, source: &str, target: &str) -> AppResult<Option<ChangeRequest>> {
        let v = self.call(host, cred, Method::GET, &open_change_path(host.provider, repo, source, target), None).await?;
        Ok(open_change_in(host, &v, repo, source, target))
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

    /// 가지의 열린 병합 요청은 호스트마다 문서의 거르기(가지·기준 가지·열림)로 묻는다
    #[test]
    fn open_change_lookup_asks_each_host_with_its_documented_filters() {
        assert_eq!(open_change_path(Provider::GitHub, "acme/design", "feedev/work-1", "main"), "/repos/acme/design/pulls?state=open&head=acme%3Afeedev%2Fwork-1&base=main");
        assert_eq!(
            open_change_path(Provider::GitLab, "acme/sub/design", "feedev/work-1", "main"),
            "/projects/acme%2Fsub%2Fdesign/merge_requests?state=opened&source_branch=feedev%2Fwork-1&target_branch=main"
        );
        assert_eq!(
            open_change_path(Provider::Bitbucket, "acme/mono", "feedev/work-1", "main"),
            "/repositories/acme/mono/pullrequests?state=OPEN&q=source.branch.name%3D%22feedev%2Fwork-1%22%20AND%20destination.branch.name%3D%22main%22"
        );
    }

    /// 목록에서 그 가지 → 기준 가지의 열린 요청만 고른다(닫힌 것, 다른 기준 가지, 다른 사람의 갈래 저장소, 이 호스트가 아닌 주소는 고르지 않음)
    #[test]
    fn the_open_change_of_the_branch_is_picked_from_the_list() {
        let github = host(Provider::GitHub, "https://github.com");
        let pr = |n: u32, state: &str, url: &str, label: &str, base: &str| {
            serde_json::json!({ "number": n, "state": state, "html_url": url, "head": { "ref": "feedev/w", "label": label }, "base": { "ref": base } })
        };
        let pulls = serde_json::json!([
            pr(3, "closed", "https://github.com/acme/design/pull/3", "acme:feedev/w", "main"),
            pr(4, "open", "https://github.com/acme/design/pull/4", "acme:feedev/w", "develop"),
            pr(5, "open", "https://github.com/acme/design/pull/5", "fork:feedev/w", "main"),
            pr(6, "open", "https://evil.example/acme/design/pull/6", "acme:feedev/w", "main"),
            pr(7, "open", "https://github.com/acme/design/pull/7", "acme:feedev/w", "main"),
        ]);
        let found = open_change_in(&github, &pulls, "acme/design", "feedev/w", "main").unwrap();
        assert_eq!((found.number.as_str(), found.url.as_str(), found.existing), ("7", "https://github.com/acme/design/pull/7", true));
        assert!(open_change_in(&github, &serde_json::json!([pulls[0], pulls[1], pulls[2], pulls[3]]), "acme/design", "feedev/w", "main").is_none());
        assert!(open_change_in(&github, &serde_json::json!([]), "acme/design", "feedev/w", "main").is_none());
        assert!(open_change_in(&github, &serde_json::json!({ "message": "Not Found" }), "acme/design", "feedev/w", "main").is_none());

        let gitlab = host(Provider::GitLab, "https://gitlab.com");
        let mrs = serde_json::json!([
            { "iid": 8, "state": "opened", "web_url": "https://gitlab.com/acme/sub/design/-/merge_requests/8", "source_branch": "feedev/w", "target_branch": "main", "source_project_id": 9, "target_project_id": 1 },
            { "iid": 2, "state": "opened", "web_url": "https://gitlab.com/acme/sub/design/-/merge_requests/2", "source_branch": "feedev/w", "target_branch": "main", "source_project_id": 1, "target_project_id": 1 },
        ]);
        let found = open_change_in(&gitlab, &mrs, "acme/sub/design", "feedev/w", "main").unwrap();
        assert_eq!((found.number.as_str(), found.url.as_str()), ("2", "https://gitlab.com/acme/sub/design/-/merge_requests/2"), "갈래 저장소(8)는 고르지 않음");

        let bitbucket = host(Provider::Bitbucket, "https://bitbucket.org");
        let prs = serde_json::json!({ "values": [
            { "id": 11, "state": "MERGED", "links": { "html": { "href": "https://bitbucket.org/acme/mono/pull-requests/11" } }, "source": { "branch": { "name": "feedev/w" } }, "destination": { "branch": { "name": "main" } } },
            { "id": 12, "state": "OPEN", "links": { "html": { "href": "https://bitbucket.org/acme/mono/pull-requests/12" } }, "source": { "branch": { "name": "feedev/w" }, "repository": { "full_name": "acme/mono" } }, "destination": { "branch": { "name": "main" } } },
        ] });
        let found = open_change_in(&bitbucket, &prs, "acme/mono", "feedev/w", "main").unwrap();
        assert_eq!((found.number.as_str(), found.url.as_str(), found.existing), ("12", "https://bitbucket.org/acme/mono/pull-requests/12", true));
        assert!(open_change_in(&bitbucket, &prs, "acme/mono", "feedev/other", "main").is_none());
        // 만들기 응답: 번호는 수든 글이든 같게 읽고, 번호도 주소도 없으면 확인하지 못한 것이다
        assert_eq!(change_of(&gitlab, &serde_json::json!({ "iid": "15", "web_url": "https://gitlab.com/a/b/-/merge_requests/15" })).map(|c| (c.number, c.existing)), Some(("15".to_string(), false)));
        assert!(change_of(&gitlab, &serde_json::json!({ "iid": null, "web_url": "https://evil.example/x" })).is_none());
    }

    /// GitHub 저장소를 소유자 대소문자가 다르게 넣어도('Acme/design') 응답의 head.label('acme:가지')로 그 가지의 열린 요청을 고른다.
    /// 다른 사람의 갈래 저장소에서 같은 이름의 가지로 연 요청과 가지 이름의 대소문자가 다른 요청은 고르지 않는다
    #[test]
    fn the_open_change_is_picked_even_if_the_owner_was_typed_in_another_case() {
        let github = host(Provider::GitHub, "https://github.com");
        let pr = |n: u32, label: &str, branch: &str| {
            serde_json::json!({ "number": n, "state": "open", "html_url": format!("https://github.com/acme/design/pull/{n}"), "head": { "ref": branch, "label": label }, "base": { "ref": "main" } })
        };
        // 22 는 head.label 의 가지 이름만 대소문자가 다르다(가지 이름은 대소문자를 가린다)
        let pulls = serde_json::json!([pr(21, "someone:feedev/work-x", "feedev/work-x"), pr(22, "acme:feedev/WORK-X", "feedev/work-x"), pr(23, "acme:feedev/work-x", "feedev/work-x")]);
        let found = open_change_in(&github, &pulls, "Acme/design", "feedev/work-x", "main").unwrap();
        assert_eq!((found.number.as_str(), found.url.as_str(), found.existing), ("23", "https://github.com/acme/design/pull/23", true));
        // 반대로 저장소를 소문자로 넣고 호스트에 대문자로 등록된 소유자도 같다
        let upper = serde_json::json!([pr(24, "ACME:feedev/work-x", "feedev/work-x")]);
        assert_eq!(open_change_in(&github, &upper, "acme/design", "feedev/work-x", "main").map(|c| c.number), Some("24".to_string()));
        // 갈래 저장소의 요청과 가지 이름이 다른 요청만 있으면 찾지 못한다
        assert!(open_change_in(&github, &serde_json::json!([pulls[0], pulls[1]]), "Acme/design", "feedev/work-x", "main").is_none());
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
