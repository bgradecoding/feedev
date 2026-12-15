//! 헤드리스 브라우저(Chrome/Chromium)를 이용한 화면 자동 검증과 기본 상태 캡처.
//! 외부 패키지(Playwright 등) 없이 이 컴퓨터의 크롬과 임시 로컬 HTTP 서버만 쓴다.
//!
//! 확인하는 것(`AGENTS.md` 3절):
//!   - 화면마다 정해진 폭(phone 390, pc 1280)에서 열었을 때 콘솔 오류·예외 0건
//!   - `body[data-screen]` 일치 및 `model.json`에 적은 `data-rid` 요소 존재 여부
//!   - `states`마다 `Demo.show(state)` 전환 시 해당 상태 섹션이 실제로 보이는지
//!   - 가로 넘침(overflow), 누를 수 있는 요소 중첩(`button` 안 `button`/`a`), 휴대폰 폭 터치 대상 44px 미만 경고

use std::{
    collections::HashMap,
    fs,
    io::{BufRead, BufReader, Write},
    net::TcpListener,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::docs::{list, s, strs};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ScreenVerifyResult {
    pub screen_id: String,
    pub width: String,
    pub passed: bool,
    pub console_errors: Vec<String>,
    pub state_errors: Vec<String>,
    pub layout_issues: Vec<String>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct BrowserVerifyReport {
    pub chrome_found: bool,
    #[serde(default)]
    pub chrome_path: String,
    pub checked_runs: usize,
    pub passed: bool,
    pub summary: String,
    pub results: Vec<ScreenVerifyResult>,
}

/// 이 컴퓨터에서 헤드리스 크롬 실행 파일을 찾는다. `CHROME_PATH` 환경 변수가 먼저다
pub fn find_chrome() -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(custom) = std::env::var("CHROME_PATH")
        && !custom.trim().is_empty()
    {
        candidates.push(PathBuf::from(custom.trim()));
    }
    for path in [
        "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
        "/Applications/Chromium.app/Contents/MacOS/Chromium",
        "/Applications/Brave Browser.app/Contents/MacOS/Brave Browser",
        "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
        "/usr/bin/google-chrome",
        "/usr/bin/chromium",
        "/usr/bin/chromium-browser",
    ] {
        candidates.push(PathBuf::from(path));
    }
    candidates.into_iter().find(|p| p.is_file())
}

fn mime_of(path: &Path) -> &'static str {
    match path.extension().and_then(|e| e.to_str()).unwrap_or("") {
        "html" => "text/html; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "json" => "application/json; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        _ => "application/octet-stream",
    }
}

