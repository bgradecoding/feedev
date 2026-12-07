//! 설계 버전 관리. 작업본(`design/`)을 고정된 버전(`versions/<이름>/`)으로 남기거나, 버전을 작업본으로 되돌린다.
//! 기존 도구의 `tools/version.mjs`를 옮긴 것이다. 버전의 내용 값(`treeHash`)을 같은 방법으로 계산하므로
//! 기존 도구로 만든 버전을 그대로 확인할 수 있다.
//! 버전은 한번 만들면 고치지 않는다. 피드백 세션은 버전을 기준으로 열리기 때문이다.

use std::{
    fs, io,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::check::{self, Report};

/// 운영체제가 폴더에 끼워 넣는 파일. 버전에 넣지 않고, 작업본이 바뀌었는지 볼 때도 세지 않는다
const CRUFT: [&str; 3] = [".DS_Store", "Thumbs.db", "desktop.ini"];
const MAX_DEPTH: usize = 32;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Manifest {
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub based_on: Option<String>,
    #[serde(default)]
    pub sessions: Vec<String>,
    #[serde(default)]
    pub note: String,
    #[serde(default)]
    pub tree_hash: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewVersion {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub based_on: Option<String>,
    #[serde(default)]
    pub sessions: Vec<String>,
    #[serde(default)]
    pub note: String,
}

/// 작업본과 버전의 지금 상태
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    /// 작업본(`design/model.json`)이 있는지
    pub has_design: bool,
    /// 작업본과 내용이 같은 버전. 없으면 버전으로 남기지 않은 변경이 있다
    pub same_as: Option<String>,
    pub versions: Vec<Manifest>,
}

#[derive(Debug)]
pub enum Error {
    /// 받은 값이 맞지 않는다
    Invalid(String),
    /// 지금 상태에서는 할 수 없다
    Conflict(String),
    /// 검사를 통과하지 못해 버전을 만들지 않았다
    Check(Report),
    Io(io::Error),
}

impl From<io::Error> for Error {
    fn from(err: io::Error) -> Self {
        Error::Io(err)
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Invalid(m) | Error::Conflict(m) => f.write_str(m),
            Error::Check(report) => write!(f, "검사를 통과하지 못해 버전을 만들지 않았습니다({}건)", report.errors.len()),
            Error::Io(err) => write!(f, "{err}"),
        }
    }
}

pub fn valid_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    !bytes.is_empty() && bytes.len() <= 64 && bytes[0].is_ascii_alphanumeric() && bytes.iter().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// 폴더 안의 파일을 기존 도구와 같은 차례로 모은다: 이름 순(UTF-16 단위)으로, 폴더는 만나는 자리에서 안으로 들어간다.
/// `no_links` 이면 링크를 만났을 때 멈춘다(버전에 폴더 밖의 파일이 들어가지 않게).
fn walk(dir: &Path, rel: &str, depth: usize, skip_cruft: bool, no_links: bool, out: &mut Vec<(String, PathBuf)>) -> io::Result<()> {
    if depth > MAX_DEPTH {
        return Err(io::Error::other(format!("폴더가 너무 깊습니다: {rel}")));
    }
    let mut names: Vec<String> = Vec::new();
    for entry in fs::read_dir(dir)? {
        let name = entry?.file_name().into_string().map_err(|_| io::Error::other(format!("읽을 수 없는 파일 이름이 있습니다: {rel}")))?;
        names.push(name);
    }
    names.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
    for name in names {
        let full = dir.join(&name);
        let path = if rel.is_empty() { name.clone() } else { format!("{rel}/{name}") };
        if no_links && fs::symlink_metadata(&full)?.file_type().is_symlink() {
            return Err(io::Error::other(format!("링크는 버전에 넣을 수 없습니다: {path}")));
        }
        if fs::metadata(&full)?.is_dir() {
            walk(&full, &path, depth + 1, skip_cruft, no_links, out)?;
        } else if !(skip_cruft && CRUFT.contains(&name.as_str())) {
            out.push((path, full));
        }
    }
    Ok(())
}

