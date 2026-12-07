//! 설계 검토: 버전, 세션, 코멘트, 확정·공유.
//! 기존 도구(server.mjs)의 동작을 프로젝트 단위로 옮긴 것이다. 파일의 자리와 모양은 그대로다:
//! 버전은 `<프로젝트>/versions/`에서 읽기만 하고, 세션은 `<프로젝트>/data/sessions/`에,
//! 확정본은 `<프로젝트>/data/inbox/`에 쓴다. 그래서 저장소의 검사 도구와 작업자(코드 에이전트)가 전과 같이 읽는다.
//! 달라진 것은 '누가'를 정하는 방법이다. 접속한 PC가 아니라 로그인한 사람의 프로젝트 권한으로 정한다.
//!
//! 설계 원본을 Git 저장소에서 받는 프로젝트에서는 받아 온 사본을 서버가 고치지 않는다(다시 받을 때 부딪히지 않게).
//! 세션과 확정본은 서버가 맡는 폴더(`store`)에 쓰고, 저장소에 이미 올라와 있는 기록(`repo_data`)은 읽기만 한다.
//! 같은 세션이 양쪽에 있으면 서버가 맡은 것이 먼저다. 저장소에만 있던 세션을 고치면 그때 서버 쪽으로 옮겨 온다.

use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};

use chrono::{DateTime, FixedOffset, Timelike, Utc};
use feedev_core::{
    ProjectSettings, RESPONSE_STATUSES,
    design::check::{CheckPolicy, strip_legacy_paths},
    review::{KINDS, SPEAKERS, TARGET_TYPES, default_speaker},
};
use serde_json::{Map, Value, json};

use crate::error::{AppError, AppResult};

pub struct Rv {
    /// 설계 원본이 놓인 곳(`versions/`, `design/`). 읽기만 한다
    pub root: PathBuf,
    /// 서버가 쓰는 곳: `sessions/`, `inbox/`, `meeting-session.json`
    pub store: PathBuf,
    /// 저장소에 올라와 있는 기록(`<원본>/data`). Git 저장소에서 받는 프로젝트에만 있다. 읽기만 한다
    pub repo_data: Option<PathBuf>,
    /// 내부용 보기(내부 메모, 작업본)
    pub internal: bool,
    /// 세션 만들기, 회의 세션, 확정·공유·취소·폐기
    pub manage: bool,
    /// 다른 사람의 코멘트 고치기, 공유 여부
    pub moderate: bool,
    pub write: bool,
    pub login: String,
    pub name: String,
    pub settings: ProjectSettings,
}

pub fn valid_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    !bytes.is_empty() && bytes.len() <= 64 && bytes[0].is_ascii_alphanumeric() && bytes.iter().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

fn now() -> String {
    Utc::now().format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string()
}

fn read_json(path: &Path) -> AppResult<Value> {
    Ok(serde_json::from_str(&fs::read_to_string(path)?)?)
}

/// 쓰다가 끊겨도 파일이 반쯤 쓰인 상태로 남지 않게 옆에 쓰고 이름을 바꾼다
fn write_json(path: &Path, value: &Value) -> AppResult<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, format!("{}\n", serde_json::to_string_pretty(value)?))?;
    fs::rename(&tmp, path)?;
    Ok(())
}

fn remove(path: &Path) -> AppResult<()> {
    match fs::remove_file(path) {
        Err(err) if err.kind() != std::io::ErrorKind::NotFound => Err(err.into()),
        _ => Ok(()),
    }
}

fn text(v: Option<&Value>, max: usize, name: &str, required: bool) -> AppResult<String> {
    match v {
        None | Some(Value::Null) => {
            if required {
                Err(AppError::bad(format!("{name} 값이 필요합니다")))
            } else {
                Ok(String::new())
            }
        }
        Some(Value::String(s)) if s.is_empty() => {
            if required {
                Err(AppError::bad(format!("{name} 값이 필요합니다")))
            } else {
                Ok(String::new())
            }
        }
        Some(Value::String(s)) => Ok(s.trim().chars().take(max).collect()),
        Some(_) => Err(AppError::bad(format!("{name} 형식이 맞지 않습니다"))),
    }
}

fn s<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(Value::as_str).unwrap_or("")
}

pub fn strip_internal(value: Value) -> Value {
    match value {
        Value::Array(list) => Value::Array(list.into_iter().map(strip_internal).collect()),
        Value::Object(map) => Value::Object(map.into_iter().filter(|(k, _)| k != "internal").map(|(k, v)| (k, strip_internal(v))).collect()),
        other => other,
    }
}

/// 코멘트·기록 한 줄이 내부 메모(`internal: true`)인지
fn is_internal(v: &Value) -> bool {
    v.get("internal").and_then(Value::as_bool).unwrap_or(false)
}

/// 공유에서 뺀 코멘트(`include: false`)인지. 값이 없으면 공유 대상이다(확정 때와 같은 기준)
fn is_excluded(v: &Value) -> bool {
    v.get("include").and_then(Value::as_bool) == Some(false)
}

/// 내부용 보기가 없는 사람(고객)에게 보이는 코멘트: 내부 메모가 아니고 공유에서 빼지 않은 것.
/// 확정한 세션이면 확정본에 든 코멘트와 같다(웹 화면의 회의용 보기도 같은 기준으로 거른다)
fn customer_visible(c: &Value) -> bool {
    !is_internal(c) && !is_excluded(c)
}

/// 세션 기록에 남기는 코멘트 글의 앞부분(줄바꿈은 빈칸으로)
fn excerpt(text: &str, max: usize) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= max { flat } else { format!("{}…", flat.chars().take(max).collect::<String>()) }
}

/// 처리 결과의 작업 요약을 남은 처리 결과로 다시 쓴 것: `코멘트 2건 처리(반영 1 · 보류 1)`.
/// 웹 검토 화면(`shell/shell.js`의 `responsePlan`)도 회의용 보기에서 같은 꼴로 센다
fn plan_of(items: &Map<String, Value>) -> String {
    if items.is_empty() {
        return String::new();
    }
    let parts: Vec<String> = RESPONSE_STATUSES
        .iter()
        .map(|st| (st, items.values().filter(|v| s(v, "status") == *st).count()))
        .filter(|(_, n)| *n > 0)
        .map(|(st, n)| format!("{st} {n}"))
        .collect();
    if parts.is_empty() { format!("코멘트 {}건 처리", items.len()) } else { format!("코멘트 {}건 처리({})", items.len(), parts.join(" · ")) }
}

/// `01-설계-개요.md` 같은 글 문서 파일이면 앞의 두 자리 번호
fn prose_no(file: &str) -> Option<&str> {
    let b = file.as_bytes();
    (b.len() > 6 && b[0].is_ascii_digit() && b[1].is_ascii_digit() && b[2] == b'-' && file.ends_with(".md")).then(|| &file[..2])
}

/// 글 문서에서 내부 메모 묶음(`:::internal` ~ `:::`)을 뺀다. 닫는 줄이 없으면 문서 끝까지 뺀다(덜 빼는 쪽으로 틀리지 않게).
fn strip_internal_blocks(text: &str) -> String {
    let mut out: Vec<&str> = Vec::new();
    let mut inside = false;
    for line in text.split('\n') {
        if inside || line.trim() == ":::internal" {
            inside = if inside { line.trim() != ":::" } else { true };
            continue;
        }
        out.push(line);
    }
    let mut joined = out.join("\n");
    while joined.contains("\n\n\n") {
        joined = joined.replace("\n\n\n", "\n\n");
    }
    joined
}

/// `2026. 11. 17. 오후 6:18:41` — 확정본에 적는 한국 시각
fn korean_time(iso: &str) -> String {
    let Ok(utc) = DateTime::parse_from_rfc3339(iso) else { return iso.to_string() };
    let t = utc.with_timezone(&FixedOffset::east_opt(9 * 3600).unwrap());
    let (pm, hour) = t.hour12();
    format!("{} {} {}:{}", t.format("%Y. %-m. %-d."), if pm { "오후" } else { "오전" }, hour, t.format("%M:%S"))
}

impl Rv {
    fn versions(&self) -> PathBuf {
        self.root.join("versions")
    }
    fn data(&self, sub: &str) -> PathBuf {
        self.store.join(sub)
    }
    /// 읽을 파일을 찾는다. 서버가 맡은 것이 먼저, 없으면 저장소에 올라와 있는 것
    fn find(&self, sub: &str, file: &str) -> Option<PathBuf> {
        let own = self.store.join(sub).join(file);
        if own.is_file() {
            return Some(own);
        }
        let repo = self.repo_data.as_ref()?.join(sub).join(file);
        repo.is_file().then_some(repo)
    }
    /// 양쪽에 있는 파일 이름을 겹치지 않게 모은다
    fn names(&self, sub: &str) -> BTreeSet<String> {
        let mut out = BTreeSet::new();
        for dir in [Some(self.store.join(sub)), self.repo_data.as_ref().map(|d| d.join(sub))].into_iter().flatten() {
            if let Ok(entries) = fs::read_dir(dir) {
                out.extend(entries.flatten().filter(|e| e.path().is_file()).filter_map(|e| e.file_name().into_string().ok()));
            }
        }
        out
    }
    /// 서버가 맡고 있는 세션인지(저장소에만 있는 세션이 아닌지)
    fn owned(&self, id: &str) -> bool {
        self.store.join("sessions").join(format!("{id}.json")).is_file()
    }
    /// 고객에게 보일 버전을 정해 둔 프로젝트에서는 그 밖의 버전을 없는 것처럼 다룬다
    fn visible(&self, version: &str) -> bool {
        self.internal || self.settings.customer_versions.is_empty() || self.settings.customer_versions.iter().any(|v| v == version)
    }
    fn with_work(&self) -> bool {
        self.internal && self.settings.show_work
    }

    // ---- 설계 버전 -------------------------------------------------------

    pub fn version_dir(&self, id: &str) -> AppResult<PathBuf> {
        if id == "work" && self.with_work() {
            return Ok(self.root.join("design"));
        }
        if !valid_id(id) {
            return Err(AppError::bad("버전 이름이 맞지 않습니다"));
        }
        let dir = self.versions().join(id);
        // 보이지 않게 한 버전은 없는 버전과 똑같이 답한다(있다는 사실도 알리지 않는다)
        if !self.visible(id) || !dir.join("manifest.json").is_file() {
            return Err(AppError::not_found("없는 버전입니다"));
        }
        Ok(dir)
    }

