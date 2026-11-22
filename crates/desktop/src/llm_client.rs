//! LLM 연결에 실제로 요청을 보낸다. 무엇을 보내고 어떻게 읽는지는 `feedev_core::llm` 이 정한다.
//! 요청은 기다리는 동안 화면이 멈추지 않게 뒤쪽 실행기에서 부른다(`ui::run`).

use std::{
    io::Read,
    path::PathBuf,
    time::{Duration, Instant},
};

use feedev_core::llm::{self, ChatReply, Connection, HttpRequest, ModelInfo};
use serde_json::Value;

/// 답이 터무니없이 크면 끊는다(모델 목록이 가장 크다)
const MAX_BODY: u64 = 32 * 1024 * 1024;

fn transport_message(err: &ureq::Transport) -> String {
    match err.kind() {
        ureq::ErrorKind::ConnectionFailed => "서버에 붙지 못했습니다. 주소가 맞는지, 로컬 모델 서버(Ollama, LM Studio)가 켜져 있는지 확인하십시오".into(),
        ureq::ErrorKind::Dns => "주소의 호스트를 찾지 못했습니다".into(),
        ureq::ErrorKind::Io => "답을 받다가 끊겼거나 시간 안에 답이 오지 않았습니다. 큰 로컬 모델은 처음 올릴 때 오래 걸립니다(대기 시간을 늘려 보십시오)".into(),
        ureq::ErrorKind::TooManyRedirects => "서버가 다른 주소로 넘겼습니다. 주소를 확인하십시오".into(),
        _ => "요청을 보내지 못했습니다. 주소를 확인하십시오".into(),
    }
}

fn read_json(res: ureq::Response) -> Value {
    let mut text = String::new();
    let _ = res.into_reader().take(MAX_BODY).read_to_string(&mut text);
    serde_json::from_str(&text).unwrap_or(Value::Null)
}

/// 요청 하나를 보내고 JSON 답을 받는다. 다른 주소로 넘기는 답은 따라가지 않는다(키를 다른 곳에 보내지 않게).
pub fn send(req: &HttpRequest, timeout: Duration) -> Result<Value, String> {
    let agent = ureq::AgentBuilder::new().timeout_connect(Duration::from_secs(5)).timeout(timeout).redirects(0).build();
    let mut call = agent.request(req.method, &req.url);
    for (name, value) in &req.headers {
        call = call.set(name, value);
    }
    let result = match &req.body {
        Some(body) => call.send_json(body),
        None => call.call(),
    };
    match result {
        Ok(res) if (300..400).contains(&res.status()) => Err("서버가 다른 주소로 넘겼습니다. 주소를 확인하십시오".into()),
        Ok(res) => Ok(read_json(res)),
        Err(ureq::Error::Status(code, res)) => Err(llm::describe_error(code, &read_json(res))),
        Err(ureq::Error::Transport(err)) => Err(transport_message(&err)),
    }
}

pub fn list_models(conn: &Connection, key: &str) -> Result<Vec<ModelInfo>, String> {
    let body = send(&llm::models_request(conn, key), Duration::from_secs(20))?;
    let models = llm::parse_models(conn.wire(), &body);
    if models.is_empty() { Err("모델 목록이 비어 있습니다. 로컬 서버라면 모델을 먼저 받아 두십시오. 모델 이름은 직접 적어도 됩니다".into()) } else { Ok(models) }
}

pub struct TestOutcome {
    pub reply: ChatReply,
    pub millis: u128,
}

/// 짧은 질문 하나를 보내 답이 오는지 본다
pub fn test(conn: &Connection, key: &str) -> Result<TestOutcome, String> {
    if conn.model.trim().is_empty() {
        return Err("모델 이름을 먼저 고르거나 적으십시오".into());
    }
    let started = Instant::now();
    let body = send(&llm::chat_request(conn, key, None, llm::TEST_PROMPT, llm::TEST_MAX_TOKENS), Duration::from_secs(conn.timeout()))?;
    let reply = llm::parse_chat(conn.wire(), &body)?;
    Ok(TestOutcome { reply, millis: started.elapsed().as_millis() })
}

/// 일반 채팅 호출(독립 리뷰 등). `max_tokens` 와 연결별 대기 시간을 따른다
pub fn chat(conn: &Connection, key: &str, system: Option<&str>, user: &str, max_tokens: u32) -> Result<ChatReply, String> {
    if conn.model.trim().is_empty() {
        return Err("모델 이름을 먼저 고르거나 적으십시오".into());
    }
    let timeout = Duration::from_secs(conn.timeout().max(180));
    let body = send(&llm::chat_request(conn, key, system, user, max_tokens), timeout)?;
    llm::parse_chat(conn.wire(), &body)
}