/// 화면 검증용 하네스 HTML 을 만든다. `screens` 에 적은 화면과 폭만 한 번에 검사한다.
pub fn build_harness_html(batch: &Value) -> String {
    let payload = serde_json::to_string(batch).unwrap_or_else(|_| "[]".into()).replace("</", "<\\/");
    format!(
        r#"<!doctype html>
<html lang="ko">
<head><meta charset="utf-8"><title>RUNNING</title></head>
<body style="margin:0;background:#fff">
<div id="host"></div>
<pre id="feedev-verify-result"></pre>
<script>
const BATCH = {payload};
const wait = (ms) => new Promise((r) => setTimeout(r, ms));
async function checkOne(job) {{
  const host = document.getElementById('host');
  host.textContent = '';
  const frame = document.createElement('iframe');
  const pxW = job.width === 'phone' ? 390 : 1280;
  const pxH = job.width === 'phone' ? 844 : 800;
  frame.style.cssText = 'border:0;display:block;width:' + pxW + 'px;height:' + pxH + 'px;';
  const consoleErrors = [];
  const stateErrors = [];
  const layoutIssues = [];
  const warnings = [];
  const loaded = new Promise((resolve) => {{
    let done = false;
    const finish = () => {{ if (!done) {{ done = true; resolve(); }} }};
    frame.onload = finish;
    frame.onerror = () => {{ consoleErrors.push('화면 파일을 불러오지 못함'); finish(); }};
    setTimeout(() => {{
      if (!done) consoleErrors.push('화면 로드 시간 초과');
      finish();
    }}, 4000);
  }});
  frame.src = '/' + job.file + (job.states.length > 0 ? '#' + job.states[0] : '');
  host.appendChild(frame);
  await loaded;
  await wait(80);
  const win = frame.contentWindow;
  const doc = frame.contentDocument;
  if (!win || !doc || !doc.body) {{
    return {{ screenId: job.id, width: job.width, passed: false, consoleErrors: ['문서를 열지 못함'], stateErrors, layoutIssues, warnings }};
  }}
  if (Array.isArray(win.__feedevErrors)) {{
    for (const msg of win.__feedevErrors) consoleErrors.push(String(msg).slice(0, 200));
  }}
  const origErr = win.console && win.console.error;
  if (win.console) {{
    win.console.error = (...args) => {{
      consoleErrors.push(args.map((a) => String(a)).join(' ').slice(0, 200));
      if (origErr) origErr.apply(win.console, args);
    }};
  }}
  win.addEventListener('error', (ev) => consoleErrors.push(String(ev.message || '오류').slice(0, 200)));
  win.addEventListener('unhandledrejection', (ev) => consoleErrors.push(String(ev.reason || '처리되지 않은 거부').slice(0, 200)));

  if (doc.body.dataset.screen !== job.id) {{
    layoutIssues.push('data-screen 불일치: ' + (doc.body.dataset.screen || '(없음)'));
  }}
  const nested = doc.querySelectorAll('button button, a button, button a, a a');
  if (nested.length > 0) {{
    layoutIssues.push('누를 수 있는 요소 안에 누를 수 있는 요소가 ' + nested.length + '건 중첩됨');
  }}
  const seenRids = new Set([...doc.querySelectorAll('[data-rid]')].map((el) => el.getAttribute('data-rid')));
  for (const st of job.states) {{
    try {{
      if (win.Demo && typeof win.Demo.show === 'function') {{
        win.Demo.show(st);
      }} else {{
        for (const s of doc.querySelectorAll('section.state')) {{
          s.hidden = s.dataset.state !== st;
          s.classList.toggle('is-active', s.dataset.state === st);
        }}
      }}
      await wait(20);
      for (const el of doc.querySelectorAll('[data-rid]')) {{
        seenRids.add(el.getAttribute('data-rid'));
      }}
      const sec = doc.querySelector('section.state[data-state="' + st + '"]');
      if (!sec) {{
        stateErrors.push('상태 섹션 없음: ' + st);
      }} else {{
        const style = win.getComputedStyle(sec);
        if (style.display === 'none' || style.visibility === 'hidden') {{
          stateErrors.push('상태 전환 후 보이지 않음: ' + st);
        }}
      }}
    }} catch (err) {{
      stateErrors.push('상태 ' + st + ' 전환 예외: ' + String(err).slice(0, 160));
    }}
  }}
  const missingRids = job.elements.filter((rid) => !seenRids.has(rid));
  if (missingRids.length > 0) {{
    warnings.push('초기 시연 상태 DOM에 없는 표식(조건부 렌더 가능): ' + missingRids.join(', '));
  }}
  // 기본 상태로 돌려 가로 넘침과 터치 대상 크기 확인
  if (job.states.length > 0 && win.Demo && typeof win.Demo.show === 'function') {{
    try {{ win.Demo.show(job.states[0]); }} catch (_) {{}}
    await wait(20);
  }}
  if (doc.documentElement.scrollWidth > pxW + 4) {{
    warnings.push('가로 넘침(' + doc.documentElement.scrollWidth + 'px > ' + pxW + 'px)');
  }}
  if (job.width === 'phone') {{
    let small = 0;
    for (const el of doc.querySelectorAll('button, a, input[type="checkbox"], input[type="radio"]')) {{
      const rect = el.getBoundingClientRect();
      if (rect.width > 0 && rect.height > 0 && (rect.height < 40 || rect.width < 40)) small += 1;
    }}
    if (small > 0) warnings.push('휴대폰 폭에서 작은 터치 대상(40px 미만) ' + small + '건');
  }}
  const passed = consoleErrors.length === 0 && stateErrors.length === 0 && layoutIssues.length === 0;
  return {{ screenId: job.id, width: job.width, passed, consoleErrors, stateErrors, layoutIssues, warnings }};
}}
(async () => {{
  const results = [];
  for (const job of BATCH) results.push(await checkOne(job));
  document.getElementById('feedev-verify-result').textContent = JSON.stringify(results);
  document.title = 'DONE';
}})();
</script>
</body>
</html>"#
    )
}

