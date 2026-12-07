//! 저장소를 받고 올리는 일. 이 컴퓨터의 `git` 을 따로 띄워서 한다.
//!
//! 지키는 것
//! - 토큰은 주소, 설정 파일, 명령 줄에 적지 않는다. 띄운 git 의 환경 변수로만 넘기고, git 이 물을 때 그 값을 돌려준다.
//! - 서버를 돌리는 계정의 git 설정을 쓰지 않는다(빈 HOME, 시스템·전역 설정 끔). 그 계정의 자격 증명 저장소에 토큰이 들어가지 않고,
//!   거기 있던 자격 증명이 여기로 새지도 않는다.
//! - 받은 저장소는 남의 것이다. 훅을 돌리지 않고, 하위 모듈을 따라가지 않고, https 밖의 전송 수단을 쓰지 않는다.
//!   심볼릭 링크는 링크로 만들지 않고 보통 파일로 풀어 놓는다(저장소 안의 링크가 서버의 다른 파일을 가리키지 못하게).

use std::{
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};

use anyhow::{Context, Result};
use tokio::{io::AsyncWriteExt, process::Command};

/// git 이 자격 증명을 물을 때 돌리는 조각. 값은 환경 변수에서 읽는다.
const CREDENTIAL_HELPER: &str = r#"credential.helper=!f() { test "$1" = get && printf 'username=%s\npassword=%s\n' "$FEEDEV_GIT_USER" "$FEEDEV_GIT_PASS"; }; f"#;

#[cfg(windows)]
const NULL_FILE: &str = "NUL";
#[cfg(not(windows))]
const NULL_FILE: &str = "/dev/null";

const LOCAL: Duration = Duration::from_secs(60);
const LIST: Duration = Duration::from_secs(40);
const FETCH: Duration = Duration::from_secs(15 * 60);
const PUSH: Duration = Duration::from_secs(3 * 60);

pub struct Remote {
    pub url: String,
    pub username: String,
    pub token: String,
    /// 이 컴퓨터에 띄운 시험용 호스트처럼 http 주소일 때만 켠다
    pub plain_http: bool,
}

#[derive(Debug, PartialEq)]
pub enum GitError {
    Auth,
    NotFound,
    BranchNotFound,
    EmptyRepo,
    Network,
    Timeout,
    /// 올릴 내용이 저장소에 이미 그대로 있다
    NothingToPublish,
    /// 올리려는 가지에 이미 다른 커밋이 있다(앞서 나가지 못함, 또는 그사이 바뀜)
    NonFastForward,
    Missing,
    Other(String),
}

impl GitError {
    pub fn message(&self) -> String {
        match self {
            Self::Auth => "토큰으로 저장소에 들어가지 못했습니다. 토큰이 만료되었는지, 이 저장소를 읽고 쓸 권한이 있는지 확인하십시오".into(),
            Self::NotFound => "저장소를 찾지 못했습니다. 경로가 맞는지, 토큰이 이 저장소에 접근할 수 있는지 확인하십시오".into(),
            Self::BranchNotFound => "저장소에 그 가지가 없습니다".into(),
            Self::EmptyRepo => "저장소가 비어 있습니다. 첫 커밋을 올린 뒤에 연결하십시오".into(),
            Self::Network => "Git 호스트에 붙지 못했습니다. 호스트 주소와 연결을 확인하십시오".into(),
            Self::Timeout => "시간 안에 끝나지 않아 멈췄습니다. 저장소가 크면 잠시 뒤에 다시 동기화하십시오".into(),
            Self::NothingToPublish => "올릴 내용이 저장소에 이미 그대로 있습니다".into(),
            Self::NonFastForward => "그 가지에 다른 커밋이 있어 올리지 못했습니다. 새 가지 이름을 쓰거나, 최신을 받아 합친 뒤 다시 올리십시오".into(),
            Self::Missing => "이 컴퓨터에 git 이 없습니다. 서버에 git 을 설치하십시오".into(),
            Self::Other(detail) => format!("git 이 일을 끝내지 못했습니다: {detail}"),
        }
    }
}

fn classify(stderr: &str) -> GitError {
    let has = |needle: &str| stderr.contains(needle);
    if has("couldn't find remote ref") || (has("Remote branch") && has("not found")) {
        GitError::BranchNotFound
    } else if has("Authentication failed") || has("could not read Username") || has("could not read Password") || has("terminal prompts disabled") || has("Access denied") || has("error: 401") || has("error: 403") {
        GitError::Auth
    } else if has("Repository not found") || has("error: 404") || has("does not appear to be a git repository") || (has("repository") && has("not found")) {
        GitError::NotFound
    } else if has("non-fast-forward") || has("(fetch first)") || has("(stale info)") || has("Updates were rejected because") {
        GitError::NonFastForward
    } else if has("Could not resolve host") || has("Failed to connect") || has("Connection refused") || has("timed out") || has("SSL") || has("unable to access") {
        GitError::Network
    } else {
        // 끝의 몇 줄만 남긴다. 토큰은 git 의 출력에 나오지 않는다
        let lines: Vec<&str> = stderr.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
        let tail = lines[lines.len().saturating_sub(3)..].join(" / ");
        GitError::Other(tail.chars().filter(|c| !c.is_control()).take(300).collect())
    }
}

