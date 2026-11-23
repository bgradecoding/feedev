//! 설계 ↔ 코드 ↔ 테스트 양방향 추적성(Full E2E Traceability) 분석기, Spec Drift 감지기,
//! 그리고 고객 제출용 시험 결과서·인계 산출물 생성기.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fs,
    path::Path,
    sync::LazyLock,
};

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{
    analyze,
    docs::{list, s, strs},
    spec,
};

fn re(pat: &str) -> Regex {
    Regex::new(pat).expect("정규식")
}

/// 코드·테스트 파일 안의 `@feedev` 태그나 설계 번호 인용(`RQ-*`, `FN-*`, `RL-*`, `IF-*`, `UI-*`, `ENT-*`, `TS-*`)
static RE_ID_TAG: LazyLock<Regex> = LazyLock::new(|| re(r"(?-u:\b)((?:RQ|FN|RL|IF|ACT|ENT|TS)-(?:[A-Z0-9]{2,6}-)?[0-9]{2,4}|UI-(?:[A-Z0-9]{2,6}-)?[0-9]{3}(?:-[0-9]{2})?)(?-u:\b)"));

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct TestRunSummary {
    pub id: String,
    pub command: String,
    pub passed: bool,
    pub summary: String,
    #[serde(default)]
    pub linked_refs: Vec<String>,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RequirementTraceRow {
    pub requirement_id: String,
    pub requirement_text: String,
    pub functions: Vec<String>,
    pub interfaces: Vec<String>,
    pub screens: Vec<String>,
    pub scenarios: Vec<String>,
    pub code_files: Vec<String>,
    pub test_files: Vec<String>,
    /// `verified` · `implemented` · `designed` · `partial`
    pub status: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct DriftItem {
    /// `missing_impl` · `shadow_api` · `missing_entity` · `untested_req`
    pub kind: String,
    /// `P0` · `P1` · `P2`
    pub severity: String,
    pub target: String,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct AsIsParityReport {
    pub endpoints_total: usize,
    pub endpoints_in_design: usize,
    pub endpoints_in_new_code: usize,
    pub entities_total: usize,
    pub entities_in_design: usize,
    pub entities_in_new_code: usize,
    pub parity_pct: u32,
    pub missing_endpoints_in_design: Vec<String>,
    pub missing_endpoints_in_new_code: Vec<String>,
    pub missing_entities_in_design: Vec<String>,
    pub missing_entities_in_new_code: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct TraceReport {
    pub project: String,
    pub requirements_total: usize,
    pub implemented_count: usize,
    pub verified_count: usize,
    pub coverage_pct: u32,
    pub rows: Vec<RequirementTraceRow>,
    pub drifts: Vec<DriftItem>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub as_is_parity: Option<AsIsParityReport>,
    pub reverse_sync_prompt: String,
    pub handover_markdown: String,
}

fn normalize_route_key(method: &str, path: &str) -> String {
    let clean = path.split('?').next().unwrap_or(path).trim().trim_end_matches('/');
    let norm: String = clean
        .split('/')
        .map(|seg| if seg.starts_with(':') || (seg.starts_with('{') && seg.ends_with('}')) { "{param}" } else { seg })
        .collect::<Vec<_>>()
        .join("/");
    format!("{} {}", method.to_ascii_uppercase(), if norm.is_empty() { "/".into() } else { norm })
}

fn walk_source(dir: &Path, rel: &str, depth: usize, out: &mut Vec<(String, std::path::PathBuf)>) {
    if depth > 16 || out.len() >= 1500 {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else { return };
    let mut names: Vec<String> = entries.flatten().filter_map(|e| e.file_name().into_string().ok()).collect();
    names.sort();
    for name in names {
        if matches!(
            name.as_str(),
            ".git"
                | "node_modules"
                | "target"
                | "dist"
                | "build"
                | ".next"
                | ".feedev"
                | "versions"
                | "design"
                | "specs"
                | "infra"
                | ".devcontainer"
                | "vendor"
                | "coverage"
                | "__pycache__"
                | ".venv"
        ) {
            continue;
        }
        let full = dir.join(&name);
        let Ok(meta) = fs::symlink_metadata(&full) else { continue };
        if meta.file_type().is_symlink() {
            continue;
        }
        let path = if rel.is_empty() { name.clone() } else { format!("{rel}/{name}") };
        if path == "scripts/seed.sql" || path.ends_with("/scripts/seed.sql") {
            continue;
        }
        if meta.is_dir() {
            walk_source(&full, &path, depth + 1, out);
        } else if meta.is_file() && meta.len() <= 512 * 1024 {
            let ext = full.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
            if matches!(
                ext.as_str(),
                "rs" | "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" | "py" | "java" | "kt" | "go" | "sql" | "html" | "vue" | "svelte" | "prisma" | "rb" | "php" | "cs" | "feature"
            ) {
                out.push((path, full));
            }
        }
    }
}

/// 설계 원본(`model.json`), 실제 코드 폴더, 테스트 실행 기록을 교차 대조해
/// 양방향 추적표·Spec Drift·역동기화 지시문·인계 리포트를 산출한다.
pub fn analyze_code_trace(model: &Value, code_root: &Path, test_runs: &[TestRunSummary]) -> TraceReport {
    analyze_code_trace_with_asis(model, code_root, test_runs, None)
}

fn canonical_table_key(raw: &str) -> String {
    let clean: String = raw.chars().filter(|c| c.is_ascii_alphanumeric()).map(|c| c.to_ascii_lowercase()).collect();
    if clean.len() > 4 && clean.ends_with("ies") {
        format!("{}y", &clean[..clean.len() - 3])
    } else if clean.len() > 3 && clean.ends_with('s') && !clean.ends_with("ss") && !clean.ends_with("us") && !clean.ends_with("is") {
        clean[..clean.len() - 1].to_string()
    } else {
        clean
    }
}

/// 기존 코드(AS-IS) 분석 결과까지 함께 대조해 리빌드 동등성(AS-IS → TO-BE Parity)을 산출한다.
pub fn analyze_code_trace_with_asis(model: &Value, code_root: &Path, test_runs: &[TestRunSummary], baseline_asis: Option<&analyze::AsIsReport>) -> TraceReport {
    let project = model.pointer("/meta/project").and_then(Value::as_str).unwrap_or("FEEDEV 프로젝트").to_string();
    let asis = analyze::analyze_codebase(code_root);

    // 1. 코드·테스트 파일의 명시적 ID 태그 수집
    let mut files = Vec::new();
    walk_source(code_root, "", 0, &mut files);
    let mut code_refs: HashMap<String, BTreeSet<String>> = HashMap::new();
    let mut test_refs: HashMap<String, BTreeSet<String>> = HashMap::new();
    for (rel, full) in &files {
        let Ok(text) = fs::read_to_string(full) else { continue };
        let low = rel.to_ascii_lowercase();
        let is_test = low.contains("test") || low.contains("spec") || low.ends_with(".feature");
        for cap in RE_ID_TAG.captures_iter(&text) {
            let id = cap[1].to_string();
            if is_test {
                test_refs.entry(id).or_default().insert(rel.clone());
            } else {
                code_refs.entry(id).or_default().insert(rel.clone());
            }
        }
    }

    // 2. 암묵적 라우트·테이블 매칭
    let mut code_route_map: HashMap<String, Vec<String>> = HashMap::new();
    for ep in &asis.endpoints {
        code_route_map.entry(normalize_route_key(&ep.method, &ep.path)).or_default().push(ep.file.clone());
    }
    let code_tables: HashMap<String, String> = asis.entities.iter().map(|e| (e.table.to_ascii_lowercase(), e.file.clone())).collect();

    // 최신 시험 실행 결과만 기준으로 통과 여부를 판단한다(어제 통과한 기록이 오늘 실패를 가리지 않게 함).
    // `test_runs` 는 최신순(created_at DESC)으로 들어온다고 가정한다.
    let mut latest_by_ref: HashMap<String, bool> = HashMap::new();
    let mut latest_global: Option<bool> = None;
    for tr in test_runs {
        if tr.linked_refs.is_empty() {
            if latest_global.is_none() {
                latest_global = Some(tr.passed);
            }
        } else {
            for r in &tr.linked_refs {
                latest_by_ref.entry(r.clone()).or_insert(tr.passed);
            }
        }
    }
    let any_global_pass = latest_global == Some(true);
    let passed_run_refs: BTreeSet<String> = latest_by_ref.into_iter().filter_map(|(k, ok)| ok.then_some(k)).collect();

    // 모델 관계 인덱스
    let mut fn_by_req: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for f in list(model, "functions") {
        let fid = s(f, "id");
        for r in strs(f, "requirements") {
            fn_by_req.entry(r.to_string()).or_default().push(fid.to_string());
        }
    }
    let mut if_by_fn: BTreeMap<String, Vec<&Value>> = BTreeMap::new();
    let mut design_routes: HashMap<String, String> = HashMap::new();
    for iface in list(model, "interfaces") {
        let id = s(iface, "id");
        let fn_id = s(iface, "function");
        if !fn_id.is_empty() {
            if_by_fn.entry(fn_id.to_string()).or_default().push(iface);
        }
        let m = s(iface, "method");
        let p = s(iface, "path");
        if !m.is_empty() && !p.is_empty() {
            let key = normalize_route_key(m, p);
            design_routes.insert(key.clone(), id.to_string());
            if let Some(matched_files) = code_route_map.get(&key) {
                for f in matched_files {
                    code_refs.entry(id.to_string()).or_default().insert(f.clone());
                }
            }
        }
    }
    let mut sc_by_fn: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for sc in list(model, "screens") {
        let sid = s(sc, "id");
        for el in list(sc, "elements") {
            let fid = s(el, "function");
            if !fid.is_empty() {
                sc_by_fn.entry(fid.to_string()).or_default().insert(sid.to_string());
            }
        }
    }
    let mut ts_by_req: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for sc in list(model, "acceptance") {
        let rid = s(sc, "requirement");
        if !rid.is_empty() {
            ts_by_req.entry(rid.to_string()).or_default().push(s(sc, "id").to_string());
        }
    }

    // 3. 요구사항별 양방향 추적 행 구축
    let mut rows = Vec::new();
    let mut drifts = Vec::new();
    let mut implemented_count = 0usize;
    let mut verified_count = 0usize;

    for req in list(model, "requirements") {
        let rid = s(req, "id").to_string();
        let rtext = s(req, "text").to_string();
        let fns = fn_by_req.get(&rid).cloned().unwrap_or_default();
        let mut if_ids = BTreeSet::new();
        let mut sc_ids = BTreeSet::new();
        let mut c_files = BTreeSet::new();
        let mut t_files = BTreeSet::new();

        if let Some(cf) = code_refs.get(&rid) {
            c_files.extend(cf.iter().cloned());
        }
        if let Some(tf) = test_refs.get(&rid) {
            t_files.extend(tf.iter().cloned());
        }
        for fid in &fns {
            if let Some(cf) = code_refs.get(fid) {
                c_files.extend(cf.iter().cloned());
            }
            if let Some(tf) = test_refs.get(fid) {
                t_files.extend(tf.iter().cloned());
            }
            for iface in if_by_fn.get(fid).map(Vec::as_slice).unwrap_or(&[]) {
                let iid = s(iface, "id").to_string();
                if let Some(cf) = code_refs.get(&iid) {
                    c_files.extend(cf.iter().cloned());
                }
                if let Some(tf) = test_refs.get(&iid) {
                    t_files.extend(tf.iter().cloned());
                }
                if_ids.insert(iid);
            }
            if let Some(scs) = sc_by_fn.get(fid) {
                for sid in scs {
                    if let Some(cf) = code_refs.get(sid) {
                        c_files.extend(cf.iter().cloned());
                    }
                    sc_ids.insert(sid.clone());
                }
            }
        }
        let scenarios = ts_by_req.get(&rid).cloned().unwrap_or_default();
        for ts in &scenarios {
            if let Some(tf) = test_refs.get(ts) {
                t_files.extend(tf.iter().cloned());
            }
        }

        let has_code = !c_files.is_empty();
        let has_test = !t_files.is_empty();
        let has_exec_test = t_files.iter().any(|p| !p.ends_with(".feature"));
        let explicit_pass = passed_run_refs.contains(&rid) || fns.iter().any(|f| passed_run_refs.contains(f)) || scenarios.iter().any(|t| passed_run_refs.contains(t));
        let run_passed = explicit_pass || (has_exec_test && any_global_pass);

        let status = match (has_code, has_test, run_passed) {
            (true, true, true) => {
                implemented_count += 1;
                verified_count += 1;
                "verified"
            }
            (true, _, _) => {
                implemented_count += 1;
                "implemented"
            }
            (false, true, _) => "partial",
            _ => "designed",
        };
        if has_code && !has_test {
            drifts.push(DriftItem { kind: "untested_req".into(), severity: "P2".into(), target: rid.clone(), detail: "구현 코드는 연결되었으나 연결된 자동화 테스트가 없습니다".into() });
        }
        rows.push(RequirementTraceRow {
            requirement_id: rid,
            requirement_text: rtext,
            functions: fns,
            interfaces: if_ids.into_iter().collect(),
            screens: sc_ids.into_iter().collect(),
            scenarios,
            code_files: c_files.into_iter().collect(),
            test_files: t_files.into_iter().collect(),
            status: status.into(),
        });
    }

    // 4. Spec Drift 감지: 미구현 인터페이스, Shadow API(설계에 없는 코드 라우트), 미구현 엔티티
    for iface in list(model, "interfaces") {
        let id = s(iface, "id");
        let m = s(iface, "method");
        let p = s(iface, "path");
        if matches!(m.to_ascii_uppercase().as_str(), "GET" | "POST" | "PUT" | "PATCH" | "DELETE") && !code_refs.contains_key(id) {
            drifts.push(DriftItem {
                kind: "missing_impl".into(),
                severity: "P1".into(),
                target: id.into(),
                detail: format!("설계 인터페이스 {id} ({m} {p}) 가 코드 저장소에서 감지되지 않았습니다"),
            });
        }
    }
    let mut shadow_apis = Vec::new();
    for ep in &asis.endpoints {
        let key = normalize_route_key(&ep.method, &ep.path);
        if ep.path != "/health" && ep.path != "/healthz" && !design_routes.contains_key(&key) {
            shadow_apis.push(format!("{} {} ({}:{})", ep.method, ep.path, ep.file, ep.line));
            drifts.push(DriftItem {
                kind: "shadow_api".into(),
                severity: "P1".into(),
                target: format!("{} {}", ep.method, ep.path),
                detail: format!("설계 원본(model.json)에 없는 API 라우트가 코드({}:{})에 구현되어 있습니다", ep.file, ep.line),
            });
        }
    }
    for ent in list(model, "entities") {
        let table = s(ent, "table").to_ascii_lowercase();
        let id = s(ent, "id");
        if !table.is_empty() && !code_tables.contains_key(&table) && !code_refs.contains_key(id) {
            drifts.push(DriftItem {
                kind: "missing_entity".into(),
                severity: "P1".into(),
                target: id.into(),
                detail: format!("설계 테이블 '{table}'({id}) 의 DDL/모델 정의가 코드 저장소에 없습니다"),
            });
        }
    }

    // 5. 기존 코드(AS-IS) → 리빌드(TO-BE 설계 · 신규 코드) 동등성 검증
    let as_is_parity = baseline_asis.filter(|b| !b.endpoints.is_empty() || !b.entities.is_empty()).map(|base| {
        let mut design_tables: BTreeSet<String> = list(model, "entities").iter().map(|e| s(e, "table").to_ascii_lowercase()).filter(|t| !t.is_empty()).collect();
        for ent in list(model, "entities") {
            let n = s(ent, "name").to_ascii_lowercase();
            if !n.is_empty() {
                design_tables.insert(n);
            }
        }
        let mut design_asis_routes: BTreeSet<String> = design_routes.keys().cloned().collect();
        for iface in list(model, "interfaces") {
            if let Some(a) = iface.get("asIs") {
                let m = s(a, "method");
                let p = s(a, "path");
                if !m.is_empty() && !p.is_empty() {
                    design_asis_routes.insert(normalize_route_key(m, p));
                }
            }
        }
        let unique_base_eps = analyze::dedup_endpoints(&base.endpoints);
        let mut endpoints_in_design = 0usize;
        let mut endpoints_in_new_code = 0usize;
        let mut missing_endpoints_in_design = Vec::new();
        let mut missing_endpoints_in_new_code = Vec::new();
        for ep in &unique_base_eps {
            let key = normalize_route_key(&ep.method, &ep.path);
            let label = format!("{} {} ({})", ep.method, ep.path, ep.file);
            if design_asis_routes.contains(&key) {
                endpoints_in_design += 1;
            } else {
                missing_endpoints_in_design.push(label.clone());
            }
            if code_route_map.contains_key(&key) {
                endpoints_in_new_code += 1;
            } else {
                missing_endpoints_in_new_code.push(label);
            }
        }
        let design_table_keys: BTreeSet<String> = design_tables.iter().map(|t| canonical_table_key(t)).collect();
        let code_table_keys: BTreeSet<String> = code_tables.keys().map(|t| canonical_table_key(t)).collect();
        let mut seen_tbl = BTreeSet::new();
        let mut entities_total = 0usize;
        let mut entities_in_design = 0usize;
        let mut entities_in_new_code = 0usize;
        let mut missing_entities_in_design = Vec::new();
        let mut missing_entities_in_new_code = Vec::new();
        for ent in &base.entities {
            let tbl = ent.table.to_ascii_lowercase();
            let key = canonical_table_key(&tbl);
            if key.is_empty() || !seen_tbl.insert(key.clone()) {
                continue;
            }
            entities_total += 1;
            let label = format!("{} ({})", ent.table, ent.file);
            let name_key = canonical_table_key(&ent.name);
            if design_tables.contains(&tbl) || design_table_keys.contains(&key) || design_table_keys.contains(&name_key) {
                entities_in_design += 1;
            } else {
                missing_entities_in_design.push(label.clone());
            }
            if code_tables.contains_key(&tbl) || code_table_keys.contains(&key) || code_table_keys.contains(&name_key) {
                entities_in_new_code += 1;
            } else {
                missing_entities_in_new_code.push(label);
            }
        }
        let denom = unique_base_eps.len() + entities_total;
        let numer = endpoints_in_new_code + entities_in_new_code;
        let parity_pct = if denom == 0 { 100 } else { ((numer * 100) / denom) as u32 };
        AsIsParityReport {
            endpoints_total: unique_base_eps.len(),
            endpoints_in_design,
            endpoints_in_new_code,
            entities_total,
            entities_in_design,
            entities_in_new_code,
            parity_pct,
            missing_endpoints_in_design,
            missing_endpoints_in_new_code,
            missing_entities_in_design,
            missing_entities_in_new_code,
        }
    });

    let total = rows.len();
    let coverage_pct = if total == 0 { 100 } else { ((verified_count * 100) / total) as u32 };
    let reverse_sync_prompt = if shadow_apis.is_empty() {
        String::new()
    } else {
        format!(
            "코드 저장소에서 설계 원본(model.json)에 선언되지 않은 API {}건이 감지되었다:\n{}\n\n\
             각 항목이 의도된 기능이라면 design/model.json 의 interfaces/functions/actions/screens 와 설계 문서에 역동기화하고, 불필요한 라우트라면 코드에서 제거하라.",
            shadow_apis.len(),
            shadow_apis.iter().map(|s| format!("- {s}")).collect::<Vec<_>>().join("\n")
        )
    };

    let handover_markdown = render_handover_markdown_with_parity(&project, model, &rows, &drifts, test_runs, coverage_pct, as_is_parity.as_ref());
    TraceReport {
        project,
        requirements_total: total,
        implemented_count,
        verified_count,
        coverage_pct,
        rows,
        drifts,
        as_is_parity,
        reverse_sync_prompt,
        handover_markdown,
    }
}

/// 고객 제출·인계용 시험 결과서 및 최종 E2E 요구사항 추적표 Markdown 을 생성한다
pub fn render_handover_markdown(project: &str, model: &Value, rows: &[RequirementTraceRow], drifts: &[DriftItem], test_runs: &[TestRunSummary], coverage_pct: u32) -> String {
    render_handover_markdown_with_parity(project, model, rows, drifts, test_runs, coverage_pct, None)
}

fn render_handover_markdown_with_parity(project: &str, model: &Value, rows: &[RequirementTraceRow], drifts: &[DriftItem], test_runs: &[TestRunSummary], coverage_pct: u32, parity: Option<&AsIsParityReport>) -> String {
    let spec_bundle = spec::generate_bundle_from_model(model);
    let mut lines = vec![
        format!("# {project} 시험 결과서 · E2E 요구사항 추적표"),
        String::new(),
        "## 1. 검증 요약".into(),
        String::new(),
        format!("- 전체 요구사항: {}건", rows.len()),
        format!("- 구현 완료: {}건 · 자동 테스트 검증 완료: {}건 (검증률 {coverage_pct}%)", rows.iter().filter(|r| r.status == "implemented" || r.status == "verified").count(), rows.iter().filter(|r| r.status == "verified").count()),
        format!("- API 인터페이스: {}건 (상세 계약 {}건) · 데이터 엔티티: {}건 · 인수 시나리오: {}건", spec_bundle.coverage.interfaces_total, spec_bundle.coverage.interfaces_with_contract, spec_bundle.coverage.entities_total, spec_bundle.coverage.scenarios_total),
        format!("- 설계-코드 불일치(Drift): {}건", drifts.len()),
        String::new(),
        "## 2. E2E 요구사항 추적표 (요구사항 · 설계 · 코드 · 테스트)".into(),
        String::new(),
        "| 요구사항 | 내용 | 기능 | 인터페이스 | 화면 | 시나리오 | 구현 파일 | 테스트 파일 | 상태 |".into(),
        "|---|---|---|---|---|---|---|---|---|".into(),
    ];
    for r in rows {
        let state_kr = match r.status.as_str() {
            "verified" => "검증 완료",
            "implemented" => "구현됨",
            "partial" => "부분 반영",
            _ => "설계만 완료",
        };
        lines.push(format!(
            "| `{}` | {} | {} | {} | {} | {} | {} | {} | {} |",
            r.requirement_id,
            r.requirement_text.replace('|', "/"),
            r.functions.join(", "),
            r.interfaces.join(", "),
            r.screens.join(", "),
            r.scenarios.join(", "),
            r.code_files.join(", "),
            r.test_files.join(", "),
            state_kr
        ));
    }
    lines.push(String::new());
    lines.push("## 3. 설계-코드 정합성(Drift) 점검 결과".into());
    lines.push(String::new());
    if drifts.is_empty() {
        lines.push("- 발견된 불일치 없음".into());
    } else {
        for d in drifts {
            lines.push(format!("- [{}] `{}` ({}) — {}", d.severity, d.target, d.kind, d.detail));
        }
    }
    lines.push(String::new());
    lines.push("## 4. 자동화 시험 실행 이력".into());
    lines.push(String::new());
    if test_runs.is_empty() {
        lines.push("- 기록된 자동화 시험 실행 없음".into());
    } else {
        lines.push("| 시각 | 명령 | 결과 | 요약 |".into());
        lines.push("|---|---|---|---|".into());
        for tr in test_runs.iter().take(20) {
            lines.push(format!("| {} | `{}` | {} | {} |", tr.created_at.get(..19).unwrap_or(&tr.created_at), tr.command.replace('|', "/"), if tr.passed { "통과" } else { "실패" }, tr.summary.replace('|', "/")));
        }
    }
    lines.push(String::new());
    if let Some(p) = parity {
        lines.push("## 4-1. 기존 코드(AS-IS) → 리빌드(TO-BE) 동등성 검증".into());
        lines.push(String::new());
        lines.push(format!("- AS-IS API 이관률: 설계 반영 {}/{}건 · 신규 코드 구현 {}/{}건", p.endpoints_in_design, p.endpoints_total, p.endpoints_in_new_code, p.endpoints_total));
        lines.push(format!("- AS-IS 데이터 테이블 이관률: 설계 반영 {}/{}건 · 신규 코드 반영 {}/{}건", p.entities_in_design, p.entities_total, p.entities_in_new_code, p.entities_total));
        lines.push(format!("- 종합 리빌드 코드 동등성: {}%", p.parity_pct));
        if !p.missing_endpoints_in_design.is_empty() {
            lines.push(format!("- 설계 미반영 AS-IS API: {}", p.missing_endpoints_in_design.join(", ")));
        }
        if !p.missing_endpoints_in_new_code.is_empty() {
            lines.push(format!("- 신규 코드 미구현 AS-IS API: {}", p.missing_endpoints_in_new_code.join(", ")));
        }
        if !p.missing_entities_in_new_code.is_empty() {
            lines.push(format!("- 신규 코드 미반영 AS-IS 테이블: {}", p.missing_entities_in_new_code.join(", ")));
        }
        lines.push(String::new());
    }
    lines.push("## 5. 인계 확인".into());
    lines.push(String::new());
    lines.push("| 구분 | 담당자 | 확인 일자 | 비고 |".into());
    lines.push("|---|---|---|---|".into());
    lines.push("| 개발 책임 | | | 자동 추적표·시험 이력 첨부 |".into());
    lines.push("| 발주처 검수 | | | 요구사항 충족 여부 확인 |".into());
    lines.push(String::new());
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn latest_failed_test_run_overrides_older_passing_run() {
        let dir = std::env::temp_dir().join(format!("feedev-trace-latest-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("src")).unwrap();
        fs::create_dir_all(dir.join("tests")).unwrap();
        fs::write(dir.join("src/app.js"), "// @feedev RQ-01 IF-01\napp.get('/api/items', () => {});\n").unwrap();
        fs::write(dir.join("tests/app.test.js"), "// @feedev RQ-01\n").unwrap();
        let model = json!({
            "meta": { "project": "LatestTest" },
            "requirements": [{ "id": "RQ-01", "text": "항목 조회", "source": "계약" }],
            "functions": [{ "id": "FN-01", "name": "조회", "actor": "사용자", "requirements": ["RQ-01"] }],
            "interfaces": [{ "id": "IF-01", "name": "목록", "method": "GET", "path": "/api/items", "service": "api", "function": "FN-01" }]
        });
        // 최신(0번)은 실패, 어제(1번)는 통과 -> verified 는 0이어야 한다
        let runs = vec![
            TestRunSummary { id: "new".into(), command: "npm test".into(), passed: false, summary: "fail".into(), linked_refs: vec![], created_at: "2026-11-23T01:00:00Z".into() },
            TestRunSummary { id: "old".into(), command: "npm test".into(), passed: true, summary: "pass".into(), linked_refs: vec![], created_at: "2026-11-22T01:00:00Z".into() },
        ];
        let rep = analyze_code_trace(&model, &dir, &runs);
        assert_eq!(rep.verified_count, 0, "과거 통과가 최신 실패를 가리면 안 됨: {rep:?}");
        assert_eq!(rep.implemented_count, 1);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn generated_specs_folder_does_not_self_spoof_verified_coverage() {
        let dir = std::env::temp_dir().join(format!("feedev-trace-nospoof-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("specs/features")).unwrap();
        fs::write(dir.join("specs/openapi.json"), r#"{"x":"IF-BK-01 FN-BK-01"}"#).unwrap();
        fs::write(dir.join("specs/schema.sql"), "CREATE TABLE bookings (id uuid primary key);").unwrap();
        fs::write(dir.join("specs/features/RQ-BK-01.feature"), "@RQ-BK-01 @TS-BK-01\n시나리오: x\n").unwrap();
        let model = json!({
            "meta": { "project": "NoSpoof" },
            "requirements": [{ "id": "RQ-BK-01", "text": "예약 생성", "source": "계약" }],
            "functions": [{ "id": "FN-BK-01", "name": "예약 생성", "actor": "사용자", "requirements": ["RQ-BK-01"] }],
            "interfaces": [{ "id": "IF-BK-01", "name": "예약", "method": "POST", "path": "/api/bookings", "service": "api", "function": "FN-BK-01" }],
            "entities": [{ "id": "ENT-BK-01", "name": "Booking", "table": "bookings", "columns": [{ "name": "id", "type": "uuid", "pk": true }] }],
            "acceptance": [{ "id": "TS-BK-01", "title": "정상", "requirement": "RQ-BK-01" }]
        });
        let runs = vec![TestRunSummary { id: "1".into(), command: "true".into(), passed: true, summary: "ok".into(), linked_refs: vec![], created_at: "2026-11-22".into() }];
        let rep = analyze_code_trace(&model, &dir, &runs);
        assert_eq!(rep.verified_count, 0, "specs/만으로 verified가 되면 안 됨: {rep:?}");
        assert_eq!(rep.implemented_count, 0);
        assert!(rep.drifts.iter().any(|d| d.kind == "missing_impl" && d.target == "IF-BK-01"));
        assert!(rep.drifts.iter().any(|d| d.kind == "missing_entity" && d.target == "ENT-BK-01"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn traces_requirements_to_code_and_detects_missing_and_shadow_apis() {
        let dir = std::env::temp_dir().join(format!("feedev-trace-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("src")).unwrap();
        fs::create_dir_all(dir.join("tests")).unwrap();
        fs::write(dir.join("src/articles.js"), "// @feedev RQ-AR-01 FN-AR-01 IF-AR-01\napp.get('/api/articles', list);\napp.delete('/api/secret-admin', nuke);\n").unwrap();
        fs::write(dir.join("src/schema.sql"), "CREATE TABLE articles (id uuid PRIMARY KEY);\n").unwrap();
        fs::write(dir.join("tests/articles.test.js"), "// @feedev RQ-AR-01 TS-AR-01\ntest('list articles', () => {});\n").unwrap();

        let model = json!({
            "meta": { "project": "Conduit" },
            "requirements": [
                { "id": "RQ-AR-01", "text": "게시글 목록 조회" },
                { "id": "RQ-AR-02", "text": "게시글 작성" }
            ],
            "functions": [
                { "id": "FN-AR-01", "name": "목록 조회", "requirements": ["RQ-AR-01"] },
                { "id": "FN-AR-02", "name": "글 작성", "requirements": ["RQ-AR-02"] }
            ],
            "interfaces": [
                { "id": "IF-AR-01", "name": "목록", "method": "GET", "path": "/api/articles", "service": "api", "function": "FN-AR-01" },
                { "id": "IF-AR-02", "name": "작성", "method": "POST", "path": "/api/articles", "service": "api", "function": "FN-AR-02" }
            ],
            "entities": [{ "id": "ENT-AR-01", "name": "Article", "table": "articles", "columns": [{ "name": "id", "type": "uuid", "pk": true }] }],
            "acceptance": [{ "id": "TS-AR-01", "title": "목록 조회 성공", "requirement": "RQ-AR-01", "given": "a", "when": "b", "then": "c" }]
        });
        let runs = vec![TestRunSummary { id: "1".into(), command: "npm test".into(), passed: true, summary: "1 passed".into(), linked_refs: vec![], created_at: "2026-11-23T01:00:00Z".into() }];
        let rep = analyze_code_trace(&model, &dir, &runs);
        assert_eq!(rep.verified_count, 1);
        assert_eq!(rep.coverage_pct, 50);
        assert!(rep.drifts.iter().any(|d| d.kind == "missing_impl" && d.target == "IF-AR-02"), "{:?}", rep.drifts);
        assert!(rep.drifts.iter().any(|d| d.kind == "shadow_api" && d.target == "DELETE /api/secret-admin"), "{:?}", rep.drifts);
        assert!(rep.reverse_sync_prompt.contains("/api/secret-admin"));
        assert!(rep.handover_markdown.contains("검증 완료") && rep.handover_markdown.contains("E2E 요구사항 추적표"));

        // AS-IS 동등성(Parity) 검증 테스트
        let baseline = analyze::AsIsReport {
            endpoints: vec![
                analyze::DiscoveredEndpoint { method: "GET".into(), path: "/api/articles".into(), file: "old/a.js".into(), line: 1, summary: String::new() },
                analyze::DiscoveredEndpoint { method: "POST".into(), path: "/api/legacy-only".into(), file: "old/b.js".into(), line: 2, summary: String::new() },
            ],
            entities: vec![analyze::DiscoveredEntity { name: "Article".into(), table: "articles".into(), file: "old/s.sql".into(), columns: vec!["id".into()] }],
            ..Default::default()
        };
        let parity_rep = analyze_code_trace_with_asis(&model, &dir, &runs, Some(&baseline));
        let p = parity_rep.as_is_parity.expect("AS-IS 동등성 리포트");
        assert_eq!((p.endpoints_total, p.endpoints_in_design, p.endpoints_in_new_code), (2, 1, 1));
        assert_eq!((p.entities_total, p.entities_in_design, p.entities_in_new_code), (1, 1, 1));
        assert_eq!(p.parity_pct, 66);
        assert!(parity_rep.handover_markdown.contains("기존 코드(AS-IS) → 리빌드(TO-BE) 동등성 검증"));
        let _ = fs::remove_dir_all(&dir);
    }
}