fn hash_of(dir: &Path, skip_cruft: bool) -> io::Result<String> {
    let mut files = Vec::new();
    walk(dir, "", 0, skip_cruft, false, &mut files)?;
    let mut hash = Sha256::new();
    for (rel, full) in files {
        if rel == "manifest.json" {
            continue;
        }
        hash.update(rel.as_bytes());
        hash.update([0]);
        hash.update(fs::read(full)?);
        hash.update([0]);
    }
    Ok(hash.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// 폴더의 내용 값. 기존 도구의 `treeHash` 와 같다(`manifest.json` 은 빼고, 경로와 내용을 차례로 넣는다)
pub fn tree_hash(dir: &Path) -> io::Result<String> {
    hash_of(dir, false)
}

fn design(root: &Path) -> PathBuf {
    root.join("design")
}
fn versions(root: &Path) -> PathBuf {
    root.join("versions")
}

/// 만든 버전들. 만든 때 순이다. 읽을 수 없는 것은 건너뛴다
pub fn manifests(root: &Path) -> Vec<Manifest> {
    let mut list: Vec<Manifest> = fs::read_dir(versions(root))
        .map(|entries| {
            entries
                .flatten()
                .filter_map(|e| {
                    let text = fs::read_to_string(e.path().join("manifest.json")).ok()?;
                    let manifest: Manifest = serde_json::from_str(&text).ok()?;
                    (manifest.id == e.file_name().to_string_lossy()).then_some(manifest)
                })
                .collect()
        })
        .unwrap_or_default();
    list.sort_by(|a, b| a.created_at.cmp(&b.created_at));
    list
}

pub fn status(root: &Path) -> io::Result<Status> {
    let versions = manifests(root);
    let has_design = design(root).join("model.json").is_file();
    let same_as = if has_design {
        let current = hash_of(&design(root), true)?;
        versions.iter().rev().find(|m| m.tree_hash == current).map(|m| m.id.clone())
    } else {
        None
    };
    Ok(Status { has_design, same_as, versions })
}

fn copy_tree(from: &Path, to: &Path, skip_root_manifest: bool) -> io::Result<()> {
    let mut files = Vec::new();
    walk(from, "", 0, true, true, &mut files)?;
    fs::create_dir_all(to)?;
    for (rel, full) in files {
        if skip_root_manifest && rel == "manifest.json" {
            continue;
        }
        let target = to.join(&rel);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::copy(full, target)?;
    }
    Ok(())
}

/// 하다가 실패하면 만들던 폴더를 지운다
fn cleaned<T>(temp: &Path, result: Result<T, Error>) -> Result<T, Error> {
    if result.is_err() {
        let _ = fs::remove_dir_all(temp);
    }
    result
}

/// 버전 기록에 적은 피드백 세션 가운데 이 폴더에 기록(`data/sessions/<세션>.json` 또는 확정본 `data/inbox/<세션>.md`)이 없는 것
pub fn missing_sessions(root: &Path, sessions: &[String]) -> Vec<String> {
    let data = root.join("data");
    sessions
        .iter()
        .filter(|id| !valid_id(id) || !(data.join("sessions").join(format!("{id}.json")).is_file() || data.join("inbox").join(format!("{id}.md")).is_file()))
        .cloned()
        .collect()
}

/// 버전의 제목과 메모는 고객 화면(버전 고르기, 버전 기록)에 그대로 보인다. 회의에 보이는 글과 같은 내부 표기 검사를 한다
fn check_visible(policy: &check::CheckPolicy, text: &str, what: &str) -> Result<(), Error> {
    match policy.visible_text_hit(text) {
        Some(hit) => Err(Error::Invalid(format!("{what}에 내부 표기 '{hit}' 가 있어 버전을 만들지 않았습니다. 이 글은 고객 화면에도 보이므로 다른 말로 쓰십시오"))),
        None => Ok(()),
    }
}

/// 버전 기록의 제목·메모에 내부 표기가 있으면 그 까닭(저장소에 올라오는 버전 기록을 서버가 다시 볼 때 쓴다)
pub fn text_problem(policy: &check::CheckPolicy, title: &str, note: &str) -> Option<String> {
    check_visible(policy, title.trim(), "버전 제목").and_then(|()| check_visible(policy, note.trim(), "버전 메모")).err().map(|e| e.to_string())
}

/// 작업본을 새 버전으로 남긴다. 검사를 통과해야 만든다. `created_at` 은 지금 시각(`2026-11-22T09:00:00.000Z`)
/// 제목·메모에 내부 표기가 있거나, 작업본이 바로 앞 버전과 내용이 같으면(바뀐 것이 없으면) 만들지 않는다
pub fn snapshot(root: &Path, new: &NewVersion, created_at: &str) -> Result<Manifest, Error> {
    if !valid_id(&new.id) {
        return Err(Error::Invalid("버전 이름이 필요합니다. 영문자·숫자로 시작하고 영문자, 숫자, 점, 밑줄, 줄표만 씁니다. 예: v0.1".into()));
    }
    if new.id == "work" {
        return Err(Error::Invalid("'work' 는 작업본을 가리키는 이름이라 버전 이름으로 쓸 수 없습니다".into()));
    }
    let title = new.title.trim();
    if title.is_empty() {
        return Err(Error::Invalid("버전의 설명(제목)이 필요합니다".into()));
    }
    if let Some(bad) = new.sessions.iter().find(|s| !valid_id(s)) {
        return Err(Error::Invalid(format!("세션 번호가 맞지 않습니다: {bad}")));
    }
    let target = versions(root).join(&new.id);
    if target.exists() {
        return Err(Error::Conflict(format!("{} 버전이 이미 있습니다. 버전은 고치지 않습니다. 새 이름을 쓰십시오", new.id)));
    }
    let based_on = new.based_on.as_deref().map(str::trim).filter(|b| !b.is_empty());
    if let Some(based) = based_on
        && !manifests(root).iter().any(|m| m.id == based) {
            return Err(Error::Invalid(format!("기준 버전 {based} 이 없습니다")));
        }
    if !design(root).join("model.json").is_file() {
        return Err(Error::Conflict("작업본(design/model.json)이 없습니다".into()));
    }
    if let Some(problem) = text_problem(&check::CheckPolicy::load(&design(root)), title, &new.note) {
        return Err(Error::Invalid(problem));
    }
    if let Some(last) = manifests(root).last()
        && hash_of(&design(root), true)? == last.tree_hash
    {
        return Err(Error::Conflict(format!("작업본이 바로 앞 버전 {} 과 내용이 같습니다. 바뀐 것이 없어 새 버전을 만들지 않았습니다. 설계를 고친 뒤 다시 만드십시오", last.id)));
    }
    let report = check::check(&design(root), check::Options { work: true });
    if !report.passed() {
        return Err(Error::Check(report));
    }
    fs::create_dir_all(versions(root))?;
    // 옆에 다 만든 뒤에 이름을 바꾼다. 만들다 만 버전이 목록에 보이지 않게
    let temp = versions(root).join(format!(".making-{}-{}", new.id, std::process::id()));
    let _ = fs::remove_dir_all(&temp);
    let made = (|| -> Result<Manifest, Error> {
        copy_tree(&design(root), &temp, true).map_err(|e| Error::Invalid(e.to_string()))?;
        let manifest = Manifest {
            id: new.id.clone(),
            title: title.to_string(),
            created_at: created_at.to_string(),
            based_on: based_on.map(str::to_string),
            sessions: new.sessions.clone(),
            note: new.note.trim().to_string(),
            tree_hash: tree_hash(&temp)?,
        };
        fs::write(temp.join("manifest.json"), format!("{}\n", serde_json::to_string_pretty(&manifest).map_err(io::Error::other)?))?;
        fs::rename(&temp, &target)?;
        Ok(manifest)
    })();
    cleaned(&temp, made)
}

/// 작업본을 그 버전의 내용으로 되돌린다. 버전으로 남기지 않은 변경이 있으면 `force` 없이는 하지 않는다
pub fn checkout(root: &Path, id: &str, force: bool) -> Result<(), Error> {
    if !valid_id(id) || !manifests(root).iter().any(|m| m.id == id) {
        return Err(Error::Invalid(format!("{id} 버전이 없습니다")));
    }
    let design = design(root);
    if !force && design.exists() {
        let current = hash_of(&design, true)?;
        if !manifests(root).iter().any(|m| m.tree_hash == current) {
            return Err(Error::Conflict("작업본에 버전으로 남기지 않은 변경이 있습니다. 먼저 버전으로 남기거나, 버리고 되돌리기를 고르십시오".into()));
        }
    }
    let fresh = root.join(format!(".design-new-{}", std::process::id()));
    let old = root.join(format!(".design-old-{}", std::process::id()));
    let _ = fs::remove_dir_all(&fresh);
    let _ = fs::remove_dir_all(&old);
    let done = (|| -> Result<(), Error> {
        copy_tree(&versions(root).join(id), &fresh, true)?;
        if design.exists() {
            fs::rename(&design, &old)?;
        }
        if let Err(err) = fs::rename(&fresh, &design) {
            // 새 것을 놓지 못했으면 있던 것을 제자리에 돌려놓는다
            if old.exists() {
                let _ = fs::rename(&old, &design);
            }
            return Err(err.into());
        }
        let _ = fs::remove_dir_all(&old);
        Ok(())
    })();
    cleaned(&fresh, done)
}

/// 만든 뒤 내용이 바뀐 버전. 버전은 만든 뒤 고치지 않으므로 비어 있어야 한다
pub fn verify(root: &Path) -> io::Result<Vec<String>> {
    let mut changed = Vec::new();
    for m in manifests(root) {
        if tree_hash(&versions(root).join(&m.id))? != m.tree_hash {
            changed.push(m.id);
        }
    }
    Ok(changed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("feedev-version-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn hash_follows_name_order_and_skips_the_manifest() {
        let dir = temp("hash");
        fs::create_dir_all(dir.join("b")).unwrap();
        fs::write(dir.join("b/x.txt"), "x").unwrap();
        fs::write(dir.join("a.txt"), "a").unwrap();
        fs::write(dir.join("manifest.json"), "{}").unwrap();
        let mut expect = Sha256::new();
        for (rel, body) in [("a.txt", "a"), ("b/x.txt", "x")] {
            expect.update(rel.as_bytes());
            expect.update([0]);
            expect.update(body.as_bytes());
            expect.update([0]);
        }
        let expect: String = expect.finalize().iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(tree_hash(&dir).unwrap(), expect);
        // 운영체제가 끼워 넣은 파일은 작업본이 바뀌었는지 볼 때 세지 않는다
        fs::write(dir.join(".DS_Store"), "?").unwrap();
        assert_eq!(hash_of(&dir, true).unwrap(), expect);
        assert_ne!(tree_hash(&dir).unwrap(), expect);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn names_cannot_escape_the_folder() {
        assert!(valid_id("v0.1") && valid_id("2026-11-22_a"));
        assert!(!valid_id("../v") && !valid_id(".v") && !valid_id("a/b") && !valid_id(""));
    }

    #[test]
    fn version_text_is_checked_and_unchanged_work_is_refused() {
        let root = temp("visible");
        fs::create_dir_all(root.join("design")).unwrap();
        fs::write(root.join("design/model.json"), "{}").unwrap();
        // 고객에게 보이는 제목·메모의 내부 표기는 검사 전에 막는다(작업본 검사 결과와 상관없이)
        let err = snapshot(&root, &NewVersion { id: "v1".into(), title: "Claude 에이전트로 1차 반영".into(), ..Default::default() }, "2026-01-01T00:00:00.000Z").unwrap_err();
        assert!(matches!(&err, Error::Invalid(m) if m.contains("버전 제목") && m.contains("'Claude'")), "{err}");
        let err = snapshot(&root, &NewVersion { id: "v1".into(), title: "1차 반영".into(), note: "리뷰 대기, PR #12 참고".into(), ..Default::default() }, "2026-01-01T00:00:00.000Z").unwrap_err();
        assert!(matches!(&err, Error::Invalid(m) if m.contains("버전 메모") && m.contains("PR #")), "{err}");
        // 바로 앞 버전과 내용이 같으면 만들지 않는다
        fs::create_dir_all(root.join("versions/v1")).unwrap();
        let same = Manifest { id: "v1".into(), title: "첫 버전".into(), created_at: "2026-01-01T00:00:00.000Z".into(), based_on: None, sessions: vec![], note: String::new(), tree_hash: hash_of(&root.join("design"), true).unwrap() };
        fs::write(root.join("versions/v1/manifest.json"), serde_json::to_string(&same).unwrap()).unwrap();
        let err = snapshot(&root, &NewVersion { id: "v2".into(), title: "둘째".into(), based_on: Some("v1".into()), ..Default::default() }, "2026-01-02T00:00:00.000Z").unwrap_err();
        assert!(matches!(&err, Error::Conflict(m) if m.contains("v1") && m.contains("바뀐 것이 없어")), "{err}");
        assert!(!root.join("versions/v2").exists());
        // 세션 기록은 data/sessions 나 확정본 data/inbox 에 있어야 한다
        fs::create_dir_all(root.join("data/sessions")).unwrap();
        fs::create_dir_all(root.join("data/inbox")).unwrap();
        fs::write(root.join("data/sessions/S-20261117-01.json"), "{}").unwrap();
        fs::write(root.join("data/inbox/S-20261118-01.md"), "# 확정본").unwrap();
        let asked: Vec<String> = ["S-20261117-01", "S-20261118-01", "S-29991231-99", "../x"].iter().map(|s| s.to_string()).collect();
        assert_eq!(missing_sessions(&root, &asked), ["S-29991231-99", "../x"]);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn refuses_links_and_bad_requests() {
        let root = temp("snap");
        let err = snapshot(&root, &NewVersion { id: "v1".into(), title: "첫 버전".into(), ..Default::default() }, "2026-01-01T00:00:00.000Z").unwrap_err();
        assert!(matches!(err, Error::Conflict(_)), "{err}");
        assert!(matches!(snapshot(&root, &NewVersion { id: "../x".into(), title: "t".into(), ..Default::default() }, "").unwrap_err(), Error::Invalid(_)));
        assert!(matches!(snapshot(&root, &NewVersion { id: "work".into(), title: "t".into(), ..Default::default() }, "").unwrap_err(), Error::Invalid(_)));
        assert!(matches!(checkout(&root, "v9", false).unwrap_err(), Error::Invalid(_)));
        #[cfg(unix)]
        {
            fs::create_dir_all(root.join("design")).unwrap();
            std::os::unix::fs::symlink("/etc/hosts", root.join("design/link")).unwrap();
            let err = copy_tree(&root.join("design"), &root.join("out"), true).unwrap_err();
            assert!(err.to_string().contains("링크"), "{err}");
        }
        fs::remove_dir_all(root).unwrap();
    }
}