/// 가지 이름으로 쓸 수 있는지. git 의 규칙보다 좁게 받는다(선택지나 다른 참조로 읽힐 수 있는 꼴을 막는다).
pub fn valid_branch(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 200
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'/'))
        && !name.starts_with(['-', '/', '.'])
        && !name.ends_with(['/', '.'])
        && !name.ends_with(".lock")
        && !name.contains("..")
        && !name.contains("//")
        && !name.contains("/.")
}

/// 저장소 안의 폴더(설계 원본이 놓인 곳). 비어 있으면 맨 위
pub fn valid_subdir(path: &str) -> bool {
    path.is_empty() || (path.len() <= 200 && path.split('/').all(|s| !s.is_empty() && s != "." && s != ".." && !s.starts_with('-') && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))))
}

#[derive(Debug, Default, PartialEq)]
pub struct RemoteHead {
    /// 저장소의 기본 가지
    pub default_branch: Option<String>,
    /// 물어본 가지가 가리키는 커밋. 가지가 없으면 `None`
    pub branch_commit: Option<String>,
}

#[derive(Debug, Default, Clone)]
pub struct HeadInfo {
    pub commit: String,
    pub subject: String,
    /// 커밋한 때(ISO 8601)
    pub at: String,
}

pub struct Published {
    pub commit: String,
}

/// 저장소에 올릴 파일. 내용이 `None` 이면 저장소에서 지운다
pub type PublishFile = (String, Option<Vec<u8>>);

pub struct Git {
    home: PathBuf,
    tmp: PathBuf,
}

/// 커밋에 넣는 파일의 꼴. 셸 스크립트(`*.sh`, 예: 인프라 묶음의 `infra/local-aws/provision.sh`)는 받은 쪽에서 바로 돌릴 수 있게 실행 파일로 넣는다
fn file_mode(path: &str) -> &'static str {
    if path.ends_with(".sh") { "100755" } else { "100644" }
}

/// `diff-tree --name-status -z` 의 출력(`M\0경로\0A\0경로\0…`)을 (꼴, 경로)로 읽는다
fn parse_name_status(out: &str) -> Vec<(String, String)> {
    let mut parts = out.split('\0').filter(|p| !p.is_empty());
    let mut list = Vec::new();
    while let (Some(kind), Some(path)) = (parts.next(), parts.next()) {
        list.push((kind.to_string(), path.to_string()));
    }
    list
}

fn parse_ls_remote(out: &str, branch: Option<&str>) -> RemoteHead {
    let mut head = RemoteHead::default();
    let wanted = branch.map(|b| format!("refs/heads/{b}"));
    for line in out.lines() {
        let Some((left, right)) = line.split_once('\t') else { continue };
        if let (Some(target), "HEAD") = (left.strip_prefix("ref: refs/heads/"), right) {
            head.default_branch = Some(target.to_string());
        } else if Some(right) == wanted.as_deref() {
            head.branch_commit = Some(left.to_string());
        }
    }
    head
}

impl Git {
    pub fn new(data_dir: &Path) -> Result<Self> {
        let (home, tmp) = (data_dir.join("git-home"), data_dir.join("tmp"));
        for dir in [&home, &tmp] {
            std::fs::create_dir_all(dir).with_context(|| format!("폴더를 만들지 못했습니다: {}", dir.display()))?;
        }
        Ok(Self { home, tmp })
    }