    pub fn list_versions(&self) -> AppResult<Vec<Value>> {
        let mut list = Vec::new();
        let known = if self.internal { BTreeSet::new() } else { self.known_sessions() };
        if let Ok(entries) = fs::read_dir(self.versions()) {
            for entry in entries.flatten() {
                let manifest = entry.path().join("manifest.json");
                if !manifest.is_file() {
                    continue;
                }
                // 읽을 수 없는 버전은 건너뛴다(저장소에 잘못 올라온 파일 하나가 목록 전체를 막지 않게)
                let Ok(m) = read_json(&manifest) else { continue };
                if s(&m, "id") == entry.file_name().to_string_lossy() && self.visible(s(&m, "id")) {
                    list.push(if self.internal { m } else { Self::customer_manifest(m, &known) });
                }
            }
        }
        list.sort_by(|a, b| s(a, "createdAt").cmp(s(b, "createdAt")));
        if self.with_work() {
            let based = list.last().map(|m| m["id"].clone()).unwrap_or(Value::Null);
            list.push(json!({ "id": "work", "title": "작업본(내부 확인용)", "createdAt": now(), "basedOn": based, "work": true }));
        }
        Ok(list)
    }

    /// 이 프로젝트의 기록(세션, 확정본)에 있는 세션 번호
    fn known_sessions(&self) -> BTreeSet<String> {
        ["sessions", "inbox"]
            .into_iter()
            .flat_map(|sub| self.names(sub))
            .filter_map(|name| name.strip_suffix(".json").or_else(|| name.strip_suffix(".md")).map(str::to_string))
            .collect()
    }

    /// 내부용 보기가 없는 사람에게 보내는 버전 기록. 버전 메모는 빼고(설계 작업자가 적는 메모다),
    /// 반영한 세션 번호는 이 프로젝트의 기록에 있는 것만 남긴다(없는 번호가 고객에게 보이는 버전 기록에 나오지 않게)
    fn customer_manifest(mut manifest: Value, known: &BTreeSet<String>) -> Value {
        if let Some(map) = manifest.as_object_mut() {
            map.remove("note");
            if let Some(Value::Array(sessions)) = map.get_mut("sessions") {
                sessions.retain(|id| id.as_str().is_some_and(|id| known.contains(id)));
            }
        }
        manifest
    }

    pub fn model(&self, version: &str, want_internal: bool) -> AppResult<Value> {
        let model = read_json(&self.version_dir(version)?.join("model.json"))?;
        // 회의용 원본: 내부 메모와, 이미 만든 버전에 남은 기존 코드의 소스 경로를 뺀다(설계 문서 내보내기와 같은 거르기)
        Ok(if want_internal && self.internal { model } else { strip_legacy_paths(strip_internal(model)) })
    }

    /// 글로 쓰는 설계 문서(docs/*.md). 내부 메모 묶음은 내부용 보기에만 넣는다
    pub fn prose(&self, version: &str, want_internal: bool) -> AppResult<Value> {
        let folder = self.version_dir(version)?.join("docs");
        let mut files: Vec<String> = match fs::read_dir(&folder) {
            Ok(entries) => entries.flatten().filter_map(|e| e.file_name().into_string().ok()).filter(|f| prose_no(f).is_some()).collect(),
            Err(_) => Vec::new(),
        };
        files.sort();
        let internal = want_internal && self.internal;
        let mut out = Vec::new();
        for file in files {
            let raw = fs::read_to_string(folder.join(&file))?;
            out.push(json!({ "file": file, "no": prose_no(&file), "text": if internal { raw } else { strip_internal_blocks(&raw) } }));
        }
        Ok(Value::Array(out))
    }

    // ---- 세션 ------------------------------------------------------------

    fn session_path(&self, id: &str) -> AppResult<PathBuf> {
        if !valid_id(id) {
            return Err(AppError::bad("세션 이름이 맞지 않습니다"));
        }
        self.find("sessions", &format!("{id}.json")).ok_or_else(|| AppError::not_found("없는 세션입니다"))
    }

    fn load(&self, id: &str) -> AppResult<Value> {
        let session = read_json(&self.session_path(id)?)?;
        if !self.visible(s(&session, "versionId")) {
            return Err(AppError::not_found("없는 세션입니다"));
        }
        Ok(session)
    }

    fn save(&self, session: &Value) -> AppResult<()> {
        write_json(&self.data("sessions").join(format!("{}.json", s(session, "id"))), session)
    }

    /// 처리 결과는 작업자가 저장소에 쓴다. 저장소에 올라온 것이 먼저다
    fn response_file(&self, id: &str) -> Option<PathBuf> {
        let name = format!("{id}.json");
        let in_repo = self.repo_data.as_ref().map(|d| d.join("responses").join(&name)).filter(|f| f.is_file());
        in_repo.or_else(|| Some(self.store.join("responses").join(&name)).filter(|f| f.is_file()))
    }
    fn responses_of(&self, id: &str) -> AppResult<Option<Value>> {
        self.response_file(id).map(|file| read_json(&file)).transpose()
    }

    /// 화면에 내보낼 세션. 내부용 보기가 없는 사람에게는 내부 메모로 적은 코멘트를 빼고 몇 건을 뺐는지만 알린다.
    /// 공유에서 뺀 코멘트도 보내지 않는다(건수도 알리지 않는다). 그래서 확정한 세션은 확정본에 든 코멘트만 남는다.
    /// 뺀 코멘트의 처리 결과와 세션 기록(지운 내부 메모)도 함께 뺀다
    fn present(&self, mut session: Value) -> AppResult<Value> {
        let id = s(&session, "id").to_string();
        let mut hidden = 0;
        if !self.internal
            && let Some(list) = session.get_mut("comments").and_then(Value::as_array_mut) {
                let before = list.len();
                list.retain(|c| !is_internal(c));
                hidden = before - list.len();
                list.retain(|c| !is_excluded(c));
            }
        if !self.internal
            && let Some(log) = session.get_mut("log").and_then(Value::as_array_mut)
        {
            // 내부 메모·공유에서 뺀 코멘트를 지운 기록에는 그 글의 앞부분이 있다
            log.retain(customer_visible);
        }
        let responses = match self.responses_of(&id)? {
            Some(responses) if !self.internal => {
                let shown: BTreeSet<String> = session.get("comments").and_then(Value::as_array).map(|list| list.iter().map(|c| s(c, "id").to_string()).collect()).unwrap_or_default();
                self.visible_responses(responses, &shown)
            }
            other => other,
        };
        let map = session.as_object_mut().ok_or_else(|| AppError::bad("세션 형식이 맞지 않습니다"))?;
        map.insert("hiddenInternal".into(), json!(hidden));
        map.insert("responses".into(), responses.unwrap_or(Value::Null));
        Ok(session)
    }

    /// 내부용 보기가 없는 사람에게 보낼 처리 결과. 보이는 코멘트(`shown`)의 것만 남기고, 볼 수 없는 버전 이름은 뺀다.
    /// 내부 메모의 처리 결과를 뺐으면 작업 요약도 남은 것으로 다시 센다(내부 메모까지 센 건수가 고객 화면에 나오지 않게).
    /// 남은 것이 없으면 처리 결과가 없는 것으로 답한다
    fn visible_responses(&self, mut responses: Value, shown: &BTreeSet<String>) -> Option<Value> {
        let map = responses.as_object_mut()?;
        let mut items = match map.remove("items") {
            Some(Value::Object(items)) => items,
            _ => Map::new(),
        };
        let before = items.len();
        items.retain(|cid, _| shown.contains(cid));
        if items.is_empty() {
            return None;
        }
        for item in items.values_mut().filter_map(Value::as_object_mut) {
            if item.get("version").and_then(Value::as_str).is_some_and(|v| !self.visible(v)) {
                item.remove("version");
            }
        }
        if items.len() != before {
            map.insert("plan".into(), json!(plan_of(&items)));
        }
        if map.get("resultVersion").and_then(Value::as_str).is_some_and(|v| !v.is_empty() && !self.visible(v)) {
            map.insert("resultVersion".into(), json!(""));
        }
        map.insert("items".into(), Value::Object(items));
        Some(responses)
    }

    /// 이 사람에게 처리 결과가 보이는 세션인지. 내부용 보기가 없으면 보이는 코멘트의 처리 결과가 있을 때만이다
    fn has_visible_response(&self, id: &str, comments: &[Value]) -> bool {
        if self.internal {
            return self.response_file(id).is_some();
        }
        let shown: BTreeSet<String> = comments.iter().filter(|c| customer_visible(c)).map(|c| s(c, "id").to_string()).collect();
        matches!(self.responses_of(id), Ok(Some(r)) if r.get("items").and_then(Value::as_object).is_some_and(|items| items.keys().any(|k| shown.contains(k))))
    }

    pub fn session(&self, id: &str) -> AppResult<Value> {
        self.present(self.load(id)?)
    }

    /// 피드백 코멘트를 설계 원본 항목의 근거(`basis`)로 쓸 때의 값 `{ session, comment, label }`.
    /// 근거는 회의용 보기와 고객 원본(versions/)에 그대로 나오므로 서버가 정한다:
    /// - 없는 세션·코멘트, 폐기한 세션, 내부 메모로 적은 코멘트는 근거로 받지 않는다(400)
    /// - 근거는 확정본에 든 코멘트만 받는다: 확정해 공유하기 전(진행 중) 세션의 코멘트와 공유에서 뺀 코멘트는 400
    ///   (처리 결과 쓰기가 확정본에 없는 코멘트를 막는 것과 같은 규칙. 작업 입력은 확정본뿐이다)
    /// - 이름은 코멘트 본문이 아니라 세션 이름·회의 일자·발언자로 만든다(`화면 협의 1차(2026-11-17) 발주처 의견`)
    /// - 세션 이름에 회의 화면에 쓸 수 없는 낱말(`policy` 의 내부 표기)이 있으면 세션 번호로 만든다
    ///   (`피드백 세션 S-20261117-01(2026-11-17) 발주처 의견`). 그 이름을 원본에 쓰면 편집마다 검사에 걸려 반영되지 않는다
    pub fn comment_basis(&self, session_id: &str, comment_id: &str, policy: &CheckPolicy) -> AppResult<Value> {
        let missing = || AppError::bad(format!("근거로 고른 코멘트를 세션 기록에서 찾지 못했습니다: {session_id} · {comment_id}"));
        if !valid_id(session_id) || !valid_id(comment_id) {
            return Err(missing());
        }
        let session = self.load(session_id).map_err(|e| if e.status == axum::http::StatusCode::NOT_FOUND { missing() } else { e })?;
        if s(&session, "status") == "discarded" {
            return Err(AppError::bad("폐기한 세션의 코멘트는 근거로 쓸 수 없습니다"));
        }
        let comment = session.get("comments").and_then(Value::as_array).and_then(|list| list.iter().find(|c| s(c, "id") == comment_id)).ok_or_else(missing)?;
        if comment.get("internal").and_then(Value::as_bool).unwrap_or(false) {
            return Err(AppError::bad("내부 메모로 적은 코멘트는 근거로 쓸 수 없습니다(근거는 회의용 보기와 고객이 보는 원본에 나옵니다)"));
        }
        if s(&session, "status") != "shared" {
            return Err(AppError::bad(format!(
                "확정해 공유한 세션의 코멘트만 근거로 쓸 수 있습니다({session_id} 은 아직 확정 전입니다). 세션을 [피드백 확정 및 공유]로 확정한 뒤 다시 고르십시오"
            )));
        }
        if comment.get("include").and_then(Value::as_bool) == Some(false) {
            return Err(AppError::bad(format!("공유에서 뺀 코멘트({comment_id})는 근거로 쓸 수 없습니다. 확정본에 든 코멘트를 고르십시오")));
        }
        let who = if s(comment, "speaker") == "고객" { "발주처" } else { "우리" };
        let date = s(&session, "date");
        let named = format!("{}({date}) {who} 의견", s(&session, "title").trim());
        let label = if policy.visible_text_hit(&named).is_none() { named } else { format!("피드백 세션 {session_id}({date}) {who} 의견") };
        if let Some(hit) = policy.visible_text_hit(&label) {
            return Err(AppError::bad(format!("근거 이름 '{label}'에 회의 화면에 쓸 수 없는 낱말({hit})이 있어 근거로 쓸 수 없습니다")));
        }
        Ok(json!({ "session": session_id, "comment": comment_id, "label": label }))
    }