// ---- 이 컴퓨터의 로컬 모델 서버 찾기 -------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub enum RuntimeState {
    /// 켜져 있고 답한다. 받아 둔 모델 수
    Running(usize),
    /// 설치되어 있지만 꺼져 있다
    Installed,
    Missing,
}

#[derive(Debug, Clone)]
pub struct Runtime {
    /// 프리셋 번호(`ollama` · `lmstudio`)
    pub preset: &'static str,
    pub label: &'static str,
    pub base_url: String,
    pub state: RuntimeState,
}

fn quick_get(url: &str) -> Option<Value> {
    let agent = ureq::AgentBuilder::new().timeout_connect(Duration::from_millis(800)).timeout(Duration::from_millis(1500)).redirects(0).build();
    agent.get(url).call().ok().map(read_json)
}

fn any_exists(paths: &[PathBuf]) -> bool {
    paths.iter().any(|p| p.exists())
}

/// Ollama와 LM Studio가 이 컴퓨터에서 켜져 있는지, 설치되어 있는지 본다.
/// 켜져 있는지는 기본 주소에 물어서, 설치 여부는 앱과 명령의 자리를 보고 안다.
pub fn detect_runtimes(search_dirs: &[PathBuf]) -> Vec<Runtime> {
    let home = dirs::home_dir().unwrap_or_default();
    let apps = |name: &str| vec![PathBuf::from("/Applications").join(name), home.join("Applications").join(name)];
    let on_path = |binary: &str| search_dirs.iter().map(|dir| dir.join(binary)).collect::<Vec<_>>();
    let (ollama_base, lmstudio_base) = (llm::preset("ollama").map_or("", |p| p.base_url), llm::preset("lmstudio").map_or("", |p| p.base_url));

    let ollama = match quick_get(&format!("{ollama_base}/api/version")) {
        Some(_) => RuntimeState::Running(quick_get(&format!("{ollama_base}/api/tags")).map_or(0, |body| llm::parse_models(llm::Wire::Ollama, &body).len())),
        None if any_exists(&apps("Ollama.app")) || any_exists(&on_path("ollama")) => RuntimeState::Installed,
        None => RuntimeState::Missing,
    };
    let lmstudio = match quick_get(&format!("{lmstudio_base}/models")) {
        Some(body) => RuntimeState::Running(llm::parse_models(llm::Wire::Openai, &body).len()),
        None if any_exists(&apps("LM Studio.app")) || any_exists(&[home.join(".lmstudio").join("bin").join("lms")]) || any_exists(&on_path("lms")) => RuntimeState::Installed,
        None => RuntimeState::Missing,
    };
    vec![Runtime { preset: "ollama", label: "Ollama", base_url: ollama_base.into(), state: ollama }, Runtime { preset: "lmstudio", label: "LM Studio", base_url: lmstudio_base.into(), state: lmstudio }]
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{BufRead, BufReader, Write},
        net::TcpListener,
        sync::{Arc, Mutex},
    };

    /// 받은 요청들: (첫 줄, 머리말, 본문)
    type Seen = Arc<Mutex<Vec<(String, Vec<String>, String)>>>;

    /// 요청을 받아 적고 정해 둔 답을 주는 작은 서버. 받은 요청을 돌려준다.
    fn fake_server(answers: Vec<(u16, &'static str)>) -> (String, Seen) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = seen.clone();
        std::thread::spawn(move || {
            for (status, answer) in answers {
                let Ok((stream, _)) = listener.accept() else { return };
                let mut reader = BufReader::new(stream);
                let mut first = String::new();
                reader.read_line(&mut first).unwrap();
                let (mut headers, mut length) = (Vec::new(), 0usize);
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    let line = line.trim_end().to_string();
                    if line.is_empty() {
                        break;
                    }
                    if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        length = value.trim().parse().unwrap_or(0);
                    }
                    headers.push(line.to_ascii_lowercase());
                }
                let mut body = vec![0u8; length];
                reader.read_exact(&mut body).unwrap();
                log.lock().unwrap().push((first.trim_end().to_string(), headers, String::from_utf8_lossy(&body).into_owned()));
                let mut stream = reader.into_inner();
                write!(stream, "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{answer}", answer.len()).unwrap();
            }
        });
        (base, seen)
    }

    fn conn(preset: &str, base: String, model: &str) -> Connection {
        Connection { id: "t".into(), preset: preset.into(), label: "시험".into(), base_url: base, model: model.into(), context_window: 0, timeout_secs: 5 }
    }

    #[test]
    fn ollama_models_and_test_call() {
        let (base, seen) = fake_server(vec![(200, r#"{"models":[{"name":"llama3.2:latest"},{"name":"qwen2.5-coder:7b"}]}"#), (200, r#"{"model":"llama3.2:latest","message":{"role":"assistant","content":"OK"},"done":true,"done_reason":"stop","prompt_eval_count":20,"eval_count":1}"#)]);
        let c = conn("ollama", base, "llama3.2:latest");
        let models = list_models(&c, "").unwrap();
        assert_eq!(models.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), ["llama3.2:latest", "qwen2.5-coder:7b"]);
        let outcome = test(&c, "").unwrap();
        assert_eq!((outcome.reply.text.as_str(), outcome.reply.output_tokens), ("OK", Some(1)));
        let seen = seen.lock().unwrap();
        assert_eq!(seen[0].0, "GET /api/tags HTTP/1.1");
        assert_eq!(seen[1].0, "POST /api/chat HTTP/1.1");
        assert!(!seen[1].1.iter().any(|h| h.starts_with("authorization:")), "키 없는 로컬 서버에는 인증 머리말을 보내지 않는다");
        let sent: Value = serde_json::from_str(&seen[1].2).unwrap();
        assert_eq!((sent["model"].as_str(), sent["stream"].as_bool()), (Some("llama3.2:latest"), Some(false)));
    }

    #[test]
    fn claude_key_goes_in_the_header_and_auth_failure_is_explained() {
        let (base, seen) = fake_server(vec![(200, r#"{"model":"claude-opus-5-5","stop_reason":"end_turn","content":[{"type":"text","text":"OK"}],"usage":{"input_tokens":20,"output_tokens":4}}"#), (401, r#"{"type":"error","error":{"type":"authentication_error","message":"invalid x-api-key"}}"#)]);
        let c = conn("anthropic-compatible", base, "claude-opus-5-5");
        assert_eq!(test(&c, "sk-ant-fake").unwrap().reply.text, "OK");
        let failed = test(&c, "sk-ant-wrong").err().unwrap();
        assert_eq!(failed, "API 키가 맞지 않거나 이 일을 할 권한이 없습니다 (invalid x-api-key)");
        assert!(!failed.contains("sk-ant-wrong"), "오류에 키를 되돌려 적지 않는다");
        let seen = seen.lock().unwrap();
        assert_eq!(seen[0].0, "POST /v1/messages HTTP/1.1");
        assert!(seen[0].1.contains(&"x-api-key: sk-ant-fake".to_string()) && seen[0].1.contains(&"anthropic-version: 2026-10-21".to_string()), "{:?}", seen[0].1);
        assert!(!seen[0].0.contains("sk-ant") && !seen[0].2.contains("sk-ant"), "키는 주소와 본문에 싣지 않는다");
    }

    #[test]
    fn openai_style_server_and_unreachable_server() {
        let (base, seen) = fake_server(vec![(200, r#"{"choices":[{"message":{"content":"OK"},"finish_reason":"stop"}],"model":"local-model","usage":{"prompt_tokens":8,"completion_tokens":1}}"#), (302, "{}")]);
        let c = conn("openai-compatible", format!("{base}/v1"), "local-model");
        assert_eq!(test(&c, "key-1").unwrap().reply.model, "local-model");
        assert!(test(&c, "key-1").is_err(), "다른 주소로 넘기는 답은 따라가지 않는다");
        let seen = seen.lock().unwrap();
        assert_eq!(seen[0].0, "POST /v1/chat/completions HTTP/1.1");
        assert!(seen[0].1.contains(&"authorization: bearer key-1".to_string()));
        // 아무도 듣지 않는 포트
        let closed = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let down = conn("ollama", format!("http://127.0.0.1:{closed}"), "m");
        assert!(test(&down, "").err().unwrap().contains("서버에 붙지 못했습니다"));
        assert!(test(&conn("ollama", "http://127.0.0.1:1".into(), ""), "").err().unwrap().contains("모델 이름"));
    }

    /// 공개된 모델 목록(키가 필요 없다)을 실제로 받아 본다. 네트워크가 필요해서 보통 때는 돌리지 않는다:
    /// `cargo test -p feedev-desktop real_public -- --ignored`
    #[test]
    #[ignore]
    fn real_public_model_list() {
        let c = Connection { id: "t".into(), preset: "openrouter".into(), label: "x".into(), base_url: "https://openrouter.ai/api/v1".into(), model: String::new(), context_window: 0, timeout_secs: 0 };
        let models = list_models(&c, "").unwrap();
        println!("OpenRouter 모델 {}개, 첫 모델 {:?}", models.len(), models[0]);
        assert!(models.len() > 50 && models.iter().any(|m| m.context.is_some() && !m.label.is_empty()));
    }
}
