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
    ProjectSettings,
    design::check::CheckPolicy,
    review::{KINDS, SPEAKERS, TARGET_TYPES},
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
        if let Ok(entries) = fs::read_dir(self.versions()) {
            for entry in entries.flatten() {
                let manifest = entry.path().join("manifest.json");
                if !manifest.is_file() {
                    continue;
                }
                // 읽을 수 없는 버전은 건너뛴다(저장소에 잘못 올라온 파일 하나가 목록 전체를 막지 않게)
                let Ok(m) = read_json(&manifest) else { continue };
                if s(&m, "id") == entry.file_name().to_string_lossy() && self.visible(s(&m, "id")) {
                    list.push(m);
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

    pub fn model(&self, version: &str, want_internal: bool) -> AppResult<Value> {
        let model = read_json(&self.version_dir(version)?.join("model.json"))?;
        Ok(if want_internal && self.internal { model } else { strip_internal(model) })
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

    /// 화면에 내보낼 세션. 내부용 보기가 없는 사람에게는 내부 메모로 적은 코멘트를 빼고 몇 건을 뺐는지만 알린다
    fn present(&self, mut session: Value) -> AppResult<Value> {
        let id = s(&session, "id").to_string();
        let mut hidden = 0;
        if !self.internal
            && let Some(list) = session.get_mut("comments").and_then(Value::as_array_mut) {
                let before = list.len();
                list.retain(|c| !c.get("internal").and_then(Value::as_bool).unwrap_or(false));
                hidden = before - list.len();
            }
        let map = session.as_object_mut().ok_or_else(|| AppError::bad("세션 형식이 맞지 않습니다"))?;
        map.insert("hiddenInternal".into(), json!(hidden));
        map.insert("responses".into(), self.responses_of(&id)?.unwrap_or(Value::Null));
        Ok(session)
    }

    pub fn session(&self, id: &str) -> AppResult<Value> {
        self.present(self.load(id)?)
    }

    /// 피드백 코멘트를 설계 원본 항목의 근거(`basis`)로 쓸 때의 값 `{ session, comment, label }`.
    /// 근거는 회의용 보기와 고객 원본(versions/)에 그대로 나오므로 서버가 정한다:
    /// - 없는 세션·코멘트, 폐기한 세션, 내부 메모로 적은 코멘트는 근거로 받지 않는다(400)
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
            // 건수도 보이는 것만 센다(내부 메모가 몇 건인지 고객이 건수로 알 수 없게)
            let count = comments.iter().filter(|c| self.internal || !c.get("internal").and_then(Value::as_bool).unwrap_or(false)).count();
            list.push(json!({
                "id": id, "title": sess["title"], "date": sess["date"], "versionId": sess["versionId"], "status": sess["status"], "owner": sess["owner"],
                "count": count, "sharedAt": sess.get("sharedAt").cloned().unwrap_or(Value::Null),
                "hasResponse": self.response_file(id).is_some(),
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
        if !partial || has("speaker") {
            let speaker = s(body, "speaker");
            if !SPEAKERS.contains(&speaker) {
                return Err(AppError::bad("발언자 구분이 맞지 않습니다"));
            }
            c.insert("speaker".into(), json!(speaker));
        }
        // 내부 메모 표시는 내부용 보기가 있는 사람만 정한다
        if self.internal && has("internal") {
            c.insert("internal".into(), json!(body["internal"].as_bool().unwrap_or(false)));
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
        if !self.internal && c.get("internal").and_then(Value::as_bool).unwrap_or(false) {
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

    pub fn delete_comment(&self, session_id: &str, comment_id: &str) -> AppResult<Value> {
        self.writer_only()?;
        let mut session = self.load(session_id)?;
        Self::must_be_open(&session)?;
        let index = self.comment_index(&session, comment_id)?;
        session["comments"].as_array_mut().unwrap().remove(index);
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
            "viewer": { "role": if self.manage { "owner" } else { "member" }, "name": self.name, "login": self.login },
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
        // 확정본에 들어간 코멘트만 받는다(공유에서 뺀 코멘트는 작업자에게 전달되지 않았다)
        let confirmed: BTreeSet<&str> = comments.iter().filter(|c| c.get("include").and_then(Value::as_bool) != Some(false)).map(|c| s(c, "id")).collect();
        let version_exists = |v: &str| valid_id(v) && self.versions().join(v).join("manifest.json").is_file();
        let policy = feedev_core::design::check::CheckPolicy::load(&self.root.join("design"));
        let external = |place: &str, text: &str| match policy.leak_in(text) {
            Some(hit) => Err(AppError::bad(format!("{place}: 내부 표기 '{hit}' 가 있습니다. 처리 결과는 고객에게 그대로 보입니다"))),
            None => Ok(()),
        };
        let mut items = Map::new();
        for (cid, raw) in &body.items {
            if !confirmed.contains(cid.as_str()) {
                return Err(AppError::bad(format!("{cid}: 확정본에 없는 코멘트입니다")));
            }
            let item: feedev_core::ResponseItem = serde_json::from_value(raw.clone()).map_err(|_| AppError::bad(format!("{cid}: 처리 결과의 형식이 맞지 않습니다")))?;
            if !feedev_core::RESPONSE_STATUSES.contains(&item.status.as_str()) {
                return Err(AppError::bad(format!("{cid}: 처리 구분은 {} 중 하나여야 합니다", feedev_core::RESPONSE_STATUSES.join(", "))));
            }
            let note: String = item.note.trim().chars().take(2000).collect();
            if note.is_empty() {
                return Err(AppError::bad(format!("{cid}: 처리 결과의 글을 적으십시오")));
            }
            external(cid, &note)?;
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
}