    pub fn list_sessions(&self) -> AppResult<Vec<Value>> {
        let mut list = Vec::new();
        for name in self.names("sessions") {
            if !name.ends_with(".json") {
                continue;
            }
            let Some(path) = self.find("sessions", &name) else { continue };
            // 읽을 수 없거나 이름과 안의 번호가 다른 파일은 건너뛴다
            let Ok(sess) = read_json(&path) else { continue };
            let id = s(&sess, "id");
            if name.strip_suffix(".json") != Some(id) || !self.visible(s(&sess, "versionId")) {
                continue;
            }
            let comments = sess.get("comments").and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]);
            // 건수도 보이는 것만 센다(내부 메모·공유에서 뺀 코멘트가 몇 건인지 고객이 건수로 알 수 없게)
            let count = comments.iter().filter(|c| self.internal || customer_visible(c)).count();
            list.push(json!({
                "id": id, "title": sess["title"], "date": sess["date"], "versionId": sess["versionId"], "status": sess["status"], "owner": sess["owner"],
                "count": count, "sharedAt": sess.get("sharedAt").cloned().unwrap_or(Value::Null),
                "hasResponse": self.has_visible_response(id, comments),
            }));
        }
        list.sort_by(|a, b| s(a, "id").cmp(s(b, "id")));
        Ok(list)
    }

    fn must_be_open(session: &Value) -> AppResult<()> {
        if s(session, "status") != "open" {
            return Err(AppError::conflict("이미 확정했거나 폐기한 세션은 고칠 수 없습니다"));
        }
        Ok(())
    }

    fn manager_only(&self, what: &str) -> AppResult<()> {
        if self.manage { Ok(()) } else { Err(AppError::forbidden(format!("{what}는 검토·확정 담당자가 합니다"))) }
    }

    pub fn create_session(&self, body: &Value) -> AppResult<Value> {
        self.manager_only("세션 만들기")?;
        let version = text(body.get("versionId"), 64, "기준 버전", true)?;
        if version == "work" {
            return Err(AppError::bad("작업본으로는 세션을 시작할 수 없습니다. 버전을 먼저 만드십시오"));
        }
        self.version_dir(&version)?;
        let date = text(body.get("date"), 10, "회의 일자", true)?;
        let d = date.as_bytes();
        let date_ok = d.len() == 10 && d.iter().enumerate().all(|(i, b)| if i == 4 || i == 7 { *b == b'-' } else { b.is_ascii_digit() });
        if !date_ok {
            return Err(AppError::bad("회의 일자 형식이 맞지 않습니다"));
        }
        let prefix = format!("S-{}-", date.replace('-', ""));
        // 저장소에 올라와 있는 세션과도 번호가 겹치지 않게 양쪽을 함께 센다
        let used = self.names("sessions").iter().filter(|name| name.starts_with(&prefix)).count();
        let at = now();
        let session = json!({
            "id": format!("{prefix}{:02}", used + 1),
            "title": text(body.get("title"), 100, "세션 이름", true)?,
            "date": date,
            "attendees": text(body.get("attendees"), 300, "참석자", false)?,
            "owner": text(body.get("owner"), 60, "담당자", true)?,
            "versionId": version,
            "status": "open",
            "createdAt": at,
            "sharedAt": null,
            "seq": 0,
            "comments": [],
            "log": [{ "at": at, "event": "세션 시작", "by": self.login }],
        });
        self.save(&session)?;
        self.set_meeting_session(s(&session, "id"))?; // 새로 만든 세션을 곧바로 회의 세션으로
        Ok(session)
    }

    // ---- 코멘트 ----------------------------------------------------------

    fn clean_target(t: Option<&Value>) -> AppResult<Value> {
        let t = t.filter(|v| v.is_object()).ok_or_else(|| AppError::bad("코멘트 대상이 필요합니다"))?;
        let kind = s(t, "type");
        if !TARGET_TYPES.contains(&kind) {
            return Err(AppError::bad("코멘트 대상 종류가 맞지 않습니다"));
        }
        Ok(json!({
            "type": kind,
            "id": text(t.get("id"), 120, "대상 번호", true)?,
            "label": text(t.get("label"), 200, "대상 이름", false)?,
            "screen": text(t.get("screen"), 40, "화면", false)?,
            "state": text(t.get("state"), 40, "상태", false)?,
            "context": text(t.get("context"), 200, "맥락", false)?,
        }))
    }

    fn apply_fields(&self, c: &mut Map<String, Value>, body: &Value, partial: bool) -> AppResult<()> {
        let has = |key: &str| body.get(key).is_some_and(|v| !v.is_null());
        if !partial || has("text") {
            c.insert("text".into(), json!(text(body.get("text"), 4000, "내용", true)?));
        }
        if !partial || has("kind") {
            let kind = s(body, "kind");
            if !KINDS.contains(&kind) {
                return Err(AppError::bad("코멘트 종류가 맞지 않습니다"));
            }
            c.insert("kind".into(), json!(kind));
        }
        // 내부용 보기가 없는 사람(고객)의 코멘트는 보낸 값과 상관없이 늘 '고객'의 말로 적는다(고칠 때도).
        // 그래야 확정본과 계약 근거에 고객의 말이 '우리' 의견으로 남지 않는다. 남의 코멘트를 고칠 때는 발언자를 그대로 둔다
        if !self.internal {
            let mine = c.get("author").and_then(|a| a.get("login")).and_then(Value::as_str) == Some(self.login.as_str());
            if mine {
                c.insert("speaker".into(), json!(default_speaker(false)));
            }
        } else if !partial || has("speaker") {
            let speaker = s(body, "speaker");
            if !SPEAKERS.contains(&speaker) {
                return Err(AppError::bad("발언자 구분이 맞지 않습니다"));
            }
            c.insert("speaker".into(), json!(speaker));
        }
        // 내부 메모 표시는 내부용 보기가 있는 사람만 정한다. 없는 사람이 내부 메모로 보내면 말없이 버리지 않고 알린다
        // (버리면 '우리끼리 메모'라고 적은 글이 회의용 목록과 확정본에 그대로 실린다)
        if has("internal") {
            let wanted = body["internal"].as_bool().unwrap_or(false);
            if self.internal {
                c.insert("internal".into(), json!(wanted));
            } else if wanted {
                return Err(AppError::bad("내부 메모는 내부용 보기 권한이 있는 사람만 씁니다. 회의에 보여도 되는 글로 적거나, 담당자에게 내부 메모로 남겨 달라고 요청하십시오"));
            }
        }
        if partial && has("include") {
            if !self.moderate {
                return Err(AppError::forbidden("공유 여부는 검토·확정 담당자가 정합니다"));
            }
            c.insert("include".into(), json!(body["include"].as_bool().unwrap_or(false)));
        }
        Ok(())
    }

    fn writer_only(&self) -> AppResult<()> {
        if self.write { Ok(()) } else { Err(AppError::forbidden("코멘트를 달 권한이 없습니다")) }
    }

    pub fn add_comment(&self, session_id: &str, body: &Value) -> AppResult<Value> {
        self.writer_only()?;
        let mut session = self.load(session_id)?;
        Self::must_be_open(&session)?;
        let seq = session.get("seq").and_then(Value::as_u64).unwrap_or(0) + 1;
        let mut c = Map::new();
        c.insert("id".into(), json!(format!("C-{seq:03}")));
        c.insert("target".into(), Self::clean_target(body.get("target"))?);
        c.insert("createdAt".into(), json!(now()));
        c.insert("updatedAt".into(), Value::Null);
        c.insert("include".into(), json!(true));
        c.insert("internal".into(), json!(false));
        c.insert("author".into(), json!({ "login": self.login, "name": self.name }));
        self.apply_fields(&mut c, body, false)?;
        let comment = Value::Object(c);
        session["seq"] = json!(seq);
        session["comments"].as_array_mut().ok_or_else(|| AppError::bad("세션 형식이 맞지 않습니다"))?.push(comment.clone());
        self.save(&session)?;
        Ok(comment)
    }

    /// 고치거나 지울 코멘트를 찾는다. 자기 코멘트가 아니면 담당자만 손댄다. 보이지 않는 코멘트는 없는 것으로 답한다.
    fn comment_index(&self, session: &Value, comment_id: &str) -> AppResult<usize> {
        let list = session.get("comments").and_then(Value::as_array).ok_or_else(|| AppError::bad("세션 형식이 맞지 않습니다"))?;
        let index = list.iter().position(|c| s(c, "id") == comment_id).ok_or_else(|| AppError::not_found("없는 코멘트입니다"))?;
        let c = &list[index];
        // 고객에게 보이지 않는 코멘트(내부 메모, 공유에서 뺀 코멘트)는 없는 것으로 답한다
        if !self.internal && !customer_visible(c) {
            return Err(AppError::not_found("없는 코멘트입니다"));
        }
        let mine = c.get("author").and_then(|a| a.get("login")).and_then(Value::as_str) == Some(self.login.as_str());
        if !self.moderate && !mine {
            return Err(AppError::forbidden("다른 사람이 단 코멘트는 고치거나 지울 수 없습니다"));
        }
        Ok(index)
    }

    pub fn update_comment(&self, session_id: &str, comment_id: &str, body: &Value) -> AppResult<Value> {
        self.writer_only()?;
        let mut session = self.load(session_id)?;
        Self::must_be_open(&session)?;
        let index = self.comment_index(&session, comment_id)?;
        let c = session["comments"][index].as_object_mut().ok_or_else(|| AppError::bad("코멘트 형식이 맞지 않습니다"))?;
        self.apply_fields(c, body, true)?;
        c.insert("updatedAt".into(), json!(now()));
        let comment = session["comments"][index].clone();
        self.save(&session)?;
        Ok(comment)
    }

    /// 코멘트를 지운다. 되돌릴 수 없으므로 세션 기록에 지운 코멘트의 번호, 글 앞부분, 지운 사람, 시각을 남긴다
    /// (담당자가 남의 코멘트를 지운 것도 나중에 알 수 있게). 내부 메모를 지운 기록은 내부용 보기에만 보인다
    pub fn delete_comment(&self, session_id: &str, comment_id: &str) -> AppResult<Value> {
        self.writer_only()?;
        let mut session = self.load(session_id)?;
        Self::must_be_open(&session)?;
        let index = self.comment_index(&session, comment_id)?;
        let removed = session["comments"].as_array_mut().unwrap().remove(index);
        let author = removed.get("author").cloned().unwrap_or(Value::Null);
        let written_by = author.get("name").and_then(Value::as_str).filter(|n| !n.is_empty()).or_else(|| author.get("login").and_then(Value::as_str)).unwrap_or("");
        let others = author.get("login").and_then(Value::as_str).is_some_and(|login| login != self.login);
        let mut event = format!("코멘트 삭제: {comment_id} \"{}\"", excerpt(s(&removed, "text"), 40));
        if others && !written_by.is_empty() {
            event.push_str(&format!(" (작성: {written_by})"));
        }
        let mut entry = json!({ "at": now(), "event": event, "by": self.login, "name": self.name, "comment": comment_id, "author": author, "internal": is_internal(&removed) });
        // 공유에서 뺀 코멘트를 지운 기록도 그 코멘트처럼 고객에게 보내지 않는다
        if is_excluded(&removed) {
            entry["include"] = json!(false);
        }
        match session.get_mut("log").and_then(Value::as_array_mut) {
            Some(log) => log.push(entry),
            None => session["log"] = json!([entry]),
        }
        self.save(&session)?;
        Ok(json!({ "ok": true }))
    }

    // ---- 확정 및 공유 ------------------------------------------------------

    fn inbox_files(&self, id: &str) -> [PathBuf; 2] {
        [self.data("inbox").join(format!("{id}.json")), self.data("inbox").join(format!("{id}.md"))]
    }

    fn log(&self, session: &mut Value, at: &str, event: String) {
        if let Some(log) = session.get_mut("log").and_then(Value::as_array_mut) {
            log.push(json!({ "at": at, "event": event, "by": self.login }));
        }
    }

    fn to_markdown(&self, sess: &Value, included: &[&Value], total: usize) -> AppResult<String> {
        let model = read_json(&self.version_dir(s(sess, "versionId"))?.join("model.json"))?;
        let screens = model.get("screens").and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]);
        let screen_of = |id: &str| screens.iter().find(|sc| s(sc, "id") == id);
        let attendees = s(sess, "attendees");
        let mut lines = vec![
            format!("# 피드백 세션 {} · {}", s(sess, "id"), s(sess, "title")),
            String::new(),
            format!("- 기준 버전: {}", s(sess, "versionId")),
            format!("- 회의 일자: {}", s(sess, "date")),
            format!("- 참석: {}", if attendees.is_empty() { "(적지 않음)" } else { attendees }),
            format!("- 검토·확정: {} ({})", s(sess, "owner"), korean_time(s(sess, "sharedAt"))),
            format!("- 코멘트: {}건 확정 (제외 {}건)", included.len(), total - included.len()),
            String::new(),
        ];
        // 글 문서에 단 코멘트는 문서별로, 그 밖에 화면이 없는 대상은 한 묶음으로 모은다
        let mut groups: Vec<(String, Vec<&Value>)> = Vec::new();
        for c in included {
            let t = &c["target"];
            let mut key = s(t, "screen").to_string();
            if key.is_empty() && s(t, "type") == "section" {
                key = s(t, "context").split(" · ").next().unwrap_or("").to_string();
            }
            if key.is_empty() {
                key = "화면에 속하지 않는 항목".to_string();
            }
            match groups.iter_mut().find(|(k, _)| *k == key) {
                Some((_, list)) => list.push(c),
                None => groups.push((key, vec![c])),
            }
        }
        for (key, list) in groups {
            lines.push(match screen_of(&key) {
                Some(sc) => format!("## {key} {}", s(sc, "title")),
                None => format!("## {key}"),
            });
            lines.push(String::new());
            for c in list {
                let t = &c["target"];
                let state = s(t, "state");
                let state_label = screen_of(s(t, "screen"))
                    .and_then(|sc| sc.get("states").and_then(Value::as_array))
                    .and_then(|states| states.iter().find(|st| s(st, "id") == state))
                    .map(|st| s(st, "label"))
                    .unwrap_or(state);
                let state_part = if state.is_empty() { String::new() } else { format!("상태 {state_label}") };
                let kind_tag = match s(t, "type") {
                    "interface" => "인터페이스",
                    "api-field" => "API 항목",
                    "entity" => "데이터 모델",
                    _ => "",
                };
                let place = [kind_tag, s(t, "id"), s(t, "label"), state_part.as_str(), s(t, "context")]
                    .into_iter()
                    .filter(|x| !x.is_empty())
                    .collect::<Vec<_>>()
                    .join(" · ");
                let author = c.get("author").and_then(|a| a.get("name")).and_then(Value::as_str).filter(|n| !n.is_empty()).map(|n| format!(" · {n}")).unwrap_or_default();
                let internal = if c.get("internal").and_then(Value::as_bool).unwrap_or(false) { " · 내부" } else { "" };
                lines.push(format!("### {} [{} · {}{author}{internal}] {place}", s(c, "id"), s(c, "kind"), s(c, "speaker")));
                lines.push(String::new());
                lines.push(s(c, "text").to_string());
                lines.push(String::new());
            }
        }
        Ok(lines.join("\n"))
    }

    pub fn share(&self, session_id: &str) -> AppResult<Value> {
        self.manager_only("확정·공유·취소·폐기")?;
        let mut session = self.load(session_id)?;
        Self::must_be_open(&session)?;
        let total = session["comments"].as_array().map(Vec::len).unwrap_or(0);
        if total == 0 {
            return Err(AppError::bad("코멘트가 없는 세션은 공유할 수 없습니다"));
        }
        let at = now();
        session["status"] = json!("shared");
        session["sharedAt"] = json!(at);
        self.log(&mut session, &at, "피드백 확정 및 공유".into());
        let included: Vec<&Value> = session["comments"].as_array().unwrap().iter().filter(|c| c.get("include").and_then(Value::as_bool) != Some(false)).collect();
        let [json_file, md_file] = self.inbox_files(session_id);
        let keys = ["id", "title", "date", "attendees", "owner", "versionId", "sharedAt"];
        let head: Map<String, Value> = keys.iter().map(|k| (k.to_string(), session.get(*k).cloned().unwrap_or(Value::Null))).collect();
        write_json(&json_file, &json!({ "session": head, "excluded": total - included.len(), "comments": included }))?;
        fs::write(&md_file, self.to_markdown(&session, &included, total)?)?;
        remove(&self.data("inbox").join(format!("{session_id}.withdrawn.json")))?;
        self.save(&session)?;
        self.present(session)
    }

    pub fn unshare(&self, session_id: &str) -> AppResult<Value> {
        self.manager_only("확정·공유·취소·폐기")?;
        let mut session = self.load(session_id)?;
        if s(&session, "status") != "shared" {
            return Err(AppError::conflict("공유한 세션만 공유를 취소할 수 있습니다"));
        }
        if self.responses_of(session_id)?.is_some() {
            return Err(AppError::conflict("이미 반영 작업을 시작한 세션입니다. 새 세션을 열거나 세션을 폐기하십시오"));
        }
        for file in self.inbox_files(session_id) {
            remove(&file)?;
        }
        session["status"] = json!("open");
        session["sharedAt"] = Value::Null;
        self.log(&mut session, &now(), "공유 취소".into());
        self.save(&session)?;
        self.present(session)
    }

    pub fn discard(&self, session_id: &str, body: &Value) -> AppResult<Value> {
        self.manager_only("확정·공유·취소·폐기")?;
        let mut session = self.load(session_id)?;
        if s(&session, "status") == "discarded" {
            return Err(AppError::conflict("이미 폐기한 세션입니다"));
        }
        let reason = text(body.get("reason"), 300, "사유", false)?;
        let was_shared = s(&session, "status") == "shared";
        for file in self.inbox_files(session_id) {
            remove(&file)?;
        }
        let at = now();
        session["status"] = json!("discarded");
        session["discardedAt"] = json!(at);
        session["discardReason"] = json!(reason);
        self.log(&mut session, &at, if reason.is_empty() { "세션 폐기".into() } else { format!("세션 폐기: {reason}") });
        // 이미 공유했던 세션이면 작업자가 알 수 있게 철회 표시를 남긴다
        if was_shared {
            write_json(&self.data("inbox").join(format!("{session_id}.withdrawn.json")), &json!({ "sessionId": session_id, "versionId": session["versionId"], "discardedAt": at, "reason": reason }))?;
        }
        self.save(&session)?;
        self.present(session)
    }

    // ---- 회의 세션 --------------------------------------------------------

    fn meeting_file(&self) -> PathBuf {
        self.store.join("meeting-session.json")
    }

    /// 있고, 보이고, 진행 중일 때만 알린다(확정·폐기된 세션으로 구성원을 보내지 않는다)
    pub fn meeting_session(&self) -> Option<String> {
        let id = read_json(&self.meeting_file()).ok()?.get("sessionId")?.as_str()?.to_string();
        let session = self.load(&id).ok()?;
        (s(&session, "status") == "open").then_some(id)
    }

    fn set_meeting_session(&self, id: &str) -> AppResult<()> {
        write_json(&self.meeting_file(), &json!({ "sessionId": id, "at": now() }))
    }

    pub fn choose_meeting_session(&self, body: &Value) -> AppResult<Value> {
        self.manager_only("회의 세션 정하기")?;
        let id = text(body.get("sessionId"), 64, "세션", true)?;
        let session = self.load(&id)?;
        Self::must_be_open(&session)?;
        self.set_meeting_session(&id)?;
        Ok(json!({ "meetingSession": id }))
    }

    pub fn state(&self) -> AppResult<Value> {
        Ok(json!({
            "versions": self.list_versions()?,
            "sessions": self.list_sessions()?,
            "meeting": !self.internal,
            "team": true,
            // canComment: 코멘트를 달 수 있는지. 화면이 할 수 없는 일을 안내하지 않게 알린다
            "viewer": { "role": if self.manage { "owner" } else { "member" }, "name": self.name, "login": self.login, "canComment": self.write },
            "meetingSession": self.meeting_session(),
        }))
    }

    // ---- 확정된 피드백(작업자가 읽는 곳) --------------------------------------

    pub fn inbox(&self) -> AppResult<Vec<feedev_core::InboxItem>> {
        let mut out = Vec::new();
        for name in self.names("inbox") {
            let (id, withdrawn) = match (name.strip_suffix(".withdrawn.json"), name.strip_suffix(".json")) {
                (Some(id), _) => (id, true),
                (None, Some(id)) => (id, false),
                _ => continue,
            };
            // 서버가 맡은 세션은 서버 쪽 확정본만 본다. 공유를 취소했는데 저장소에 남아 있는 예전 확정본을 보이지 않게
            let file = if self.owned(id) { Some(self.store.join("inbox").join(&name)).filter(|f| f.is_file()) } else { self.find("inbox", &name) };
            let Some(file) = file else { continue };
            let Ok(v) = read_json(&file) else { continue };
            if withdrawn {
                out.push(feedev_core::InboxItem { session_id: id.into(), title: String::new(), date: String::new(), version_id: s(&v, "versionId").into(), shared_at: String::new(), count: 0, withdrawn: true, has_response: false, markdown: format!("폐기된 세션입니다. 사유: {}", s(&v, "reason")) });
                continue;
            }
            let head = &v["session"];
            let markdown = file.with_extension("md");
            out.push(feedev_core::InboxItem {
                session_id: id.into(),
                title: s(head, "title").into(),
                date: s(head, "date").into(),
                version_id: s(head, "versionId").into(),
                shared_at: s(head, "sharedAt").into(),
                count: v["comments"].as_array().map(Vec::len).unwrap_or(0),
                withdrawn: false,
                has_response: self.response_file(id).is_some(),
                markdown: fs::read_to_string(markdown).unwrap_or_default(),
            });
        }
        Ok(out)
    }

    // ---- 처리 결과(작업자가 쓰는 곳) --------------------------------------------

    /// 확정한 세션의 코멘트별 처리 결과를 적는다. 회의용 보기에 그대로 나오는 글이라 내부 표기가 있으면 받지 않는다.
    pub fn write_responses(&self, session_id: &str, body: &feedev_core::Responses) -> AppResult<Value> {
        let session = self.load(session_id)?;
        if s(&session, "status") != "shared" {
            return Err(AppError::conflict("확정해 공유한 세션에만 처리 결과를 적을 수 있습니다"));
        }
        let comments = session.get("comments").and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]);
        // 확정본에 들어간 코멘트만 받는다(공유에서 뺀 코멘트는 작업자에게 전달되지 않았다).
        // 내부 메모의 처리 결과는 고객에게 보내지 않으므로(present) 글을 비워도 되고 내부 표기 검사도 하지 않는다
        let confirmed: std::collections::BTreeMap<&str, bool> = comments.iter().filter(|c| c.get("include").and_then(Value::as_bool) != Some(false)).map(|c| (s(c, "id"), is_internal(c))).collect();
        let version_exists = |v: &str| valid_id(v) && self.versions().join(v).join("manifest.json").is_file();
        let policy = feedev_core::design::check::CheckPolicy::load(&self.root.join("design"));
        let external = |place: &str, text: &str| match policy.leak_in(text) {
            Some(hit) => Err(AppError::bad(format!("{place}: 내부 표기 '{hit}' 가 있습니다. 처리 결과는 고객에게 그대로 보입니다"))),
            None => Ok(()),
        };
        let mut items = Map::new();
        for (cid, raw) in &body.items {
            let Some(&internal) = confirmed.get(cid.as_str()) else {
                return Err(AppError::bad(format!("{cid}: 확정본에 없는 코멘트입니다")));
            };
            let item: feedev_core::ResponseItem = serde_json::from_value(raw.clone()).map_err(|_| AppError::bad(format!("{cid}: 처리 결과의 형식이 맞지 않습니다")))?;
            if !feedev_core::RESPONSE_STATUSES.contains(&item.status.as_str()) {
                return Err(AppError::bad(format!("{cid}: 처리 구분은 {} 중 하나여야 합니다", feedev_core::RESPONSE_STATUSES.join(", "))));
            }
            let note: String = item.note.trim().chars().take(2000).collect();
            if note.is_empty() && !internal {
                return Err(AppError::bad(format!("{cid}: 처리 결과의 글을 적으십시오")));
            }
            if !internal {
                external(cid, &note)?;
            }
            let version = item.version.trim();
            if !version.is_empty() && !version_exists(version) {
                return Err(AppError::bad(format!("{cid}: 없는 버전입니다({version})")));
            }
            let mut out = Map::new();
            out.insert("status".into(), json!(item.status));
            if !version.is_empty() {
                out.insert("version".into(), json!(version));
            }
            out.insert("note".into(), json!(note));
            let refs: Vec<String> = item.refs.iter().map(|r| r.trim().chars().take(80).collect::<String>()).filter(|r| !r.is_empty()).take(100).collect();
            if !refs.is_empty() {
                out.insert("refs".into(), json!(refs));
            }
            items.insert(cid.clone(), Value::Object(out));
        }
        if items.is_empty() {
            return Err(AppError::bad("처리 결과가 한 건도 없습니다"));
        }
        let plan: String = body.plan.trim().chars().take(300).collect();
        external("작업 계획", &plan)?;
        let result_version = body.result_version.trim();
        if !result_version.is_empty() && !version_exists(result_version) {
            return Err(AppError::bad(format!("없는 결과 버전입니다({result_version})")));
        }
        let saved = json!({ "sessionId": session_id, "plan": plan, "resultVersion": result_version, "respondedAt": now(), "items": items });
        write_json(&self.data("responses").join(format!("{session_id}.json")), &saved)?;
        Ok(saved)
    }

    // ---- 저장소에 올리기 -----------------------------------------------------

    /// 확정한(또는 확정했다가 폐기한) 세션을 저장소에 올릴 때 넣고 뺄 파일. 경로는 설계 원본 폴더를 기준으로 한다.
    /// 세션 기록과 확정본을 넣고, 지금 없는 것(공유했다가 폐기해 사라진 확정본)은 저장소에서도 뺀다.
    pub fn publish_files(&self, id: &str) -> AppResult<(Value, Vec<crate::gitcmd::PublishFile>)> {
        self.manager_only("저장소에 올리기")?;
        if !valid_id(id) {
            return Err(AppError::bad("세션 이름이 맞지 않습니다"));
        }
        if !self.owned(id) {
            return Err(match self.find("sessions", &format!("{id}.json")) {
                Some(_) => AppError::conflict("이 세션은 저장소에 올라와 있는 그대로입니다. 올릴 것이 없습니다"),
                None => AppError::not_found("없는 세션입니다"),
            });
        }
        let session = self.load(id)?;
        let inbox = self.store.join("inbox");
        let names = [format!("{id}.json"), format!("{id}.md"), format!("{id}.withdrawn.json")];
        let confirmed = inbox.join(&names[0]).is_file() || inbox.join(&names[2]).is_file();
        if s(&session, "status") == "open" || !confirmed {
            return Err(AppError::conflict("확정해 공유한 세션만 저장소에 올릴 수 있습니다"));
        }
        let mut files = vec![(format!("data/sessions/{id}.json"), Some(fs::read(self.store.join("sessions").join(&names[0]))?))];
        for name in names {
            let file = inbox.join(&name);
            files.push((format!("data/inbox/{name}"), if file.is_file() { Some(fs::read(file)?) } else { None }));
        }
        Ok((session, files))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn korean_time_matches_the_old_tool() {
        assert_eq!(korean_time("2026-11-17T09:18:41.307Z"), "2026. 11. 17. 오후 6:18:41");
        assert_eq!(korean_time("2026-01-05T15:05:09.000Z"), "2026. 1. 6. 오전 12:05:09");
    }

    #[test]
    fn strips_internal_blocks_to_the_end_when_unclosed() {
        assert_eq!(strip_internal_blocks("a\n:::internal\n비밀\n:::\nb"), "a\nb");
        assert_eq!(strip_internal_blocks("a\n:::internal\n비밀\nb"), "a");
    }

    #[test]
    fn strips_internal_keys_at_any_depth() {
        let v = strip_internal(json!({ "a": 1, "internal": { "note": "x" }, "list": [{ "internal": 1, "b": 2 }] }));
        assert_eq!(v, json!({ "a": 1, "list": [{ "b": 2 }] }));
    }

    #[test]
    fn ids_cannot_escape_the_folder() {
        assert!(valid_id("v0.25") && valid_id("S-20261117-01"));
        assert!(!valid_id("../x") && !valid_id(".hidden") && !valid_id("a/b") && !valid_id(""));
    }

    /// 검토 폴더 하나(버전 v1, 확정한 세션 S-1 과 진행 중인 세션 S-2)를 두고, 같은 폴더를 보는 손잡이를 권한별로 만든다
    fn review_root(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("feedev-review-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("versions/v1")).unwrap();
        fs::create_dir_all(root.join("data/sessions")).unwrap();
        fs::create_dir_all(root.join("data/responses")).unwrap();
        let manifest = json!({ "id": "v1", "title": "첫 버전", "createdAt": "2026-11-29T00:00:00.000Z", "basedOn": null, "sessions": ["S-1", "S-29991231-99"], "note": "급히 반영, 시험 전", "treeHash": "x" });
        fs::write(root.join("versions/v1/manifest.json"), manifest.to_string()).unwrap();
        // 예전 초안의 자리(화면 맨 위 asIsSource, 인터페이스 asIs.file)와 지금 초안의 자리(internal.asIsSource, asIs.internal.file)를 함께 둔다
        let model = json!({
            "meta": { "internal": { "draft": { "analysisId": "a-1", "source": { "folder": "legacy-order", "commit": "a5ac5b2" } } } },
            "screens": [
                { "id": "UI-EX-010", "title": "목록", "asIsSource": "src/main/resources/templates/list.html", "internal": { "note": "내부" } },
                { "id": "UI-EX-020", "title": "상세", "internal": { "asIsSource": "src/main/resources/templates/detail.html", "note": "기존 화면", "key": "asis:src/main/resources/templates/detail.html" } }
            ],
            "planned": [{ "id": "UI-EX-910", "title": "보류 화면", "status": "보류", "internal": { "asIsSource": "src/main/resources/templates/fragments/header.html" } }],
            "interfaces": [
                { "id": "IF-EX-01", "method": "GET", "path": "/api/x", "asIs": { "method": "GET", "path": "/api/x", "file": "src/main/java/XController.java", "disposition": "현행 유지" } },
                { "id": "IF-EX-02", "method": "GET", "path": "/api/y", "asIs": "GET /api/y (src/YController.java)" },
                { "id": "IF-EX-03", "method": "GET", "path": "/api/z", "asIs": { "method": "GET", "path": "/api/z", "disposition": "현행 유지", "internal": { "file": "src/main/java/ZController.java", "line": 12, "handler": "list" } },
                  "internal": { "key": "ep:GET /api/z", "note": "접근 기준: 기존 보안 설정 /api/** 인증 필요 (src/main/java/SecurityConfig.java:6)" } }
            ],
            // 예전 초안은 요구사항 출처와 데이터 모델 설명에도 코드 파일 경로를 적었다. 자료에서 온 출처는 그대로 둔다
            "requirements": [
                { "id": "RQ-EX-01", "text": "주문 목록 조회", "source": "src/main/java/com/acme/order/web/OrderController.java" },
                { "id": "RQ-EX-02", "text": "주문 취소", "source": "계약서 별첨 1의 2.(주문)" },
                { "id": "RQ-EX-03", "text": "고객 조회", "source": "기존 시스템 고객 기능", "internal": { "source": "src/main/java/CustomerController.java" } }
            ],
            "entities": [
                { "id": "ENT-EX-01", "name": "Order", "table": "orders", "desc": "기존 코드 src/main/resources/schema.sql 에서 추출한 데이터 모델" },
                { "id": "ENT-EX-02", "name": "Customer", "table": "customers", "desc": "기존 시스템에서 쓰던 고객 데이터", "internal": { "note": "기존 코드 schema.sql 에서 읽은 데이터 모델" } }
            ],
            "internal": { "legacyStack": [{ "kind": "프레임워크", "name": "Spring Boot", "file": "pom.xml" }], "opsDependencies": [{ "kind": "메일", "file": "src/main/resources/application.properties", "line": 4 }], "partialAnalysis": false }
        });
        fs::write(root.join("versions/v1/model.json"), model.to_string()).unwrap();
        let comment = |id: &str, internal: bool, login: &str, speaker: &str, text: &str| json!({ "id": id, "target": { "type": "general", "id": "GENERAL" }, "kind": "의견", "speaker": speaker, "internal": internal, "include": true, "text": text, "author": { "login": login, "name": login } });
        let session = |id: &str, status: &str| json!({
            "id": id, "title": "화면 협의", "date": "2026-11-29", "attendees": "", "owner": "시험 담당", "versionId": "v1", "status": status,
            "createdAt": "2026-11-29T00:00:00.000Z", "sharedAt": null, "seq": 3, "log": [{ "at": "2026-11-29T00:00:00.000Z", "event": "세션 시작", "by": "admin@test.example" }],
            // C-001 은 고객이 단 코멘트인데 예전 기본값 때문에 '우리'로 남은 것
            "comments": [comment("C-001", false, "cust@test.example", "우리", "목록에 건수를 보여 주세요"), comment("C-002", true, "dev@test.example", "우리", "내부 메모: 원가 문제로 미룸")]
        });
        fs::write(root.join("data/sessions/S-1.json"), session("S-1", "shared").to_string()).unwrap();
        fs::write(root.join("data/sessions/S-2.json"), session("S-2", "open").to_string()).unwrap();
        let responses = json!({ "sessionId": "S-1", "plan": "코멘트 2건 반영", "resultVersion": "v1", "respondedAt": "2026-11-29T01:00:00.000Z",
            "items": { "C-001": { "status": "반영", "version": "v1", "note": "건수를 목록 위에 보임" }, "C-002": { "status": "보류", "note": "Codex 리뷰 뒤 다시 봄" } } });
        fs::write(root.join("data/responses/S-1.json"), responses.to_string()).unwrap();
        root
    }

    fn rv(root: &Path, who: &str) -> Rv {
        let internal = who != "cust";
        Rv { root: root.to_path_buf(), store: root.join("data"), repo_data: None, internal, manage: who == "admin", moderate: who == "admin", write: true, login: format!("{who}@test.example"), name: format!("시험 {who}"), settings: Default::default() }
    }

    /// 내부 메모의 처리 결과 글과 그 건수는 고객이 받는 세션 응답에 실리지 않는다(UX-14)
    #[test]
    fn customers_do_not_receive_responses_of_internal_memos() {
        let root = review_root("responses");
        let cust = rv(&root, "cust").session("S-1").unwrap();
        assert_eq!(cust["hiddenInternal"], 1);
        let items = cust["responses"]["items"].as_object().unwrap();
        assert_eq!(items.keys().collect::<Vec<_>>(), ["C-001"]);
        assert_eq!(cust["responses"]["plan"], "코멘트 1건 처리(반영 1)", "{cust}");
        assert!(!cust.to_string().contains("Codex"), "{cust}");
        // 내부용 보기는 그대로 받는다
        let dev = rv(&root, "dev").session("S-1").unwrap();
        assert_eq!(dev["responses"]["plan"], "코멘트 2건 반영");
        assert!(dev["responses"]["items"]["C-002"]["note"].as_str().unwrap().contains("Codex"));
        // 고객에게 보일 버전을 정해 두면 그 밖의 버전 이름은 처리 결과에서도 빠진다
        let mut hidden = rv(&root, "cust");
        hidden.settings.customer_versions = vec!["v0".into()];
        let only = hidden.visible_responses(read_json(&root.join("data/responses/S-1.json")).unwrap(), &BTreeSet::from(["C-001".to_string()])).unwrap();
        assert!(only["items"]["C-001"].get("version").is_none() && only["resultVersion"] == "", "{only}");
        // 보이는 코멘트의 처리 결과가 없으면 처리 결과가 없는 것으로 답하고, 목록에도 그렇게 알린다
        fs::write(root.join("data/responses/S-1.json"), json!({ "sessionId": "S-1", "plan": "1건 보류", "items": { "C-002": { "status": "보류", "note": "내부" } } }).to_string()).unwrap();
        assert!(rv(&root, "cust").session("S-1").unwrap()["responses"].is_null());
        let listed = rv(&root, "cust").list_sessions().unwrap();
        assert_eq!(listed.iter().find(|x| x["id"] == "S-1").unwrap()["hasResponse"], false);
        assert_eq!(rv(&root, "dev").list_sessions().unwrap().iter().find(|x| x["id"] == "S-1").unwrap()["hasResponse"], true);
        fs::remove_dir_all(root).unwrap();
    }

    /// 공유에서 뺀 코멘트(include=false)는 고객이 받는 세션 응답·목록 건수·처리 결과에 없고, 고객이 고치거나 지울 수도 없다.
    /// 확정한 세션은 확정본에 든 코멘트만 남는다. 웹이 거르는 데만 기대지 않는다
    #[test]
    fn customers_do_not_receive_comments_left_out_of_sharing() {
        let root = review_root("excluded");
        let dropped = json!({ "id": "C-003", "target": { "type": "general", "id": "GENERAL" }, "kind": "의견", "speaker": "고객", "internal": false, "include": false, "text": "회의에서 철회한 요청", "author": { "login": "cust@test.example", "name": "cust" } });
        for id in ["S-1", "S-2"] {
            let file = root.join(format!("data/sessions/{id}.json"));
            let mut session = read_json(&file).unwrap();
            session["comments"].as_array_mut().unwrap().push(dropped.clone());
            fs::write(&file, session.to_string()).unwrap();
        }
        let mut responses = read_json(&root.join("data/responses/S-1.json")).unwrap();
        responses["items"]["C-003"] = json!({ "status": "보류", "note": "철회한 요청이라 반영하지 않음" });
        fs::write(root.join("data/responses/S-1.json"), responses.to_string()).unwrap();

        let cust = rv(&root, "cust");
        let shared = cust.session("S-1").unwrap();
        let ids: Vec<&str> = shared["comments"].as_array().unwrap().iter().map(|c| c["id"].as_str().unwrap()).collect();
        assert_eq!(ids, ["C-001"], "확정 세션은 확정본에 든 고객 코멘트만: {shared}");
        assert_eq!(shared["hiddenInternal"], 1, "공유에서 뺀 코멘트는 건수도 알리지 않음");
        assert!(!shared.to_string().contains("철회한 요청"), "{shared}");
        assert_eq!(shared["responses"]["items"].as_object().unwrap().keys().collect::<Vec<_>>(), ["C-001"]);
        assert_eq!(shared["responses"]["plan"], "코멘트 1건 처리(반영 1)");
        let open = cust.session("S-2").unwrap();
        assert_eq!(open["comments"].as_array().unwrap().iter().map(|c| c["id"].as_str().unwrap()).collect::<Vec<_>>(), ["C-001"]);
        let counts = |who: &str| rv(&root, who).list_sessions().unwrap().iter().map(|x| (x["id"].as_str().unwrap().to_string(), x["count"].as_u64().unwrap())).collect::<Vec<_>>();
        assert_eq!(counts("cust"), [("S-1".to_string(), 1), ("S-2".to_string(), 1)]);
        assert_eq!(counts("dev"), [("S-1".to_string(), 3), ("S-2".to_string(), 3)]);
        // 보이지 않는 코멘트는 자기가 단 것이어도 없는 것으로 답한다(진행 중 세션)
        assert_eq!(cust.update_comment("S-2", "C-003", &json!({ "text": "다시 고침" })).unwrap_err().status, axum::http::StatusCode::NOT_FOUND);
        assert_eq!(cust.delete_comment("S-2", "C-003").unwrap_err().status, axum::http::StatusCode::NOT_FOUND);
        // 내부용 보기는 그대로 받는다(웹이 '공유 제외' 표시와 함께 보인다)
        let dev = rv(&root, "dev").session("S-1").unwrap();
        assert_eq!(dev["comments"].as_array().unwrap().len(), 3);
        assert_eq!(dev["responses"]["items"]["C-003"]["status"], "보류");
        // 담당자가 공유에서 뺀 코멘트를 지우면 그 기록(번호·글 앞부분)도 고객에게 가지 않는다
        rv(&root, "admin").delete_comment("S-2", "C-003").unwrap();
        let cust_log = cust.session("S-2").unwrap()["log"].to_string();
        assert!(!cust_log.contains("C-003") && !cust_log.contains("철회한 요청") && cust_log.contains("세션 시작"), "{cust_log}");
        assert!(rv(&root, "dev").session("S-2").unwrap()["log"].to_string().contains("C-003"), "내부용 보기에는 지운 기록이 보임");
        fs::remove_dir_all(root).unwrap();
    }

    /// 내부 메모 코멘트의 처리 결과는 글을 비워도 되고 내부 표기 검사도 받지 않는다(고객에게 가지 않으므로)
    #[test]
    fn responses_of_internal_memos_need_no_text() {
        let root = review_root("internal-note");
        let dev = rv(&root, "dev");
        let body = |items: Value| feedev_core::Responses { plan: "코멘트 처리".into(), items: items.as_object().unwrap().clone(), ..Default::default() };
        let saved = dev.write_responses("S-1", &body(json!({ "C-001": { "status": "반영", "note": "건수를 보임" }, "C-002": { "status": "보류", "note": "" } }))).unwrap();
        assert_eq!(saved["items"]["C-002"]["status"], "보류");
        dev.write_responses("S-1", &body(json!({ "C-002": { "status": "보류", "note": "Claude 로 다시 볼 것" } }))).unwrap();
        let err = dev.write_responses("S-1", &body(json!({ "C-001": { "status": "반영", "note": " " } }))).unwrap_err();
        assert!(err.message.contains("글을 적으십시오"), "{}", err.message);
        let err = dev.write_responses("S-1", &body(json!({ "C-001": { "status": "반영", "note": "Claude 가 고침" } }))).unwrap_err();
        assert!(err.message.contains("내부 표기"), "{}", err.message);
        fs::remove_dir_all(root).unwrap();
    }

    /// 고객이 내부 메모로 보내면 말없이 버리지 않고 400, 고객의 코멘트는 늘 '고객'의 말로 남는다(UX-15·UX-16)
    #[test]
    fn customers_cannot_write_internal_memos_and_always_speak_as_customer() {
        let root = review_root("speaker");
        let target = json!({ "type": "general", "id": "GENERAL" });
        let cust = rv(&root, "cust");
        let err = cust.add_comment("S-2", &json!({ "target": target, "text": "(우리끼리 메모)", "kind": "의견", "speaker": "고객", "internal": true })).unwrap_err();
        assert_eq!(err.status, axum::http::StatusCode::BAD_REQUEST);
        assert!(err.message.contains("내부용 보기 권한"), "{}", err.message);
        let c = cust.add_comment("S-2", &json!({ "target": target, "text": "고객 의견", "kind": "의견", "speaker": "우리", "internal": false })).unwrap();
        assert_eq!((c["speaker"].as_str(), c["internal"].as_bool()), (Some("고객"), Some(false)));
        // 예전에 '우리'로 잘못 남은 자기 코멘트도 고치면 '고객'이 된다
        let edited = cust.update_comment("S-2", "C-001", &json!({ "text": "목록에 건수(수정)" })).unwrap();
        assert_eq!(edited["speaker"], "고객");
        assert_eq!(cust.update_comment("S-2", "C-001", &json!({ "internal": true })).unwrap_err().status, axum::http::StatusCode::BAD_REQUEST);
        // 내부용 보기가 있는 사람은 고른 발언자와 내부 메모 표시가 그대로 남는다
        let dev = rv(&root, "dev");
        let ours = dev.add_comment("S-2", &json!({ "target": target, "text": "실호출 결과 응답이 다름", "kind": "결정 필요", "speaker": "우리", "internal": true })).unwrap();
        assert_eq!((ours["speaker"].as_str(), ours["internal"].as_bool()), (Some("우리"), Some(true)));
        let quoted = dev.add_comment("S-2", &json!({ "target": target, "text": "고객이 회의에서 한 말", "kind": "의견", "speaker": "고객" })).unwrap();
        assert_eq!(quoted["speaker"], "고객");
        fs::remove_dir_all(root).unwrap();
    }

    /// 코멘트를 지우면 세션 기록에 번호·글 앞부분·지운 사람·시각이 남는다. 내부 메모를 지운 기록은 고객에게 보이지 않는다(UX-47)
    #[test]
    fn deleting_a_comment_is_recorded_in_the_session_log() {
        let root = review_root("delete");
        let admin = rv(&root, "admin");
        admin.delete_comment("S-2", "C-001").unwrap();
        admin.delete_comment("S-2", "C-002").unwrap();
        let log = admin.session("S-2").unwrap()["log"].as_array().unwrap().clone();
        let gone = log.iter().find(|e| e["comment"] == "C-001").unwrap();
        assert_eq!(gone["event"], "코멘트 삭제: C-001 \"목록에 건수를 보여 주세요\" (작성: cust@test.example)", "{gone}");
        assert!(gone["by"] == "admin@test.example" && gone["at"].as_str().is_some_and(|t| t.ends_with('Z')) && gone["internal"] == false, "{gone}");
        let cust_log = rv(&root, "cust").session("S-2").unwrap()["log"].clone();
        assert!(cust_log.to_string().contains("C-001") && !cust_log.to_string().contains("C-002") && !cust_log.to_string().contains("원가"), "{cust_log}");
        assert_eq!(excerpt("가\n나  다", 5), "가 나 다");
        assert_eq!(excerpt("가나다라", 2), "가나…");
        fs::remove_dir_all(root).unwrap();
    }

    /// 근거(basis)는 확정해 공유한 세션의 공유 대상 코멘트만 받는다(UX-17). 웹 백엔드 모드의 근거 검사와 같은 문구를 쓴다
    #[test]
    fn comment_basis_takes_only_shared_and_included_comments() {
        let root = review_root("basis");
        let file = root.join("data/sessions/S-1.json");
        let mut shared = read_json(&file).unwrap();
        shared["comments"].as_array_mut().unwrap().push(json!({ "id": "C-003", "target": { "type": "general", "id": "GENERAL" }, "kind": "의견", "speaker": "고객", "internal": false, "include": false, "text": "검토 뒤 철회" }));
        fs::write(&file, shared.to_string()).unwrap();
        let dev = rv(&root, "dev");
        let policy = CheckPolicy::default();
        assert_eq!(dev.comment_basis("S-1", "C-001", &policy).unwrap(), json!({ "session": "S-1", "comment": "C-001", "label": "화면 협의(2026-11-29) 우리 의견" }));
        let open = dev.comment_basis("S-2", "C-001", &policy).unwrap_err();
        assert!(open.status == axum::http::StatusCode::BAD_REQUEST && open.message.contains("S-2 은 아직 확정 전") && open.message.contains("확정한 뒤 다시 고르십시오"), "{}", open.message);
        let dropped = dev.comment_basis("S-1", "C-003", &policy).unwrap_err();
        assert!(dropped.status == axum::http::StatusCode::BAD_REQUEST && dropped.message.contains("공유에서 뺀 코멘트(C-003)"), "{}", dropped.message);
        // 앞선 검사(내부 메모, 없는 코멘트)는 그대로 먼저 걸린다
        assert!(dev.comment_basis("S-2", "C-002", &policy).unwrap_err().message.contains("내부 메모"));
        assert!(dev.comment_basis("S-1", "C-999", &policy).unwrap_err().message.contains("찾지 못했습니다"));
        fs::remove_dir_all(root).unwrap();
    }

    /// 고객이 받는 버전 기록에는 버전 메모와 없는 세션 번호가 없고, 회의용 원본에는 기존 코드의 소스 경로가 없다(UX-34·UX-33)
    #[test]
    fn customer_views_carry_no_version_notes_or_legacy_paths() {
        let root = review_root("versions");
        let cust = rv(&root, "cust").list_versions().unwrap();
        assert!(cust[0].get("note").is_none() && cust[0]["sessions"] == json!(["S-1"]), "{}", cust[0]);
        assert_eq!(rv(&root, "dev").list_versions().unwrap()[0]["note"], "급히 반영, 시험 전");
        let external = rv(&root, "dev").model("v1", false).unwrap();
        assert!(external["screens"][0].get("asIsSource").is_none(), "{external}");
        assert_eq!(external["interfaces"][0]["asIs"], json!({ "method": "GET", "path": "/api/x", "disposition": "현행 유지" }));
        assert!(external["interfaces"][1].get("asIs").is_none() && !external.to_string().contains("src/"), "{external}");
        // 지금 초안의 자리(internal 아래)에 둔 경로도 회의용 원본에는 없다. 기존 API 의 방식·경로와 처리 방침은 남는다
        assert_eq!(external["interfaces"][2]["asIs"], json!({ "method": "GET", "path": "/api/z", "disposition": "현행 유지" }));
        let flat = external.to_string();
        for bad in ["src/", ".java", "templates/", "pom.xml", "schema.sql", "asIsSource", "\"internal\"", "legacy-order", "SecurityConfig"] {
            assert!(!flat.contains(bad), "회의용 원본에 '{bad}': {external}");
        }
        // 예전 초안이 요구사항 출처·데이터 모델 설명에 적은 코드 파일 경로는 업무 말로 바뀌고, 자료에서 온 출처와 지금 초안의 글은 그대로다
        let sources: Vec<&str> = external["requirements"].as_array().unwrap().iter().map(|r| r["source"].as_str().unwrap()).collect();
        assert_eq!(sources, ["기존 시스템", "계약서 별첨 1의 2.(주문)", "기존 시스템 고객 기능"]);
        let descs: Vec<&str> = external["entities"].as_array().unwrap().iter().map(|e| e["desc"].as_str().unwrap()).collect();
        assert_eq!(descs, ["기존 코드에서 추출한 데이터 모델", "기존 시스템에서 쓰던 고객 데이터"]);
        // 데스크톱이 읽는 화면 원본 경로(as_is_source)도 회의용 원본에서는 비어 있고, 인터페이스의 기존 API 는 방식·경로만 남는다
        let shown: feedev_core::review::Model = serde_json::from_value(feedev_core::review::drop_nulls(external.clone())).unwrap();
        assert!(shown.screens.iter().all(|s| s.as_is_source.is_empty()));
        let shown_as_is: Vec<Option<&Value>> = shown.interfaces.iter().map(|i| i.as_is.as_ref()).collect();
        assert_eq!(shown_as_is, [Some(&json!({ "method": "GET", "path": "/api/x", "disposition": "현행 유지" })), None, Some(&json!({ "method": "GET", "path": "/api/z", "disposition": "현행 유지" }))]);
        let internal = rv(&root, "dev").model("v1", true).unwrap();
        assert_eq!(internal["screens"][0]["asIsSource"], "src/main/resources/templates/list.html");
        assert_eq!(internal["interfaces"][2]["asIs"]["internal"]["file"], "src/main/java/ZController.java");
        assert_eq!(internal["requirements"][0]["source"], "src/main/java/com/acme/order/web/OrderController.java");
        // 내부용 보기에서는 예전 자리와 지금 자리 모두에서 화면 원본 경로를 읽고, 인터페이스의 코드 위치(asIs)도 데스크톱 모양으로 읽힌다
        let read: feedev_core::review::Model = serde_json::from_value(feedev_core::review::drop_nulls(internal)).unwrap();
        let sources: Vec<&str> = read.screens.iter().map(|s| s.as_is_source.as_str()).collect();
        assert_eq!(sources, ["src/main/resources/templates/list.html", "src/main/resources/templates/detail.html"]);
        let files: Vec<&str> = read.interfaces.iter().filter_map(|i| i.as_is.as_ref()).map(|a| a.get("internal").and_then(|n| n.get("file")).or_else(|| a.get("file")).and_then(Value::as_str).unwrap_or("")).collect();
        assert_eq!(files, ["src/main/java/XController.java", "", "src/main/java/ZController.java"]);
        // 내부용 보기 권한이 없으면 내부용을 달라고 해도 회의용 원본을 받는다
        let cust = rv(&root, "cust").model("v1", true).unwrap().to_string();
        assert!(!cust.contains("src/") && !cust.contains(".java") && !cust.contains("\"internal\""), "{cust}");
        fs::remove_dir_all(root).unwrap();
    }

    /// 기존 코드로 만든 리빌드 초안을 버전으로 남겨 고객·회의용 보기로 받으면, 원본(model)과 설계 문서(docs) 어디에도
    /// 기존 코드의 소스 경로와 내부 낱말('역공학'·'정적 분석')이 없다. 내부용 보기에는 경로가 남고, 데스크톱이 읽는 화면 원본 경로도 채워진다.
    /// 초안이 만든 프로젝트 누출 검사 목록(design/feedev.json)은 고객에게 보이는 버전 메모에도 걸린다(UX-33)
    #[test]
    fn rebuild_draft_versions_show_customers_no_source_paths_or_internal_words() {
        use feedev_core::design::{analyze, version};
        let root = std::env::temp_dir().join(format!("feedev-review-rebuild-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let asis = root.join("asis");
        let legacy = [
            ("pom.xml", "<project>\n  <parent><groupId>org.springframework.boot</groupId><artifactId>spring-boot-starter-parent</artifactId><version>2.7.18</version></parent>\n  <dependencies>\n    <dependency><groupId>org.springframework.boot</groupId><artifactId>spring-boot-starter-web</artifactId></dependency>\n    <dependency><groupId>org.springframework.boot</groupId><artifactId>spring-boot-starter-thymeleaf</artifactId></dependency>\n  </dependencies>\n</project>\n"),
            ("src/main/java/com/acme/order/web/OrderController.java", "@RestController\n@RequestMapping(\"/api/orders\")\npublic class OrderController {\n  @GetMapping\n  public List<Order> list() { return repo.findAll(); }\n  @GetMapping(\"/{id}\")\n  public Order get(@PathVariable Long id) { return repo.findById(id).orElseThrow(); }\n  @DeleteMapping(\"/{id}\")\n  public void cancel(@PathVariable Long id) { repo.deleteById(id); }\n}\n"),
            ("src/main/resources/schema.sql", "CREATE TABLE orders (\n  id BIGINT PRIMARY KEY,\n  status VARCHAR(20) NOT NULL\n);\n"),
            ("src/main/resources/templates/order-list-page.html", "<html><body><h1>주문 목록</h1></body></html>"),
            ("src/main/resources/templates/order-detail-page.html", "<html><body><h1>주문 상세</h1><button>주문 취소</button></body></html>"),
        ];
        for (rel, body) in legacy {
            let file = asis.join(rel);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, body).unwrap();
        }
        let draft = analyze::synthesize_rebuild_design("주문 관리 리빌드", &analyze::analyze_codebase(&asis), &analyze::DocExtractResult::default());
        let proj = root.join("proj");
        for f in &draft.files {
            let file = proj.join(&f.path);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, &f.content).unwrap();
        }
        let at = "2026-11-30T00:00:00.000Z";
        // 예전 데스크톱이 넣던 버전 메모는 초안의 누출 검사 목록에 걸려 버전이 되지 않는다
        let old_note = version::NewVersion { id: "v0.1".into(), title: "리빌드 첫 설계".into(), note: "AS-IS 정적 역공학 분석 결과로 합성한 리빌드 설계 초안".into(), ..Default::default() };
        let err = version::snapshot(&proj, &old_note, at).unwrap_err().to_string();
        assert!(err.contains("버전 메모") && (err.contains("역공학") || err.contains("정적 분석")), "{err}");
        let note = version::NewVersion { id: "v0.1".into(), title: "리빌드 첫 설계".into(), note: "기존 시스템을 바탕으로 만든 리빌드 설계 초안".into(), ..Default::default() };
        version::snapshot(&proj, &note, at).unwrap_or_else(|e| panic!("초안으로 버전을 만들지 못함: {e}"));
        let handle = |who: &str| Rv { root: proj.clone(), store: proj.join("data"), ..rv(&root, who) };
        // 내부용 보기: 경로가 남고, 화면 원본 경로를 데스크톱 모양으로 읽을 수 있다
        let internal = handle("dev").model("v0.1", true).unwrap();
        assert!(internal.to_string().contains("src/main/resources/templates/order-list-page.html"), "내부용 원본에 화면 원본 경로가 없음");
        assert!(internal["interfaces"].as_array().unwrap().iter().any(|i| i["asIs"]["internal"]["file"].as_str().is_some_and(|f| f.ends_with("OrderController.java"))), "{internal}");
        let read: feedev_core::review::Model = serde_json::from_value(feedev_core::review::drop_nulls(internal)).unwrap();
        assert!(read.screens.iter().any(|s| s.as_is_source == "src/main/resources/templates/order-list-page.html"), "{:?}", read.screens.iter().map(|s| &s.as_is_source).collect::<Vec<_>>());
        // 고객·회의용 보기: 원본과 문서 어디에도 소스 경로·내부 낱말이 없다(내부용을 달라고 해도 고객은 회의용을 받는다)
        let bad = ["src/main", "src/test", "templates/", ".java", "pom.xml", "schema.sql", "역공학", "정적 분석", "asIsSource", "\"internal\"", ":::internal"];
        for (who, want_internal) in [("dev", false), ("cust", true), ("cust", false)] {
            let rv = handle(who);
            let model = rv.model("v0.1", want_internal).unwrap().to_string();
            let docs = rv.prose("v0.1", want_internal).unwrap();
            assert!(docs.as_array().is_some_and(|d| d.len() >= 10), "설계 문서가 버전에 없음: {docs}");
            for word in bad {
                assert!(!model.contains(word), "{who} 회의용 원본에 '{word}'");
                for doc in docs.as_array().unwrap() {
                    assert!(!doc["text"].as_str().unwrap().contains(word), "{who} 회의용 문서 {}에 '{word}'", doc["file"]);
                }
            }
            let versions = rv.list_versions().unwrap();
            assert!(!versions.iter().any(|v| v.to_string().contains("역공학") || v.to_string().contains("정적 분석")), "{versions:?}");
        }
        // 고객이 받아 가는 설계 문서(회의용 Markdown·HTML 내보내기)와 그 그림에도 없다. 내부용 내보내기에는 경로가 남는다
        let vdir = proj.join("versions/v0.1");
        let md = feedev_core::design::export::markdown(&vdir, false).unwrap();
        // HTML 은 긴 경로를 줄 바꿀 수 있게 '/' 뒤에 <wbr> 를 넣으므로 빼고 본다
        let page = feedev_core::design::html::render_folder(&vdir, "v0.1", "2026-11-30", false, None).unwrap().replace("<wbr>", "");
        assert!(md.files.len() >= 10 && !md.figures.is_empty(), "내보낸 문서가 모자람: {}", md.files.len());
        for word in bad {
            for f in &md.files {
                assert!(!f.text.contains(word), "회의용 내보내기 {}에 '{word}'", f.name);
            }
            for fig in &md.figures {
                let svg = fs::read_to_string(vdir.join("assets").join(fig)).unwrap_or_default();
                assert!(!svg.contains(word), "회의용 내보내기 그림 {fig}에 '{word}'");
            }
            assert!(!page.contains(word), "회의용 HTML 내보내기에 '{word}'");
        }
        let md_internal = feedev_core::design::export::markdown(&vdir, true).unwrap();
        assert!(md_internal.files.iter().any(|f| f.text.contains("src/main/")), "내부용 내보내기에 기존 코드 위치가 없음");
        // 화면 시연(screens/)과 그 자산(assets/)은 거르지 않고 그대로 내보내므로 처음부터 경로·내부 낱말이 없어야 한다
        let mut stack = vec![proj.join("versions/v0.1/screens"), proj.join("versions/v0.1/assets")];
        let mut seen = 0;
        while let Some(dir) = stack.pop() {
            for entry in fs::read_dir(&dir).unwrap().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                    continue;
                }
                let Ok(text) = fs::read_to_string(&path) else { continue };
                seen += 1;
                for word in ["src/main", "src/test", "templates/", ".java", "역공학", "정적 분석", "asIsSource"] {
                    assert!(!text.contains(word), "그대로 내보내는 {}에 '{word}'", path.display());
                }
            }
        }
        assert!(seen >= 3, "화면 시연 파일이 버전에 없음");
        // 작업본의 회의에 보이는 글에 내부 낱말이나 소스 경로가 들어가면 검사에 걸려 다음 버전이 되지 않는다(내부 메모 묶음 안은 괜찮다)
        let doc = fs::read_dir(proj.join("design/docs")).unwrap().flatten().map(|e| e.path()).find(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("01-"))).unwrap();
        let original = fs::read_to_string(&doc).unwrap();
        fs::write(&doc, format!("{original}\n:::internal\n기존 코드 src/main/java/com/acme/order/web/OrderController.java 를 정적 분석함\n:::\n")).unwrap();
        let next = version::NewVersion { id: "v0.2".into(), title: "리빌드 둘째 설계".into(), ..Default::default() };
        version::snapshot(&proj, &next, at).unwrap_or_else(|e| panic!("내부 메모 묶음 안의 경로는 검사에 걸리지 않아야 함: {e}"));
        for leak in ["이 설계는 기존 코드를 역공학으로 읽어 만들었다.", "주문 화면은 src/main/resources/templates/order-list-page.html 을 옮긴다."] {
            fs::write(&doc, format!("{original}\n{leak}\n")).unwrap();
            let blocked = version::NewVersion { id: "v0.3".into(), title: "리빌드 셋째 설계".into(), ..Default::default() };
            match version::snapshot(&proj, &blocked, at) {
                Err(version::Error::Check(report)) => assert!(report.errors.iter().any(|e| e.contains("내부 표기")), "{leak}: {:?}", report.errors),
                other => panic!("{leak}: 검사에 걸려야 함 {:?}", other.map(|m| m.id)),
            }
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn plans_are_recounted_from_the_items_left() {
        let items = |v: Value| v.as_object().unwrap().clone();
        assert_eq!(plan_of(&items(json!({ "C-1": { "status": "반영" }, "C-3": { "status": "범위 검토" }, "C-4": { "status": "반영" } }))), "코멘트 3건 처리(반영 2 · 범위 검토 1)");
        assert_eq!(plan_of(&Map::new()), "");
    }
}