    async fn run(&self, cwd: Option<&Path>, remote: Option<&Remote>, args: &[&str], env: &[(&str, &str)], stdin: Option<&[u8]>, timeout: Duration) -> Result<String, GitError> {
        let mut cmd = Command::new("git");
        cmd.env_clear();
        // 연결에 필요한 것만 물려받는다
        for key in ["PATH", "TMPDIR", "SYSTEMROOT", "HTTP_PROXY", "HTTPS_PROXY", "NO_PROXY", "ALL_PROXY", "http_proxy", "https_proxy", "no_proxy", "all_proxy", "SSL_CERT_FILE", "SSL_CERT_DIR", "GIT_SSL_CAINFO"] {
            if let Some(value) = std::env::var_os(key) {
                cmd.env(key, value);
            }
        }
        cmd.env("HOME", &self.home)
            .env("XDG_CONFIG_HOME", self.home.join("xdg"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", NULL_FILE)
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("LC_ALL", "C")
            .env("LANG", "C");
        for (key, value) in env {
            cmd.env(key, value);
        }
        let hooks = format!("core.hooksPath={NULL_FILE}");
        let mut config: Vec<&str> = vec![
            "credential.helper=", // 앞서 정해진 자격 증명 도우미를 모두 지운다
            "core.askPass=",
            "core.symlinks=false",
            &hooks,
            "core.fsmonitor=false",
            "protocol.allow=never",
            "protocol.https.allow=always",
            "http.followRedirects=false",
            "submodule.recurse=false",
            "gc.auto=0",
            "maintenance.auto=false",
            "advice.detachedHead=false",
        ];
        if let Some(remote) = remote {
            if remote.plain_http {
                config.push("protocol.http.allow=always");
            }
            if !remote.token.is_empty() {
                config.push(CREDENTIAL_HELPER);
                cmd.env("FEEDEV_GIT_USER", &remote.username).env("FEEDEV_GIT_PASS", &remote.token);
            }
        }
        for item in config {
            cmd.arg("-c").arg(item);
        }
        if let Some(dir) = cwd {
            cmd.arg("-C").arg(dir);
        }
        cmd.args(args).stdin(if stdin.is_some() { Stdio::piped() } else { Stdio::null() }).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);

        let mut child = cmd.spawn().map_err(|err| if err.kind() == std::io::ErrorKind::NotFound { GitError::Missing } else { GitError::Other("git 을 띄우지 못했습니다".into()) })?;
        if let (Some(input), Some(mut pipe)) = (stdin, child.stdin.take()) {
            pipe.write_all(input).await.map_err(|_| GitError::Other("git 에 내용을 넘기지 못했습니다".into()))?;
        }
        // 시간이 지나면 기다리던 것을 버린다. 버릴 때 띄운 git 도 함께 끝난다
        let output = match tokio::time::timeout(timeout, child.wait_with_output()).await {
            Err(_) => return Err(GitError::Timeout),
            Ok(Err(_)) => return Err(GitError::Other("git 의 결과를 받지 못했습니다".into())),
            Ok(Ok(output)) => output,
        };
        if output.status.success() { Ok(String::from_utf8_lossy(&output.stdout).into_owned()) } else { Err(classify(&String::from_utf8_lossy(&output.stderr))) }
    }

    pub async fn version(&self) -> Result<String, GitError> {
        Ok(self.run(None, None, &["--version"], &[], None, LOCAL).await?.trim().to_string())
    }

    /// 저장소에 들어갈 수 있는지 보고, 기본 가지와 물어본 가지의 커밋을 알아 온다.
    pub async fn ls_remote(&self, remote: &Remote, branch: Option<&str>) -> Result<RemoteHead, GitError> {
        let wanted = branch.map(|b| format!("refs/heads/{b}"));
        let mut args = vec!["ls-remote", "--symref", "--", remote.url.as_str(), "HEAD"];
        if let Some(wanted) = &wanted {
            args.push(wanted);
        }
        let out = self.run(None, Some(remote), &args, &[], None, LIST).await?;
        let head = parse_ls_remote(&out, branch);
        if head.default_branch.is_none() && head.branch_commit.is_none() && out.trim().is_empty() {
            return Err(GitError::EmptyRepo);
        }
        Ok(head)
    }

    /// 저장소의 `branch` 를 받아 온다. 처음이면 통째로 받고, 그 뒤에는 바뀐 것만 받는다.
    /// 작업 폴더는 건드리지 않는다. 받은 것을 작업 폴더에 펴는 일은 `checkout` 이 한다.
    pub async fn fetch(&self, remote: &Remote, dir: &Path, branch: &str, shallow: bool) -> Result<(), GitError> {
        if !dir.join(".git").exists() {
            // 옆에 받아 놓고 다 받은 뒤에 이름을 바꾼다. 받다가 끊긴 폴더가 받은 저장소로 보이지 않게
            let staging = dir.with_file_name(format!("{}.cloning-{}", dir.file_name().and_then(|n| n.to_str()).unwrap_or("repo"), uuid::Uuid::new_v4()));
            if let Some(parent) = dir.parent() {
                tokio::fs::create_dir_all(parent).await.map_err(|_| GitError::Other("저장소를 둘 폴더를 만들지 못했습니다".into()))?;
            }
            let staging_str = staging.to_string_lossy().into_owned();
            let mut args = vec!["clone", "--single-branch", "--branch", branch, "--no-tags", "--no-recurse-submodules", "-c", "core.symlinks=false"];
            if shallow {
                args.extend(["--depth", "1"]);
            }
            args.extend(["--", remote.url.as_str(), staging_str.as_str()]);
            let cloned = self.run(None, Some(remote), &args, &[], None, FETCH).await;
            if let Err(err) = cloned {
                let _ = tokio::fs::remove_dir_all(&staging).await;
                return Err(err);
            }
            let _ = tokio::fs::remove_dir_all(dir).await; // .git 없이 남은 찌꺼기
            return tokio::fs::rename(&staging, dir).await.map_err(|_| GitError::Other("받은 저장소를 제자리에 놓지 못했습니다".into()));
        }
        let refspec = format!("+refs/heads/{branch}:refs/remotes/origin/{branch}");
        let mut args = vec!["fetch", "--no-tags", "--no-recurse-submodules", "--prune"];
        if shallow {
            args.extend(["--depth", "1"]);
        }
        args.extend(["--", remote.url.as_str(), refspec.as_str()]);
        self.run(Some(dir), Some(remote), &args, &[], None, FETCH).await.map(|_| ())
    }

    /// 받아 온 `branch` 의 맨 끝을 작업 폴더에 편다. 작업 폴더는 서버가 고치지 않는 사본이라 그대로 덮어쓴다.
    pub async fn checkout(&self, dir: &Path, branch: &str) -> Result<HeadInfo, GitError> {
        let target = format!("refs/remotes/origin/{branch}");
        self.run(Some(dir), None, &["checkout", "--force", "-B", branch, &target], &[], None, LOCAL).await?;
        self.run(Some(dir), None, &["clean", "-fdx"], &[], None, LOCAL).await?;
        self.head(dir).await
    }

    pub async fn head(&self, dir: &Path) -> Result<HeadInfo, GitError> {
        let out = self.run(Some(dir), None, &["log", "-1", "--format=%H%x1f%s%x1f%cI", "HEAD"], &[], None, LOCAL).await?;
        let mut parts = out.trim_end().split('\x1f');
        Ok(HeadInfo { commit: parts.next().unwrap_or("").to_string(), subject: parts.next().unwrap_or("").chars().take(200).collect(), at: parts.next().unwrap_or("").to_string() })
    }

    async fn rev_parse(&self, dir: &Path, rev: &str) -> Result<String, GitError> {
        Ok(self.run(Some(dir), None, &["rev-parse", "--verify", "--quiet", rev], &[], None, LOCAL).await?.trim().to_string())
    }

    /// 지금 작업 폴더에 서버가 받지 않은 변경이 있는지(없어야 한다). 시험과 점검에 쓴다
    #[allow(dead_code)]
    pub async fn is_clean(&self, dir: &Path) -> Result<bool, GitError> {
        Ok(self.run(Some(dir), None, &["status", "--porcelain"], &[], None, LOCAL).await?.trim().is_empty())
    }

    /// 원격 `base_branch` 를 받아 오고 그 맨 끝 커밋을 알려 준다
    pub async fn fetch_tip(&self, remote: &Remote, dir: &Path, base_branch: &str) -> Result<String, GitError> {
        self.fetch(remote, dir, base_branch, false).await?;
        self.rev_parse(dir, &format!("refs/remotes/origin/{base_branch}")).await
    }

    /// 커밋 `rev` 의 트리 안에 그 경로(`versions/v0.2` 등)가 있는지
    pub async fn path_in(&self, dir: &Path, rev: &str, rel_path: &str) -> Result<bool, GitError> {
        let out = self.run(Some(dir), None, &["ls-tree", "--name-only", rev, "--", rel_path], &[], None, LOCAL).await?;
        Ok(!out.trim().is_empty())
    }

    /// `<커밋>:<경로>` 가 가리키는 것의 종류(`tree`, `blob`). 없으면 `None`
    async fn object_type(&self, dir: &Path, spec: &str) -> Option<String> {
        self.run(Some(dir), None, &["cat-file", "-t", spec], &[], None, LOCAL).await.ok().map(|t| t.trim().to_string())
    }

    /// 커밋 `a` 가 `b` 의 이력 안에 있는지(`a` 가 이미 `b` 에 합쳐졌는지)
    pub async fn is_ancestor(&self, dir: &Path, a: &str, b: &str) -> bool {
        self.run(Some(dir), None, &["merge-base", "--is-ancestor", a, b], &[], None, LOCAL).await.is_ok()
    }

    /// 받아 둔 사본에 그 커밋이 있는지
    pub async fn has_commit(&self, dir: &Path, rev: &str) -> bool {
        self.rev_parse(dir, &format!("{rev}^{{commit}}")).await.is_ok_and(|c| !c.is_empty())
    }

    /// `from` 에서 `to` 사이에 바뀐 파일(저장소 맨 위 기준 경로). 이름 바꾸기는 지운 것과 더한 것 둘로 센다
    pub async fn changed_between(&self, dir: &Path, from: &str, to: &str) -> Result<Vec<String>, GitError> {
        let out = self.run(Some(dir), None, &["diff-tree", "-r", "--name-only", "--no-renames", "-z", from, to, "--"], &[], None, LOCAL).await?;
        Ok(out.split('\0').filter(|p| !p.is_empty()).map(str::to_string).collect())
    }

    /// `from` 에서 `to` 사이에 바뀐 파일과 바뀐 꼴(`A` 새로 만듦 · `M` 바뀜 · `D` 지움). 병합 요청 본문에 올린 파일을 알릴 때 쓴다
    pub async fn changes_between(&self, dir: &Path, from: &str, to: &str) -> Result<Vec<(String, String)>, GitError> {
        let out = self.run(Some(dir), None, &["diff-tree", "-r", "--name-status", "--no-renames", "-z", from, to, "--"], &[], None, LOCAL).await?;
        Ok(parse_name_status(&out))
    }

    /// 두 커밋에서 그 경로들의 내용이 모두 같은지(`diff-tree --quiet`). 앞서 올린 가지의 변경이 기준 가지에 이미 들어갔는지 볼 때 쓴다.
    /// 이력을 따라가지 않으므로 얕게 받아 둔 사본(개발 코드 저장소)에서도, 스쿼시 병합이어도 안다. 커밋이 없거나 경로가 없으면 `false`
    pub async fn same_paths(&self, dir: &Path, a: &str, b: &str, paths: &[String]) -> bool {
        if paths.is_empty() {
            return false;
        }
        let mut args = vec!["diff-tree", "--quiet", "-r", "--no-renames", a, b, "--"];
        args.extend(paths.iter().map(String::as_str));
        self.run(Some(dir), None, &args, &[], None, LOCAL).await.is_ok()
    }

    /// 커밋 `rev` 의 `<prefix>design/` 과 `<prefix>feedev.json` 을 `dest` 아래(`design/`, `feedev.json`)에 꺼낸다.
    /// 받아 둔 사본의 작업 폴더와 색인은 건드리지 않는다(따로 만든 색인을 쓴다). 링크는 보통 파일로 풀린다
    pub async fn export_design(&self, dir: &Path, rev: &str, prefix: &str, dest: &Path) -> Result<(), GitError> {
        let index = self.tmp.join(format!("index-{}", uuid::Uuid::new_v4()));
        let index_str = index.to_string_lossy().into_owned();
        let with_index = [("GIT_INDEX_FILE", index_str.as_str())];
        let out = format!("--prefix={}/", dest.to_string_lossy().trim_end_matches('/'));
        let done = async {
            let design = format!("{rev}:{prefix}design");
            if self.object_type(dir, &design).await.as_deref() == Some("tree") {
                self.run(Some(dir), None, &["read-tree", "--prefix=design/", &design], &with_index, None, LOCAL).await?;
            }
            let config = format!("{rev}:{prefix}feedev.json");
            if self.object_type(dir, &config).await.as_deref() == Some("blob") {
                let blob = self.rev_parse(dir, &config).await?;
                self.run(Some(dir), None, &["update-index", "--add", "--cacheinfo", &format!("100644,{blob},feedev.json")], &with_index, None, LOCAL).await?;
            }
            if index.exists() {
                self.run(Some(dir), None, &["checkout-index", "--all", "--force", &out], &with_index, None, LOCAL).await?;
            }
            Ok(())
        }
        .await;
        let _ = tokio::fs::remove_file(&index).await;
        done
    }

    /// `base_branch` 의 맨 끝에 `files` 를 넣은 커밋을 만들어 새 가지 `new_branch` 로 올린다.
    /// 작업 폴더와 받아 둔 가지는 건드리지 않는다(따로 만든 색인에서 커밋을 짓는다).
    #[allow(clippy::too_many_arguments)]
    pub async fn publish(&self, remote: &Remote, dir: &Path, base_branch: &str, new_branch: &str, files: &[PublishFile], message: &str, author_name: &str, author_email: &str) -> Result<Published, GitError> {
        let base = self.fetch_tip(remote, dir, base_branch).await?;
        let commit = self.commit_on(dir, &base, files, message, author_name, author_email).await?;
        self.push_branch(remote, dir, &commit, new_branch, None).await?;
        Ok(Published { commit })
    }

    /// 커밋 `base` 위에 `files` 를 넣은 커밋을 짓는다(따로 만든 색인에서). 트리가 `base` 와 같으면 `NothingToPublish`
    pub async fn commit_on(&self, dir: &Path, base: &str, files: &[PublishFile], message: &str, author_name: &str, author_email: &str) -> Result<String, GitError> {
        let index = self.tmp.join(format!("index-{}", uuid::Uuid::new_v4()));
        let index_str = index.to_string_lossy().into_owned();
        let with_index = [("GIT_INDEX_FILE", index_str.as_str())];
        let built = async {
            self.run(Some(dir), None, &["read-tree", base], &with_index, None, LOCAL).await?;
            for (path, content) in files {
                match content {
                    Some(bytes) => {
                        let blob = self.run(Some(dir), None, &["hash-object", "-w", "--stdin"], &[], Some(bytes), LOCAL).await?;
                        self.run(Some(dir), None, &["update-index", "--add", "--cacheinfo", &format!("{},{},{path}", file_mode(path), blob.trim())], &with_index, None, LOCAL).await?;
                    }
                    None => {
                        self.run(Some(dir), None, &["update-index", "--force-remove", "--", path], &with_index, None, LOCAL).await?;
                    }
                }
            }
            let tree = self.run(Some(dir), None, &["write-tree"], &with_index, None, LOCAL).await?.trim().to_string();
            if tree == self.rev_parse(dir, &format!("{base}^{{tree}}")).await? {
                return Err(GitError::NothingToPublish);
            }
            // 호스트의 규칙(확인된 사람의 커밋만 받기)에 걸리지 않게 올리는 사람을 작성자와 커밋한 사람으로 적는다
            let clean = |value: &str| value.chars().filter(|c| !c.is_control() && !matches!(c, '<' | '>')).take(100).collect::<String>();
            let (name, email) = (clean(author_name), clean(author_email));
            let who = [("GIT_AUTHOR_NAME", name.as_str()), ("GIT_AUTHOR_EMAIL", email.as_str()), ("GIT_COMMITTER_NAME", name.as_str()), ("GIT_COMMITTER_EMAIL", email.as_str())];
            Ok(self.run(Some(dir), None, &["commit-tree", &tree, "-p", base, "-m", message], &who, None, LOCAL).await?.trim().to_string())
        }
        .await;
        let _ = tokio::fs::remove_file(&index).await;
        built
    }

    /// 지은 커밋을 가지 `branch` 로 올린다. `lease` 를 주면 원격 가지가 아직 그 커밋일 때만 새 커밋으로 바꾼다
    /// (`--force-with-lease`: 그사이 다른 사람이 올린 커밋은 덮어쓰지 않는다)
    pub async fn push_branch(&self, remote: &Remote, dir: &Path, commit: &str, branch: &str, lease: Option<&str>) -> Result<(), GitError> {
        let refspec = format!("{commit}:refs/heads/{branch}");
        let lease = lease.map(|expected| format!("--force-with-lease=refs/heads/{branch}:{expected}"));
        let mut args = vec!["push"];
        if let Some(lease) = &lease {
            args.push(lease);
        }
        args.extend(["--", remote.url.as_str(), refspec.as_str()]);
        self.run(Some(dir), Some(remote), &args, &[], None, PUSH).await.map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_default_branch_and_asked_branch() {
        let out = "ref: refs/heads/main\tHEAD\n1111111111111111111111111111111111111111\tHEAD\n2222222222222222222222222222222222222222\trefs/heads/dev\n";
        assert_eq!(parse_ls_remote(out, Some("dev")), RemoteHead { default_branch: Some("main".into()), branch_commit: Some("2222222222222222222222222222222222222222".into()) });
        assert_eq!(parse_ls_remote(out, Some("none")), RemoteHead { default_branch: Some("main".into()), branch_commit: None });
        assert_eq!(parse_ls_remote("", None), RemoteHead::default());
    }

    #[test]
    fn branch_names_cannot_be_read_as_options_or_other_refs() {
        for ok in ["main", "feat/platform", "release-1.2", "feedev/feedback-S-20261122-01"] {
            assert!(valid_branch(ok), "{ok}");
        }
        for bad in ["", "-x", "--upload-pack=x", "a..b", "a//b", "/a", "a/", "a.lock", "a b", "a:b", "a~1", "a^", "a/.b", "refs/heads/x\n"] {
            assert!(!valid_branch(bad), "{bad}");
        }
    }

    #[test]
    fn name_status_output_and_script_modes_are_read() {
        assert_eq!(parse_name_status("A\0infra/terraform/main.tf\0M\0Dockerfile\0D\0old.yml\0"), [("A".to_string(), "infra/terraform/main.tf".to_string()), ("M".into(), "Dockerfile".into()), ("D".into(), "old.yml".into())]);
        assert!(parse_name_status("").is_empty());
        // 경로에 빈칸·한글이 있어도 -z 덕에 그대로 읽는다
        assert_eq!(parse_name_status("A\0문서/설명 파일.md\0"), [("A".to_string(), "문서/설명 파일.md".to_string())]);
        assert_eq!((file_mode("infra/local-aws/provision.sh"), file_mode("infra/terraform/main.tf"), file_mode("data/sessions/S-1.json")), ("100755", "100644", "100644"));
    }

    /// 개발 코드 저장소는 얕게 받아 둔다. 앞서 올린 가지가 병합된 뒤 [저장소]에서 다시 받으면(--depth 1) 이력(is_ancestor)으로는
    /// 병합을 모른다. 앞서 올린 파일이 기준 가지에 그대로 들어 있는지(same_paths)로는 안다. 네트워크 없이 이 컴퓨터의 저장소로만 본다
    #[tokio::test]
    async fn merged_changes_are_known_by_content_in_a_shallow_copy() {
        let root = std::env::temp_dir().join(format!("feedev-shallow-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let sh = |cwd: &Path, args: &[&str]| -> String {
            let out = std::process::Command::new("git")
                .current_dir(cwd)
                .args(args)
                .env("GIT_CONFIG_GLOBAL", NULL_FILE)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_AUTHOR_NAME", "t")
                .env("GIT_AUTHOR_EMAIL", "t@test.example")
                .env("GIT_COMMITTER_NAME", "t")
                .env("GIT_COMMITTER_EMAIL", "t@test.example")
                .output()
                .unwrap();
            assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        };
        let seed = root.join("seed");
        std::fs::create_dir_all(&seed).unwrap();
        sh(&seed, &["init", "-q", "-b", "main"]);
        std::fs::write(seed.join("README.md"), "a\n").unwrap();
        sh(&seed, &["add", "-A"]);
        sh(&seed, &["commit", "-q", "-m", "A"]);
        std::fs::write(seed.join("README.md"), "b\n").unwrap();
        sh(&seed, &["commit", "-q", "-am", "B"]);
        let bare = root.join("remote.git");
        sh(&root, &["clone", "-q", "--bare", seed.to_str().unwrap(), bare.to_str().unwrap()]);
        let url = format!("file://{}", bare.display());
        let copy = root.join("copy");
        sh(&root, &["clone", "-q", "--single-branch", "--branch", "main", "--depth", "1", &url, copy.to_str().unwrap()]);
        let fetch = |shallow: bool| {
            let mut args = vec!["fetch", "-q", "--no-tags"];
            if shallow {
                args.extend(["--depth", "1"]);
            }
            args.extend(["--", url.as_str(), "+refs/heads/main:refs/remotes/origin/main"]);
            sh(&copy, &args);
            sh(&copy, &["rev-parse", "refs/remotes/origin/main"])
        };
        let git = Git::new(&root.join("data")).unwrap();
        let base = fetch(false);
        let paths = vec!["infra/main.tf".to_string()];
        let ours = git.commit_on(&copy, &base, &[(paths[0].clone(), Some(b"resource \"x\" {}\n".to_vec()))], "infra", "t", "t@test.example").await.unwrap();
        sh(&copy, &["push", "-q", &url, &format!("{ours}:refs/heads/feedev/infra-work")]);
        assert!(!git.same_paths(&copy, &ours, &base, &paths).await, "아직 기준 가지에 없음");
        // 호스트에서 병합 커밋으로 합친다(가지는 남긴다). 그 뒤 [저장소]에서 얕게 다시 받고, 올릴 때 기준 가지를 받는다
        let host = root.join("host");
        sh(&root, &["clone", "-q", &url, host.to_str().unwrap()]);
        sh(&host, &["fetch", "-q", "origin", "feedev/infra-work"]);
        sh(&host, &["merge", "-q", "--no-ff", "-m", "Merge infra", "FETCH_HEAD"]);
        sh(&host, &["push", "-q", "origin", "main"]);
        fetch(true);
        let merged = fetch(false);
        assert!(!git.is_ancestor(&copy, &ours, &merged).await, "얕게 다시 받은 사본에서는 이력으로 병합을 모름");
        assert!(git.same_paths(&copy, &ours, &merged, &paths).await, "앞서 올린 파일이 기준 가지에 그대로 있음");
        assert!(!git.same_paths(&copy, &ours, &merged, &[]).await, "볼 경로가 없으면 같다고 하지 않음");
        assert!(!git.same_paths(&copy, &"0".repeat(40), &merged, &paths).await, "없는 커밋");
        // 병합 뒤에 기준 가지에서 그 파일을 고쳤으면 같지 않다
        std::fs::write(host.join("infra/main.tf"), "resource \"y\" {}\n").unwrap();
        sh(&host, &["commit", "-q", "-am", "edit infra"]);
        sh(&host, &["push", "-q", "origin", "main"]);
        let edited = fetch(false);
        assert!(!git.same_paths(&copy, &ours, &edited, &paths).await);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn subdir_stays_inside_the_repo() {
        assert!(valid_subdir("") && valid_subdir("design-review") && valid_subdir("docs/design"));
        for bad in ["..", "a/../b", "/abs", "a//b", "a/", "-x", "a b"] {
            assert!(!valid_subdir(bad), "{bad}");
        }
    }

    #[test]
    fn failures_are_told_apart() {
        assert_eq!(classify("fatal: Authentication failed for 'https://host/a/b.git/'"), GitError::Auth);
        assert_eq!(classify("fatal: could not read Username for 'https://host': terminal prompts disabled"), GitError::Auth);
        assert_eq!(classify("remote: Repository not found.\nfatal: repository 'https://host/a/b.git/' not found"), GitError::NotFound);
        assert_eq!(classify("fatal: unable to access 'https://host/a/b.git/': The requested URL returned error: 403"), GitError::Auth);
        assert_eq!(classify("fatal: unable to access 'https://host/': Could not resolve host: host"), GitError::Network);
        assert_eq!(classify("fatal: couldn't find remote ref refs/heads/nope"), GitError::BranchNotFound);
        assert_eq!(classify("warning: Could not find remote branch nope to clone.\nfatal: Remote branch nope not found in upstream origin"), GitError::BranchNotFound);
        assert!(matches!(classify("! [remote rejected] abc -> x (pre-receive hook declined)"), GitError::Other(_)));
        // 같은 가지에 앞서 나가지 못하는 커밋을 올리면 영어 힌트 대신 알아들을 말로 알린다
        let rejected = "To http://127.0.0.1/gitlab/acme/design.git\n ! [rejected]        abc -> feedev/work (non-fast-forward)\nerror: failed to push some refs\nhint: Updates were rejected because the tip of your current branch is behind\nhint: its remote counterpart. If you want to integrate the remote changes,\nhint: use 'git pull' before pushing again.";
        assert_eq!(classify(rejected), GitError::NonFastForward);
        assert_eq!(classify(" ! [rejected]        abc -> x (fetch first)"), GitError::NonFastForward);
        assert_eq!(classify(" ! [rejected]        abc -> x (stale info)"), GitError::NonFastForward);
        assert!(GitError::NonFastForward.message().contains("새 가지 이름"));
    }

    /// 실제 호스트에 이름 없이 붙어 본다(공개 저장소, 읽기만). 네트워크가 필요해서 보통 때는 돌리지 않는다:
    /// `cargo test -p feedev-server real_hosts -- --ignored`
    #[tokio::test]
    #[ignore]
    async fn real_hosts_answer_without_a_token() {
        let data = std::env::temp_dir().join(format!("feedev-git-{}", uuid::Uuid::new_v4()));
        let git = Git::new(&data).unwrap();
        let remote = |url: &str| Remote { url: url.into(), username: String::new(), token: String::new(), plain_http: false };
        for url in ["https://github.com/octocat/Hello-World.git", "https://gitlab.com/gitlab-org/gitlab-test.git", "https://bitbucket.org/atlassian/go-asap.git"] {
            let head = git.ls_remote(&remote(url), None).await.unwrap_or_else(|err| panic!("{url}: {err:?}"));
            println!("{url}: 기본 가지 {:?}", head.default_branch);
            assert!(head.default_branch.is_some(), "{url}");
        }
        // 없는 저장소와 없는 가지를 알아본다
        let missing = git.ls_remote(&remote("https://github.com/octocat/this-repository-does-not-exist-feedev.git"), None).await;
        assert!(matches!(missing, Err(GitError::Auth | GitError::NotFound)), "{missing:?}");
        // 작은 공개 저장소를 받아서 편다
        let dir = data.join("hello");
        let hello = remote("https://github.com/octocat/Hello-World.git");
        git.fetch(&hello, &dir, "master", true).await.unwrap();
        let head = git.checkout(&dir, "master").await.unwrap();
        assert_eq!(head.commit.len(), 40);
        assert!(dir.join("README").is_file() && git.is_clean(&dir).await.unwrap());
        git.fetch(&hello, &dir, "master", true).await.unwrap(); // 두 번째는 바뀐 것만 받는 길
        assert_eq!(git.fetch(&hello, &data.join("nope"), "no-such-branch-feedev", true).await, Err(GitError::BranchNotFound));
        let _ = std::fs::remove_dir_all(&data);
    }
}