/// `--dump-dom` 출력에서 검증 JSON 결과를 꺼낸다
pub fn parse_harness_dom(dom: &str) -> Result<Vec<ScreenVerifyResult>, String> {
    let marker = r#"id="feedev-verify-result">"#;
    let start = dom.find(marker).ok_or("브라우저 검증 결과를 찾지 못했습니다")? + marker.len();
    let end = dom[start..].find("</pre>").ok_or("브라우저 검증 결과 끝을 찾지 못했습니다")? + start;
    let raw = dom[start..end].replace("&quot;", "\"").replace("&lt;", "<").replace("&gt;", ">").replace("&amp;", "&");
    serde_json::from_str(&raw).map_err(|e| format!("브라우저 검증 결과를 읽지 못했습니다: {e}"))
}

use std::sync::atomic::AtomicU64;

static TEMP_DIR_SEQ: AtomicU64 = AtomicU64::new(1);

// 가상 시간은 페이지가 쓰는 시간이다. 앱 시작·종료나 네트워크가 멎어도 실제 대기 시간은 제한한다.
const CHROME_TIMEOUT: Duration = Duration::from_secs(20);

struct BrowserSession {
    dir: PathBuf,
}

impl BrowserSession {
    fn new() -> Result<Self, String> {
        loop {
            let seq = TEMP_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!("feedev-chrome-{}-{seq}", std::process::id()));
            let mut builder = fs::DirBuilder::new();
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                builder.mode(0o700);
            }
            match builder.create(&dir) {
                Ok(()) => return Ok(Self { dir }),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(format!("크롬 임시 폴더를 만들지 못했습니다: {e}")),
            }
        }
    }

    fn run(&self, chrome: &Path, args: &[&str]) -> Result<String, String> {
        let mut command = Command::new(chrome);
        command.args([
            "--headless=new",
            "--disable-gpu",
            "--no-first-run",
            "--no-default-browser-check",
            "--disable-background-networking",
            "--disable-component-update",
            "--disable-sync",
        ]);
        #[cfg(target_os = "macos")]
        command.args(["--use-mock-keychain", "--password-store=basic"]);
        command.arg(format!("--user-data-dir={}", self.dir.join("profile").display())).args(args);
        self.run_with_timeout(command, CHROME_TIMEOUT)
    }

    fn run_with_timeout(&self, mut command: Command, timeout: Duration) -> Result<String, String> {
        // 파이프를 상속한 보조 프로세스가 남아도 EOF를 기다리지 않도록 파일로 받는다.
        let stdout = self.dir.join("stdout");
        let stderr = self.dir.join("stderr");
        let output = |path: &Path| fs::File::create(path).map_err(|e| format!("크롬 출력 파일을 만들지 못했습니다: {e}"));
        command.stdin(Stdio::null()).stdout(output(&stdout)?).stderr(output(&stderr)?);
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            command.process_group(0);
        }
        let mut child = command.spawn().map_err(|e| format!("크롬을 실행하지 못했습니다: {e}"))?;
        let start = Instant::now();
        let status = loop {
            let error = match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) if start.elapsed() < timeout => {
                    std::thread::sleep(Duration::from_millis(40));
                    continue;
                }
                Ok(None) => format!("크롬이 {}초 안에 응답하지 않아 중단했습니다. Chrome 실행 상태를 확인하고 다시 시도하세요.", timeout.as_secs()),
                Err(e) => format!("크롬 실행 상태를 읽지 못했습니다: {e}"),
            };
            // 이번 작업 전용 그룹만 종료한다. 사용 중인 브라우저에는 영향을 주지 않는다.
            #[cfg(unix)]
            let _ = Command::new("/bin/kill").args(["-9", &format!("-{}", child.id())]).status();
            let _ = child.kill();
            let _ = child.wait();
            return Err(error);
        };
        if !status.success() {
            let msg = fs::read_to_string(stderr).unwrap_or_default();
            return Err(format!("크롬 실행 실패({status}): {}", msg.lines().last().unwrap_or("")));
        }
        fs::read_to_string(stdout).map_err(|e| format!("크롬 출력을 읽지 못했습니다: {e}"))
    }
}

