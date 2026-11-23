//! 설계 원본(`model.json`)에서 구성도(SVG)를 자동으로 만든다.
//! 기존 `tools/figures.mjs`의 모델 기반 그림(프로세스 흐름 `flow-<id>.svg`, 화면 구성도 `screens.svg`)과
//! 호출 흐름 기반 시스템 구성도(`system-model.svg`)를 프로젝트에 구애받지 않게 일반화한 것이다.

use std::{collections::BTreeMap, fs, path::Path};

use serde_json::Value;

use super::docs::{list, s};
use crate::{FigureReport, review::{Model, drop_nulls}};

const INK: &str = "#1f2a35";
const LINE: &str = "#5b6b7a";
const MUTED: &str = "#5f6d79";
const FILL_PLAIN: &str = "#ffffff";
const FILL_USER: &str = "#f3f5f7";
const FILL_SERVICE: &str = "#eaf4ee";
const FILL_DATA: &str = "#f1eefa";
const FILL_OUTSIDE: &str = "#f6f6f6";
const FONT: &str = "-apple-system, BlinkMacSystemFont, 'Apple SD Gothic Neo', 'Malgun Gothic', 'Noto Sans KR', sans-serif";

fn esc(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

fn esc_attr(text: &str) -> String {
    esc(text).replace('"', "&quot;")
}

fn fmt_num(v: f64) -> String {
    let rounded = (v * 10.0).round() / 10.0;
    if (rounded.fract()).abs() < 1e-9 {
        format!("{}", rounded as i64)
    } else {
        format!("{rounded:.1}")
    }
}

fn draw_box(x: f64, y: f64, w: f64, h: f64, title: &str, sub: &[String], fill: &str) -> String {
    let total = 15.0 + (sub.len() as f64) * 14.0;
    let top = y + (h - total) / 2.0 + 12.0;
    let mut lines = vec![
        format!(r#"<rect x="{}" y="{}" width="{}" height="{}" rx="6" fill="{fill}" stroke="{LINE}" stroke-width="1.2"/>"#, fmt_num(x), fmt_num(y), fmt_num(w), fmt_num(h)),
        format!(r#"<text x="{}" y="{}" text-anchor="middle" font-size="13" font-weight="600" fill="{INK}">{}</text>"#, fmt_num(x + w / 2.0), fmt_num(top), esc(title)),
    ];
    for (i, line) in sub.iter().enumerate() {
        lines.push(format!(r#"<text x="{}" y="{}" text-anchor="middle" font-size="11" fill="{MUTED}">{}</text>"#, fmt_num(x + w / 2.0), fmt_num(top + 15.0 + (i as f64) * 14.0), esc(line)));
    }
    lines.join("\n")
}

fn draw_group(x: f64, y: f64, w: f64, h: f64, title: &str) -> String {
    format!(
        "<rect x=\"{}\" y=\"{}\" width=\"{}\" height=\"{}\" rx=\"8\" fill=\"none\" stroke=\"#93a1ae\" stroke-width=\"1.1\" stroke-dasharray=\"5 4\"/>\n<text x=\"{}\" y=\"{}\" font-size=\"11.5\" font-weight=\"600\" fill=\"{MUTED}\">{}</text>",
        fmt_num(x),
        fmt_num(y),
        fmt_num(w),
        fmt_num(h),
        fmt_num(x + 12.0),
        fmt_num(y + 18.0),
        esc(title)
    )
}

fn draw_arrow(points: &[(f64, f64)], dashed: bool) -> String {
    let pts: Vec<String> = points.iter().map(|(px, py)| format!("{},{}", fmt_num(*px), fmt_num(*py))).collect();
    let dash = if dashed { r#" stroke-dasharray="4 3""# } else { "" };
    format!(r#"<polyline points="{}" fill="none" stroke="{INK}" stroke-width="1.3"{dash} marker-end="url(#head)"/>"#, pts.join(" "))
}

fn wrap_svg(w: f64, h: f64, title: &str, parts: &[String]) -> String {
    let w_s = fmt_num(w);
    let h_s = fmt_num(h);
    let mut lines = vec![
        format!(r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {w_s} {h_s}" width="{w_s}" height="{h_s}" font-family="{FONT}" role="img" aria-label="{}">"#, esc_attr(title)),
        format!("<title>{}</title>", esc(title)),
        "<defs>".into(),
        format!(r#"<marker id="head" viewBox="0 0 10 10" refX="9" refY="5" markerWidth="7" markerHeight="7" orient="auto"><path d="M0,0 L10,5 L0,10 z" fill="{INK}"/></marker>"#),
        format!(r#"<marker id="tail" viewBox="0 0 10 10" refX="1" refY="5" markerWidth="7" markerHeight="7" orient="auto"><path d="M10,0 L0,5 L10,10 z" fill="{INK}"/></marker>"#),
        "</defs>".into(),
        format!(r#"<rect x="0" y="0" width="{w_s}" height="{h_s}" fill="{FILL_PLAIN}"/>"#),
    ];
    lines.extend(parts.iter().cloned());
    lines.push("</svg>".into());
    lines.push(String::new());
    lines.join("\n")
}

/// 글을 한 줄에 `max`자 안팎으로 나눈다. 빈칸에서만 끊는다
fn wrap_text(text: &str, max: usize) -> Vec<String> {
    let max = max.max(8);
    let mut out = Vec::new();
    let mut cur = String::new();
    for word in text.split(' ') {
        if word.is_empty() {
            continue;
        }
        let next_len = if cur.is_empty() { word.chars().count() } else { cur.chars().count() + 1 + word.chars().count() };
        if !cur.is_empty() && next_len > max {
            out.push(std::mem::take(&mut cur));
            cur.push_str(word);
        } else {
            if !cur.is_empty() {
                cur.push(' ');
            }
            cur.push_str(word);
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    if out.is_empty() {
        out.push(String::new());
    }
    out
}

/// 프로세스 흐름도(수행 주체별 세로 칸, 단계와 분기 화살표)
pub fn draw_process_flow(process: &Value) -> String {
    let steps = list(process, "steps");
    let mut lanes: Vec<&str> = Vec::new();
    // 자주 쓰는 순서가 있으면 그 차례를 먼저 두고, 나머지 수행 주체는 처음 나온 순서로 붙인다
    for preferred in ["환자", "사용자", "의료진", "관리자", "시스템"] {
        if steps.iter().any(|st| s(st, "actor") == preferred) {
            lanes.push(preferred);
        }
    }
    for st in steps {
        let actor = s(st, "actor");
        if !actor.is_empty() && !lanes.contains(&actor) {
            lanes.push(actor);
        }
    }
    if lanes.is_empty() {
        lanes.push("사용자");
    }
    let lane_w = 960.0 / (lanes.len() as f64);
    let box_w = (lane_w - 44.0).min(320.0).max(120.0);
    let per_line = ((box_w - 16.0) / 13.5).floor().max(8.0) as usize;
    let row = 92.0;
    let top = 50.0;
    let box_h = 66.0;
    let height = top + (steps.len().max(1) as f64) * row;

    let mut parts = Vec::new();
    for (i, actor) in lanes.iter().enumerate() {
        parts.push(draw_group(20.0 + (i as f64) * lane_w + 4.0, 14.0, lane_w - 8.0, height - 20.0, actor));
    }
    let mut prev: Option<(f64, f64, bool)> = None;
    for (i, st) in steps.iter().enumerate() {
        let actor = s(st, "actor");
        let lane_idx = lanes.iter().position(|a| *a == actor).unwrap_or(0);
        let cx = 20.0 + (lane_idx as f64) * lane_w + lane_w / 2.0;
        let y = top + (i as f64) * row;
        let wrapped = wrap_text(&format!("{}. {}", i + 1, s(st, "text")), per_line);
        let first = wrapped.first().cloned().unwrap_or_default();
        let mut sub: Vec<String> = wrapped.into_iter().skip(1).take(2).collect();
        let screen = s(st, "screen");
        let branch = s(st, "branch");
        let meta: Vec<String> = [(!screen.is_empty()).then(|| format!("화면 {screen}")), (!branch.is_empty()).then(|| format!("{branch} 단계"))].into_iter().flatten().collect();
        if !meta.is_empty() {
            sub.push(meta.join(" · "));
        }
        let fill = if branch == "예외" {
            FILL_OUTSIDE
        } else if !branch.is_empty() {
            FILL_PLAIN
        } else {
            FILL_SERVICE
        };
        parts.push(draw_box(cx - box_w / 2.0, y, box_w, box_h, &first, &sub, fill));
        if let Some((prev_cx, prev_y, prev_branch)) = prev {
            let dashed = !branch.is_empty() || prev_branch;
            let mid = prev_y + box_h + (row - box_h) / 2.0;
            if (prev_cx - cx).abs() < 0.1 {
                parts.push(draw_arrow(&[(cx, prev_y + box_h), (cx, y)], dashed));
            } else {
                parts.push(draw_arrow(&[(prev_cx, prev_y + box_h), (prev_cx, mid), (cx, mid), (cx, y)], dashed));
            }
        }
        prev = Some((cx, y, !branch.is_empty()));
    }
    wrap_svg(1000.0, height + 8.0, &format!("{} 흐름", s(process, "name")), &parts)
}

/// 화면 구성도(앱별 화면 묶음)
pub fn draw_screens_map(model: &Value) -> String {
    let apps = list(model, "apps");
    let screens = list(model, "screens");
    if apps.is_empty() {
        return wrap_svg(1000.0, 140.0, "화면 구성도", &[]);
    }
    let cols = apps.len().max(1);
    let col_w = (960.0 / (cols as f64)).min(320.0);
    let row = 32.0;
    let lists: Vec<(&Value, Vec<&Value>)> = apps.iter().map(|app| (app, screens.iter().filter(|sc| s(sc, "app") == s(app, "id")).collect())).collect();
    let max_rows = lists.iter().map(|(_, list)| list.len()).max().unwrap_or(1).max(1);
    let mut parts = Vec::new();
    for (i, (app, list)) in lists.iter().enumerate() {
        let x = 20.0 + (i as f64) * col_w;
        parts.push(draw_group(x, 14.0, col_w - 12.0, 42.0 + (max_rows as f64) * row, &format!("{} 화면 {}개", s(app, "label"), list.len())));
        for (j, sc) in list.iter().enumerate() {
            parts.push(draw_box(x + 14.0, 44.0 + (j as f64) * row, col_w - 40.0, 26.0, &format!("{} {}", s(sc, "id"), s(sc, "title")), &[], FILL_PLAIN));
        }
    }
    wrap_svg(1000.0, 70.0 + (max_rows as f64) * row, "화면 구성도", &parts)
}

/// 원본(`resources`, `services`, `actions`)에서 뽑는 일반 시스템 구성도
pub fn draw_system_overview(raw: &Value) -> String {
    let model: Model = serde_json::from_value(drop_nulls(raw.clone())).unwrap_or_default();
    let rows = model.diagram();
    if rows.is_empty() {
        return wrap_svg(1000.0, 140.0, "시스템 구성도", &[]);
    }
    let mut parts = Vec::new();
    let mut y = 20.0;
    let mut centers = Vec::new();
    for (group_name, nodes) in &rows {
        let per_row = 4usize;
        let line_count = nodes.len().div_ceil(per_row).max(1);
        let group_h = 34.0 + (line_count as f64) * 68.0 + 8.0;
        parts.push(draw_group(20.0, y, 960.0, group_h, group_name));
        let fill = match group_name.as_str() {
            "서비스" => FILL_SERVICE,
            "데이터" => FILL_DATA,
            "사용자" => FILL_USER,
            _ => FILL_PLAIN,
        };
        let box_w = 216.0;
        for (idx, node) in nodes.iter().enumerate() {
            let col = idx % per_row;
            let r = idx / per_row;
            let bx = 36.0 + (col as f64) * (box_w + 18.0);
            let by = y + 32.0 + (r as f64) * 68.0;
            let sub = if node.sub.is_empty() { vec![] } else { vec![node.sub.clone()] };
            parts.push(draw_box(bx, by, box_w, 52.0, &node.label, &sub, fill));
        }
        centers.push((y, y + group_h));
        y += group_h + 24.0;
    }
    for pair in centers.windows(2) {
        parts.push(draw_arrow(&[(500.0, pair[0].1), (500.0, pair[1].0)], false));
    }
    wrap_svg(1000.0, (y + 8.0).max(160.0), "시스템 구성도", &parts)
}

/// 원본(`entities`)에서 뽑는 논리 데이터 구성도(`data.svg`)
pub fn draw_data_map(raw: &Value) -> String {
    let entities = list(raw, "entities");
    if entities.is_empty() {
        return wrap_svg(1000.0, 140.0, "데이터 구성도", &[draw_box(340.0, 40.0, 320.0, 56.0, "데이터 모델 초안", &["엔티티 정의 대기".into()], FILL_DATA)]);
    }
    let cols = 3usize;
    let box_w = 296.0;
    let gap_x = 26.0;
    let gap_y = 22.0;
    let box_h = 104.0;
    let mut parts = Vec::new();
    let row_count = entities.len().div_ceil(cols).max(1);
    let total_h = 46.0 + (row_count as f64) * (box_h + gap_y) + 20.0;
    parts.push(draw_group(18.0, 14.0, 964.0, total_h - 24.0, &format!("논리 데이터 모델 ({}개 엔티티)", entities.len())));
    for (idx, ent) in entities.iter().enumerate() {
        let col = idx % cols;
        let r = idx / cols;
        let bx = 34.0 + (col as f64) * (box_w + gap_x);
        let by = 48.0 + (r as f64) * (box_h + gap_y);
        let name = s(ent, "name");
        let table = s(ent, "table");
        let title = if name.is_empty() { table.to_string() } else if table.is_empty() || name.eq_ignore_ascii_case(table) { name.to_string() } else { format!("{name} ({table})") };
        let col_names: Vec<String> = list(ent, "columns")
            .iter()
            .take(5)
            .map(|c| {
                let cname = s(c, "name");
                let pk = c.get("pk").and_then(Value::as_bool).unwrap_or(false);
                if pk { format!("{cname} [PK]") } else { cname.to_string() }
            })
            .collect();
        let mut sub = Vec::new();
        let eid = s(ent, "id");
        if !eid.is_empty() {
            sub.push(eid.to_string());
        }
        if !col_names.is_empty() {
            let joined = col_names.join(", ");
            for line in wrap_text(&joined, 26).into_iter().take(2) {
                sub.push(line);
            }
        }
        parts.push(draw_box(bx, by, box_w, box_h, &title, &sub, FILL_DATA));
    }
    wrap_svg(1000.0, total_h.max(160.0), "데이터 구성도", &parts)
}

/// 원본에서 자동으로 만들 수 있는 그림(파일 이름 → SVG 글)
pub fn render_model_figures(model: &Value) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    if !list(model, "apps").is_empty() {
        out.insert("screens.svg".into(), draw_screens_map(model));
    }
    for process in list(model, "processes") {
        let id = s(process, "id");
        if !id.is_empty() && !id.contains('/') && !id.contains('\\') && !id.contains("..") {
            out.insert(format!("flow-{}.svg", id.to_ascii_lowercase()), draw_process_flow(process));
        }
    }
    out
}

/// 모델 기반 구성도(`screens.svg`, `flow-*.svg`)를 `assets/figures/` 에 쓴다.
/// `check_only` 가 참이면 파일을 쓰지 않고 낡았거나 없는 그림만 찾아 돌려준다.
pub fn sync(base: &Path, check_only: bool) -> Result<FigureReport, String> {
    let raw: Value = fs::read_to_string(base.join("model.json")).map_err(|_| "원본(model.json)을 찾지 못했습니다".to_string()).and_then(|t| serde_json::from_str(&t).map_err(|e| format!("원본을 읽지 못했습니다: {e}")))?;
    let expected = render_model_figures(&raw);
    let out_dir = base.join("assets").join("figures");
    let mut report = FigureReport::default();
    if !check_only {
        fs::create_dir_all(&out_dir).map_err(|e| format!("그림 폴더를 만들지 못했습니다: {e}"))?;
    }
    for (name, svg) in expected {
        let path = out_dir.join(&name);
        let current = fs::read_to_string(&path).ok();
        if current.as_deref() != Some(svg.as_str()) {
            report.stale.push(name.clone());
            if !check_only {
                fs::write(&path, &svg).map_err(|e| format!("그림을 쓰지 못했습니다({name}): {e}"))?;
                report.generated.push(name);
            }
        }
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn generates_process_flows_and_screens_map_and_detects_staleness() {
        let dir = std::env::temp_dir().join(format!("feedev-figures-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let model = json!({
            "apps": [{ "id": "web", "label": "사용자", "widths": ["pc"] }],
            "screens": [{ "id": "UI-EX-010", "app": "web", "title": "공지 목록" }],
            "processes": [{ "id": "PR-EX-01", "name": "공지 확인", "steps": [
                { "id": "PR-EX-01-01", "actor": "사용자", "text": "공지 목록을 연다", "screen": "UI-EX-010" },
                { "id": "PR-EX-01-02", "actor": "시스템", "text": "메일을 보낸다", "branch": "선택" }
            ]}],
            "services": [{ "id": "api", "label": "업무 서비스" }],
            "resources": [{ "id": "browser", "label": "브라우저", "group": "사용자" }],
            "actions": [{ "id": "ACT-EX-01", "steps": [{ "node": "browser" }, { "node": "svc:api" }] }]
        });
        fs::write(dir.join("model.json"), serde_json::to_string(&model).unwrap()).unwrap();

        let before = sync(&dir, true).unwrap();
        assert_eq!(before.stale, ["flow-pr-ex-01.svg", "screens.svg"]);
        assert!(before.generated.is_empty());

        let made = sync(&dir, false).unwrap();
        assert_eq!(made.generated, ["flow-pr-ex-01.svg", "screens.svg"]);
        assert!(sync(&dir, true).unwrap().stale.is_empty());

        let flow = fs::read_to_string(dir.join("assets/figures/flow-pr-ex-01.svg")).unwrap();
        assert!(flow.contains("<svg ") && flow.contains("공지 확인 흐름") && flow.contains("화면 UI-EX-010"));
        let sys = draw_system_overview(&model);
        assert!(sys.contains("시스템 구성도") && sys.contains("브라우저"));
        fs::remove_dir_all(&dir).unwrap();
    }
}