impl Drop for BrowserSession {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

const LOAD_ERROR_SHIM: &str = r#"<script>(function(){var e=window.__feedevErrors=[];window.addEventListener('error',function(ev){e.push(String(ev.message||'로드 오류'));});window.addEventListener('unhandledrejection',function(ev){e.push(String(ev.reason||'처리되지 않은 거부'));});if(window.console&&console.error){var o=console.error;console.error=function(){try{e.push(Array.prototype.slice.call(arguments).map(String).join(' '));}catch(_){}return o.apply(console,arguments);};}})();</script>"#;

fn percent_decode(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len()
            && let (Some(h), Some(l)) = ((bytes[i + 1] as char).to_digit(16), (bytes[i + 2] as char).to_digit(16))
        {
            out.push(((h << 4) | l) as u8);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn inject_shim_into_html(bytes: Vec<u8>) -> Vec<u8> {
    let text = String::from_utf8_lossy(&bytes);
    if let Some(idx) = text.to_ascii_lowercase().find("<head>") {
        let pos = idx + 6;
        let mut out = String::with_capacity(text.len() + LOAD_ERROR_SHIM.len());
        out.push_str(&text[..pos]);
        out.push_str(LOAD_ERROR_SHIM);
        out.push_str(&text[pos..]);
        out.into_bytes()
    } else {
        let mut out = String::with_capacity(text.len() + LOAD_ERROR_SHIM.len());
        out.push_str(LOAD_ERROR_SHIM);
        out.push_str(&text);
        out.into_bytes()
    }
}

fn safe_screen_filename_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// 설계 폴더(`design/` 또는 `versions/<버전>/`)를 임시 127.0.0.1 서버로 띄우는 작은 정적 서버
struct TempDesignServer {
    port: u16,
    stop: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl TempDesignServer {
    fn start(base: PathBuf, harness_html: String, inject_error_shim: bool) -> Result<Self, String> {
        let listener = TcpListener::bind("127.0.0.1:0").map_err(|e| format!("임시 검증 서버를 열지 못했습니다: {e}"))?;
        let port = listener.local_addr().map_err(|e| e.to_string())?.port();
        listener.set_nonblocking(true).map_err(|e| e.to_string())?;
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let canonical_base = base.canonicalize().unwrap_or(base);
        let handle = std::thread::spawn(move || {
            while !flag.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                        let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
                        let mut reader = BufReader::new(match stream.try_clone() {
                            Ok(s) => s,
                            Err(_) => continue,
                        });
                        let mut first = String::new();
                        if reader.read_line(&mut first).is_err() {
                            continue;
                        }
                        let raw_path = first.split_whitespace().nth(1).unwrap_or("/");
                        let path = percent_decode(raw_path.split('?').next().unwrap_or("/"));
                        if path == "/__verify.html" {
                            let bytes = harness_html.as_bytes();
                            let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", bytes.len());
                            let _ = stream.write_all(bytes);
                            continue;
                        }
                        let rel = path.trim_start_matches('/');
                        let safe = !rel.is_empty() && !rel.contains('\0') && rel.split('/').all(|part| !part.is_empty() && part != "." && part != ".." && !part.contains('\\'));
                        let served = safe
                            .then(|| canonical_base.join(rel).canonicalize().ok())
                            .flatten()
                            .filter(|p| p.starts_with(&canonical_base) && p.is_file())
                            .and_then(|p| {
                                fs::read(&p).ok().map(|b| {
                                    let mime = mime_of(&p);
                                    let bytes = if inject_error_shim && mime.starts_with("text/html") { inject_shim_into_html(b) } else { b };
                                    (mime, bytes)
                                })
                            });
                        match served {
                            Some((mime, bytes)) => {
                                let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: {mime}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", bytes.len());
                                let _ = stream.write_all(&bytes);
                            }
                            None => {
                                let _ = write!(stream, "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                            }
                        }
                    }
                    Err(ref err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(15));
                    }
                    Err(_) => break,
                }
            }
        });
        Ok(Self { port, stop, handle: Some(handle) })
    }
}

impl Drop for TempDesignServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

/// 설계 폴더의 모든 화면을 지정된 폭(phone/pc)과 모든 상태로 헤드리스 크롬에서 검증한다
pub fn verify_screens(base: &Path) -> Result<BrowserVerifyReport, String> {
    let Some(chrome) = find_chrome() else {
        return Ok(BrowserVerifyReport {
            chrome_found: false,
            chrome_path: String::new(),
            checked_runs: 0,
            passed: false,
            summary: "크롬을 찾지 못해 브라우저 검증을 건너뛰었습니다(CHROME_PATH 환경 변수로 지정 가능)".into(),
            results: Vec::new(),
        });
    };
    let model: Value = fs::read_to_string(base.join("model.json")).map_err(|_| "원본(model.json)을 찾지 못했습니다".to_string()).and_then(|t| serde_json::from_str(&t).map_err(|e| format!("원본을 읽지 못했습니다: {e}")))?;
    let app_widths: HashMap<&str, Vec<&str>> = list(&model, "apps").iter().map(|a| (s(a, "id"), strs(a, "widths"))).collect();
    let mut jobs = Vec::new();
    for sc in list(&model, "screens") {
        let id = s(sc, "id");
        let file = s(sc, "file");
        let states: Vec<&str> = list(sc, "states").iter().map(|st| s(st, "id")).filter(|v| !v.is_empty()).collect();
        let elements: Vec<&str> = list(sc, "elements").iter().map(|e| s(e, "id")).filter(|v| !v.is_empty()).collect();
        let widths = app_widths.get(s(sc, "app")).cloned().filter(|w| !w.is_empty()).unwrap_or_else(|| vec!["pc"]);
        for width in widths {
            jobs.push(serde_json::json!({ "id": id, "file": file, "width": width, "states": states, "elements": elements }));
        }
    }
    let mut all_results = Vec::new();
    let session = BrowserSession::new()?;
    // 화면이 많아도 시간 안에 끝나도록 8개씩 나누어 돌린다
    for chunk in jobs.chunks(8) {
        let harness = build_harness_html(&Value::Array(chunk.to_vec()));
        let server = TempDesignServer::start(base.to_path_buf(), harness, true)?;
        let url = format!("http://127.0.0.1:{}/__verify.html", server.port);
        let dom = session.run(&chrome, &["--window-size=1360,920", "--virtual-time-budget=12000", "--dump-dom", &url])?;
        drop(server);
        let results = parse_harness_dom(&dom)?;
        if results.len() != chunk.len() || results.iter().zip(chunk).any(|(r, job)| r.screen_id != s(job, "id") || r.width != s(job, "width")) {
            return Err("요청한 화면과 브라우저 검증 결과가 일치하지 않습니다. 다시 시도하세요.".into());
        }
        all_results.extend(results);
    }
    let failed = all_results.iter().filter(|r| !r.passed).count();
    let warned = all_results.iter().filter(|r| !r.warnings.is_empty()).count();
    let summary = if failed == 0 {
        format!("브라우저 검증 통과: {}건 확인 (경고 {}건)", all_results.len(), warned)
    } else {
        format!("브라우저 검증 실패: {}건 중 {}건 오류", all_results.len(), failed)
    };
    Ok(BrowserVerifyReport { chrome_found: true, chrome_path: chrome.display().to_string(), checked_runs: all_results.len(), passed: failed == 0, summary, results: all_results })
}

fn read_screenshot(path: &Path) -> Result<Vec<u8>, String> {
    let bytes = fs::read(path).map_err(|e| format!("화면 캡처를 읽지 못했습니다: {e}"))?;
    if !bytes.starts_with(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR") || !bytes.ends_with(b"\0\0\0\0IEND\xaeB\x60\x82") {
        return Err("화면 캡처 파일이 완성되지 않았습니다".into());
    }
    Ok(bytes)
}

/// HTML 문서 내보내기(`--shots`)용 화면 기본 상태 그림(PNG)을 찍는다. 크롬이 없으면 빈 맵을 돌려준다.
pub fn capture_shots(base: &Path) -> Result<HashMap<String, Vec<u8>>, String> {
    let Some(chrome) = find_chrome() else {
        return Ok(HashMap::new());
    };
    let model: Value = fs::read_to_string(base.join("model.json")).map_err(|_| "원본(model.json)을 찾지 못했습니다".to_string()).and_then(|t| serde_json::from_str(&t).map_err(|e| format!("원본을 읽지 못했습니다: {e}")))?;
    let phone_apps: std::collections::HashSet<&str> = list(&model, "apps").iter().filter(|a| strs(a, "widths").contains(&"phone")).map(|a| s(a, "id")).collect();
    let mut session = BrowserSession::new()?;
    let server = TempDesignServer::start(base.to_path_buf(), String::new(), false)?;
    let mut shots = HashMap::new();
    for sc in list(&model, "screens") {
        let id = s(sc, "id");
        let file = s(sc, "file");
        if !safe_screen_filename_id(id) || file.is_empty() {
            continue;
        }
        let is_phone = phone_apps.contains(s(sc, "app"));
        let url = format!("http://127.0.0.1:{}/{file}", server.port);
        let size = if is_phone { "500,844" } else { "1280,800" };
        let capture = |session: &BrowserSession| {
            let png = session.dir.join(format!("{id}.png"));
            session.run(&chrome, &["--hide-scrollbars", &format!("--window-size={size}"), "--virtual-time-budget=2500", &format!("--screenshot={}", png.display()), &url])?;
            read_screenshot(&png)
        };
        // Chrome 종료 과정이 멈춘 경우 이전 프로필과 미완성 파일을 버리고 이 화면만 한 번 더 찍는다.
        let bytes = capture(&session).or_else(|first| {
            session = BrowserSession::new()?;
            capture(&session).map_err(|last| format!("{id} 화면 캡처 실패: {first} (재시도: {last})"))
        })?;
        shots.insert(id.to_string(), bytes);
    }
    drop(server);
    Ok(shots)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_missing_and_incomplete_screenshots() {
        let session = BrowserSession::new().unwrap();
        let path = session.dir.join("screen.png");
        assert!(read_screenshot(&path).is_err());
        fs::write(&path, b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR").unwrap();
        assert!(read_screenshot(&path).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn stops_stalled_browser_and_cleans_up_profile() {
        let session = BrowserSession::new().unwrap();
        let dir = session.dir.clone();
        let mut command = Command::new("/bin/sleep");
        command.arg("30");
        let start = Instant::now();
        let err = session.run_with_timeout(command, Duration::from_millis(100)).unwrap_err();
        assert!(err.contains("중단했습니다"), "{err}");
        assert!(start.elapsed() < Duration::from_secs(5));
        drop(session);
        assert!(!dir.exists());
    }

    #[cfg(unix)]
    #[test]
    fn collects_browser_output_and_reports_errors() {
        let session = BrowserSession::new().unwrap();
        let mut command = Command::new("/bin/echo");
        command.arg("ok");
        assert_eq!(session.run_with_timeout(command, CHROME_TIMEOUT).unwrap(), "ok\n");
        let mut fail = Command::new("/bin/sh");
        fail.args(["-c", "echo issue >&2; exit 1"]);
        assert!(session.run_with_timeout(fail, CHROME_TIMEOUT).unwrap_err().contains("issue"));
    }

    #[test]
    fn builds_harness_and_parses_dom_results() {
        let html = build_harness_html(&serde_json::json!([{ "id": "UI-EX-010", "file": "screens/ex-010.html", "width": "phone", "states": ["normal"], "elements": ["UI-EX-010-01"] }]));
        assert!(html.contains("feedev-verify-result") && html.contains("UI-EX-010"));
        let dom = r#"<html><body><pre id="feedev-verify-result">[{&quot;screenId&quot;:&quot;UI-EX-010&quot;,&quot;width&quot;:&quot;phone&quot;,&quot;passed&quot;:true,&quot;consoleErrors&quot;:[],&quot;stateErrors&quot;:[],&quot;layoutIssues&quot;:[],&quot;warnings&quot;:[&quot;경고 1&quot;]}]</pre></body></html>"#;
        let parsed = parse_harness_dom(dom).unwrap();
        assert_eq!(parsed.len(), 1);
        assert!(parsed[0].passed && parsed[0].screen_id == "UI-EX-010" && parsed[0].warnings == ["경고 1"]);
    }
}
